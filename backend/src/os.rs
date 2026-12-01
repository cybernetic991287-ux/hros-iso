//! HrOS as the operating system: power, sound, screen, Bluetooth, drives, printers, Linux apps,
//! updates, battery, hibernate, network, proxy, VPN. Only used when HrOS runs from the ISO.

use crate::http::{j, Req, Res};
use crate::json::{self, arr_s, b, n, obj, opt_n, s, J};
use crate::util::*;
use std::collections::HashMap;
use std::path::Path;
use std::process::Child;
use std::sync::Mutex;
use std::time::Duration;

// ---------- the graphical session's settings (Wayland and sound need them) ----------
pub fn wl_env() -> Vec<(String, String)> {
    let mut v = Vec::new();
    let rt = std::env::var("XDG_RUNTIME_DIR").ok().filter(|x| Path::new(x).is_dir()).unwrap_or_else(|| {
        let uid = run("id", &["-u"], 5).out.trim().to_string();
        format!("/run/user/{}", uid)
    });
    v.push(("XDG_RUNTIME_DIR".to_string(), rt.clone()));
    let wd = std::env::var("WAYLAND_DISPLAY").ok().or_else(|| {
        std::fs::read_dir(&rt).ok()?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("wayland-") && !n.ends_with(".lock")).min()
    });
    if let Some(w) = wd {
        v.push(("WAYLAND_DISPLAY".to_string(), w));
    }
    v
}
pub fn run_wl(cmd: &str, args: &[&str], secs: u64) -> Out {
    let env = wl_env();
    let e: Vec<(&str, &str)> = env.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    run_env(cmd, args, None, secs, &e)
}

fn need(cmd: &str) -> Result<(), Res> {
    if which(cmd) { Ok(()) } else { Err(Res::err(format!("{} isn't installed on this computer", cmd))) }
}
fn done(o: Out) -> Res {
    if o.ok() { Res::ok() } else { Res::err(o.msg()) }
}

// ---------- volume, brightness, time zone, keyboard ----------
fn volume() -> J {
    if which("wpctl") {
        let o = run_wl("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"], 5);
        if o.ok() {
            let v: f64 = o.out.split_whitespace().nth(1).and_then(|x| x.parse().ok()).unwrap_or(0.5);
            return obj(vec![("level", n((v * 100.0).round())), ("muted", b(o.out.contains("MUTED")))]);
        }
    }
    if which("pactl") {
        let o = run_wl("pactl", &["get-sink-volume", "@DEFAULT_SINK@"], 5);
        if o.ok() {
            let p: f64 = o.out.split('/').nth(1).and_then(|x| x.trim().trim_end_matches('%').parse().ok()).unwrap_or(50.0);
            let m = run_wl("pactl", &["get-sink-mute", "@DEFAULT_SINK@"], 5).out.contains("yes");
            return obj(vec![("level", n(p)), ("muted", b(m))]);
        }
    }
    J::Null
}
fn brightness() -> J {
    if !which("brightnessctl") {
        return J::Null;
    }
    let o = run("brightnessctl", &["-m", "-c", "backlight", "info"], 5);
    if !o.ok() {
        return J::Null;
    }
    let p: f64 = o.out.split(',').nth(3).and_then(|x| x.trim_end_matches('%').parse().ok()).unwrap_or(100.0);
    obj(vec![("level", n(p))])
}
pub fn timezone() -> String {
    let o = run("timedatectl", &["show", "-p", "Timezone", "--value"], 5);
    if o.ok() && !o.out.trim().is_empty() {
        return o.out.trim().to_string();
    }
    std::fs::read_link("/etc/localtime").ok().map(|p| p.to_string_lossy().split("zoneinfo/").nth(1).unwrap_or("UTC").to_string()).unwrap_or_else(|| "UTC".into())
}
fn kb_layout() -> String {
    if let Some(l) = setting("kbLayout").and_then(|v| v.str().map(|x| x.to_string())) {
        return l;
    }
    run("localectl", &["status"], 5).out.lines().find(|l| l.contains("X11 Layout")).and_then(|l| l.split(':').nth(1)).map(|x| x.trim().to_string()).unwrap_or_else(|| "us".into())
}

// ---------- screens (wlr-randr) ----------
fn display_set(f: &HashMap<String, String>) -> Out {
    let g = |k: &str| f.get(k).cloned().unwrap_or_default();
    let out = g("output");
    let mut a: Vec<String> = vec!["--output".into(), out.clone()];
    if !safe_id(&out, "-_.") {
        return Out { code: 1, out: String::new(), err: "Unknown screen".into(), raw: vec![] };
    }
    let mode = g("mode");
    if !mode.is_empty() {
        if !safe_id(&mode, "x@.Hz") {
            return Out { code: 1, out: String::new(), err: "Unknown resolution".into(), raw: vec![] };
        }
        a.push("--mode".into());
        a.push(mode);
    }
    let sc = g("scale");
    if sc.parse::<f64>().map(|x| (0.5..=3.0).contains(&x)).unwrap_or(false) {
        a.push("--scale".into());
        a.push(sc);
    }
    let t = g("transform");
    if ["normal", "90", "180", "270", "flipped", "flipped-90", "flipped-180", "flipped-270"].contains(&t.as_str()) {
        a.push("--transform".into());
        a.push(t);
    }
    let av: Vec<&str> = a.iter().map(|x| x.as_str()).collect();
    run_wl("wlr-randr", &av, 15)
}

// ---------- sound devices (PulseAudio / PipeWire) ----------
fn sound() -> Res {
    if let Err(r) = need("pactl") {
        return r;
    }
    let ds = run_wl("pactl", &["get-default-sink"], 5).out.trim().to_string();
    let dsrc = run_wl("pactl", &["get-default-source"], 5).out.trim().to_string();
    let list = |kind: &str, def: &str| -> Vec<J> {
        let o = run_wl("pactl", &["--format=json", "list", kind], 8);
        let v = json::parse(&o.out).unwrap_or(J::Arr(vec![]));
        v.arr()
            .iter()
            .filter(|d| !d.s("name").ends_with(".monitor"))
            .map(|d| {
                let vol = d.get("volume").and_then(|v| match v {
                    J::Obj(items) => items.first().map(|(_, x)| x.s("value_percent")),
                    _ => None,
                });
                let vol: f64 = vol.and_then(|p| p.trim_end_matches('%').parse().ok()).unwrap_or(100.0);
                let name = d.s("name");
                let desc = d.s("description");
                obj(vec![("id", s(name.clone())), ("name", s(if desc.is_empty() { name.clone() } else { desc })), ("volume", n(vol)), ("default", b(name == def)), ("muted", b(d.get("mute") == Some(&J::Bool(true))))])
            })
            .collect()
    };
    let ins = list("sources", &dsrc);
    let muted = ins.iter().any(|x| x.get("default") == Some(&J::Bool(true)) && x.get("muted") == Some(&J::Bool(true)));
    j(obj(vec![("ok", b(true)), ("outputs", J::Arr(list("sinks", &ds))), ("inputs", J::Arr(ins)), ("micMuted", b(muted))]))
}
fn sound_set(f: &HashMap<String, String>) -> Res {
    let g = |k: &str| f.get(k).cloned().unwrap_or_default();
    let id = g("id");
    match g("action").as_str() {
        "default" => {
            if !safe_id(&id, "._-:") {
                return Res::err("Unknown device");
            }
            let is_src = run_wl("pactl", &["list", "short", "sources"], 5).out.lines().any(|l| l.split('\t').nth(1) == Some(id.as_str()));
            done(run_wl("pactl", &[if is_src { "set-default-source" } else { "set-default-sink" }, &id], 5))
        }
        "volume" => {
            let lv: u32 = g("level").parse().unwrap_or(50).min(150);
            if !safe_id(&id, "._-:") {
                return Res::err("Unknown device");
            }
            let is_src = run_wl("pactl", &["list", "short", "sources"], 5).out.lines().any(|l| l.split('\t').nth(1) == Some(id.as_str()));
            done(run_wl("pactl", &[if is_src { "set-source-volume" } else { "set-sink-volume" }, &id, &format!("{}%", lv)], 5))
        }
        "mute" => done(run_wl("pactl", &["set-source-mute", "@DEFAULT_SOURCE@", if g("level") == "1" { "1" } else { "0" }], 5)),
        _ => Res::err("Unknown action"),
    }
}

// ---------- Bluetooth ----------
fn bt() -> Res {
    if let Err(r) = need("bluetoothctl") {
        return r;
    }
    let show = run("bluetoothctl", &["show"], 8);
    if !show.ok() || show.out.contains("No default controller") || show.out.trim().is_empty() {
        return Res::err("No Bluetooth on this computer");
    }
    let powered = show.out.contains("Powered: yes");
    let mut devs = Vec::new();
    if powered {
        for l in run("bluetoothctl", &["devices"], 8).out.lines().take(40) {
            let mut it = l.splitn(3, ' ');
            if it.next() != Some("Device") {
                continue;
            }
            let mac = it.next().unwrap_or("").to_string();
            let name = it.next().unwrap_or("").to_string();
            if mac.len() != 17 {
                continue;
            }
            let info = run("bluetoothctl", &["info", &mac], 5).out;
            let field = |k: &str| info.lines().find(|l| l.trim_start().starts_with(k)).and_then(|l| l.splitn(2, ':').nth(1)).map(|x| x.trim().to_string()).unwrap_or_default();
            devs.push(obj(vec![("mac", s(mac)), ("name", s(name)), ("icon", s(field("Icon"))), ("paired", b(field("Paired") == "yes")), ("connected", b(field("Connected") == "yes"))]));
        }
    }
    j(obj(vec![("ok", b(true)), ("powered", b(powered)), ("devices", J::Arr(devs))]))
}
fn bt_do(f: &HashMap<String, String>) -> Res {
    let a = f.get("action").cloned().unwrap_or_default();
    let mac = f.get("mac").cloned().unwrap_or_default();
    let mac_ok = mac.len() == 17 && safe_id(&mac, ":");
    match a.as_str() {
        "on" | "off" => {
            if a == "on" {
                let _ = run("rfkill", &["unblock", "bluetooth"], 5);
            }
            done(run("bluetoothctl", &["power", &a], 10))
        }
        "scan" => {
            let _ = run("bluetoothctl", &["--timeout", "8", "scan", "on"], 15);
            Res::ok()
        }
        "pair" if mac_ok => {
            let o = run("bluetoothctl", &["--timeout", "25", "pair", &mac], 35);
            if !(o.ok() || o.out.contains("Pairing successful") || o.out.contains("AlreadyExists")) {
                return Res::err(if o.out.contains("Failed") { "Pairing didn't work. Is the device in pairing mode?".to_string() } else { o.msg() });
            }
            let _ = run("bluetoothctl", &["trust", &mac], 10);
            let _ = run("bluetoothctl", &["--timeout", "15", "connect", &mac], 20);
            Res::ok()
        }
        "connect" | "disconnect" | "remove" if mac_ok => {
            let o = run("bluetoothctl", &["--timeout", "15", &a, &mac], 20);
            if o.ok() || o.out.contains("successful") || o.out.contains("removed") { Res::ok() } else { Res::err(o.msg()) }
        }
        _ => Res::err("Unknown action"),
    }
}

// ---------- drives ----------
fn drive(f: &HashMap<String, String>) -> Res {
    let dev = f.get("dev").cloned().unwrap_or_default();
    if !dev.starts_with("/dev/") || !safe_id(&dev[5..], "-_/") {
        return Res::err("Unknown drive");
    }
    match f.get("action").map(|x| x.as_str()).unwrap_or("") {
        "mount" => {
            let o = run("udisksctl", &["mount", "-b", &dev, "--no-user-interaction"], 30);
            let mp = o.out.split(" at ").nth(1).map(|x| x.trim().trim_end_matches('.').to_string());
            let mp = mp.or_else(|| {
                let m = run("lsblk", &["-no", "MOUNTPOINT", &dev], 5).out.trim().to_string();
                if m.is_empty() { None } else { Some(m) }
            });
            match mp {
                Some(m) => j(obj(vec![("ok", b(true)), ("mountpoint", s(m))])),
                None => Res::err(o.msg()),
            }
        }
        "eject" => {
            let _ = run("sync", &[], 60);
            let o = run("udisksctl", &["unmount", "-b", &dev, "--no-user-interaction"], 30);
            if !o.ok() && !o.err.contains("not mounted") {
                return Res::err(if o.err.contains("busy") { "Something is still using the drive. Close it and try again.".to_string() } else { o.msg() });
            }
            let parent = run("lsblk", &["-no", "PKNAME", &dev], 5).out.trim().to_string();
            if !parent.is_empty() {
                let _ = run("udisksctl", &["power-off", "-b", &format!("/dev/{}", parent), "--no-user-interaction"], 20);
            }
            Res::ok()
        }
        _ => Res::err("Unknown action"),
    }
}

// ---------- jobs (installs and updates that take a while) ----------
struct Job {
    running: bool,
    log: String,
}
static JOB: Mutex<Job> = Mutex::new(Job { running: false, log: String::new() });
fn job_log(t: &str) {
    if let Ok(mut g) = JOB.lock() {
        g.log.push_str(t);
        if g.log.len() > 200_000 {
            let cut = g.log.len() - 150_000;
            g.log = g.log[cut..].to_string();
        }
    }
}
/// runs steps one after another, logging their output; ends with "✓ Done" or "✗ …"
fn job(title: &str, steps: Vec<Vec<String>>) -> Result<(), String> {
    {
        let mut g = JOB.lock().map_err(|_| "busy")?;
        if g.running {
            return Err("Something else is installing. Wait for it to finish.".into());
        }
        g.running = true;
        g.log = format!("{}\n", title);
    }
    std::thread::spawn(move || {
        let mut ok = true;
        for st in steps {
            let (cmd, args) = st.split_first().map(|(a, b)| (a.clone(), b.to_vec())).unwrap_or_default();
            job_log(&format!("$ {} {}\n", cmd, args.join(" ")));
            let child = std::process::Command::new(&cmd).args(&args).env("DEBIAN_FRONTEND", "noninteractive").stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn();
            let mut child = match child {
                Ok(c) => c,
                Err(e) => {
                    job_log(&format!("couldn't start {}: {}\n", cmd, e));
                    ok = false;
                    break;
                }
            };
            let so = child.stdout.take();
            let se = child.stderr.take();
            let t = std::thread::spawn(move || {
                use std::io::BufRead;
                if let Some(e) = se {
                    for l in std::io::BufReader::new(e).lines().map_while(Result::ok) {
                        job_log(&format!("{}\n", l));
                    }
                }
            });
            if let Some(o) = so {
                use std::io::Read;
                let mut r = std::io::BufReader::new(o);
                let mut buf = [0u8; 4096];
                while let Ok(k) = r.read(&mut buf) {
                    if k == 0 {
                        break;
                    }
                    job_log(&String::from_utf8_lossy(&buf[..k]).replace('\r', "\n"));
                }
            }
            let _ = t.join();
            let st = child.wait().map(|s| s.success()).unwrap_or(false);
            if !st {
                ok = false;
                break;
            }
        }
        job_log(if ok { "\n✓ Done\n" } else { "\n✗ It didn't finish. See above.\n" });
        if let Ok(mut g) = JOB.lock() {
            g.running = false;
        }
    });
    Ok(())
}
fn self_root_step(op: &str, args: &[&str]) -> Vec<String> {
    let exe = cfg().exe.to_string_lossy().into_owned();
    let mut v: Vec<String> = if is_root() { vec![exe] } else { vec!["sudo".into(), "-n".into(), exe] };
    v.push("--root".into());
    v.push(op.into());
    v.extend(args.iter().map(|x| x.to_string()));
    v
}

// ---------- Linux apps (Flatpak), each shown in an HrOS window through noVNC ----------
struct Disp {
    procs: Vec<Child>,
}
static DISPS: Mutex<Option<HashMap<u32, Disp>>> = Mutex::new(None);

fn flathub() {
    let _ = run("flatpak", &["remote-add", "--user", "--if-not-exists", "flathub", "https://dl.flathub.org/repo/flathub.flatpakrepo"], 60);
}
fn apps_list() -> Res {
    if let Err(r) = need("flatpak") {
        return r;
    }
    let o = run("flatpak", &["list", "--app", "--columns=application,name,version"], 20);
    let apps: Vec<J> = o.out.lines().filter_map(|l| {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() >= 2 && !f[0].is_empty() { Some(obj(vec![("id", s(f[0])), ("name", s(f[1])), ("version", s(*f.get(2).unwrap_or(&"")))])) } else { None }
    }).collect();
    j(obj(vec![("ok", b(true)), ("apps", J::Arr(apps))]))
}
fn apps_search(q: &str) -> Res {
    if let Err(r) = need("flatpak") {
        return r;
    }
    let q = q.trim();
    if q.is_empty() || q.len() > 60 || q.starts_with('-') {
        return Res::err("Type what to look for");
    }
    flathub();
    let o = run("flatpak", &["search", "--columns=application,name,description", q], 40);
    if !o.ok() && o.out.trim().is_empty() {
        return Res::err(o.msg());
    }
    let res: Vec<J> = o.out.lines().filter_map(|l| {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() >= 2 && f[0].contains('.') { Some(obj(vec![("id", s(f[0])), ("name", s(f[1])), ("desc", s(*f.get(2).unwrap_or(&"")))])) } else { None }
    }).take(30).collect();
    j(obj(vec![("ok", b(true)), ("results", J::Arr(res))]))
}
fn free_display() -> u32 {
    for d in 10..60 {
        if !Path::new(&format!("/tmp/.X11-unix/X{}", d)).exists() && !Path::new(&format!("/tmp/.X{}-lock", d)).exists() && DISPS.lock().map(|g| g.as_ref().map(|m| !m.contains_key(&d)).unwrap_or(true)).unwrap_or(true) {
            return d;
        }
    }
    60
}
fn launch(f: &HashMap<String, String>) -> Res {
    let id = f.get("id").cloned().unwrap_or_default();
    let w: u32 = f.get("w").and_then(|x| x.parse().ok()).unwrap_or(1100).clamp(640, 3840);
    let h: u32 = f.get("h").and_then(|x| x.parse().ok()).unwrap_or(700).clamp(400, 2160);
    if !safe_id(&id, "._-") {
        return Res::err("Unknown app");
    }
    for c in ["Xvnc", "websockify"] {
        if let Err(r) = need(c) {
            return r;
        }
    }
    let d = free_display();
    let rfb = 5900 + d;
    let port = 6080 + d;
    let disp = format!(":{}", d);
    let geo = format!("{}x{}", w, h);
    let rfb_s = rfb.to_string();
    let mut procs = Vec::new();
    match spawn_bg("Xvnc", &[&disp, "-geometry", &geo, "-depth", "24", "-SecurityTypes", "None", "-localhost", "-rfbport", &rfb_s, "-AlwaysShared", "-AcceptSetDesktopSize=1"], &[]) {
        Ok(c) => procs.push(c),
        Err(e) => return Res::err(e),
    }
    for _ in 0..50 {
        if Path::new(&format!("/tmp/.X11-unix/X{}", d)).exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let web = ["/usr/share/novnc", "/usr/share/webapps/novnc", "/usr/local/share/novnc"].iter().find(|p| Path::new(p).is_dir()).copied().unwrap_or("/usr/share/novnc");
    match spawn_bg("websockify", &["--web", web, &format!("127.0.0.1:{}", port), &format!("127.0.0.1:{}", rfb)], &[]) {
        Ok(c) => procs.push(c),
        Err(e) => return Res::err(e),
    }
    let env = [("DISPLAY", disp.as_str())];
    for wm in ["openbox", "matchbox-window-manager"] {
        if which(wm) {
            if let Ok(c) = spawn_bg(wm, &[], &env) {
                procs.push(c);
            }
            break;
        }
    }
    let app = match id.as_str() {
        "terminal" => {
            let t = ["x-terminal-emulator", "xfce4-terminal", "xterm"].into_iter().find(|t| which(t)).unwrap_or("xterm");
            spawn_bg(t, &[], &env)
        }
        "installer" => {
            if is_root() { spawn_bg("calamares", &[], &env) } else { spawn_bg("sudo", &["-n", "-E", "calamares"], &env) }
        }
        _ => spawn_bg("flatpak", &["run", &id], &env),
    };
    match app {
        Ok(c) => procs.push(c),
        Err(e) => {
            for mut p in procs {
                let _ = p.kill();
            }
            return Res::err(e);
        }
    }
    if let Ok(mut g) = DISPS.lock() {
        g.get_or_insert_with(HashMap::new).insert(d, Disp { procs });
    }
    // give websockify a moment to listen
    for _ in 0..30 {
        if std::net::TcpStream::connect(("127.0.0.1", port as u16)).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    j(obj(vec![("ok", b(true)), ("display", n(d as f64)), ("port", n(port as f64))]))
}
fn stop_display(d: u32) {
    if let Ok(mut g) = DISPS.lock() {
        if let Some(x) = g.get_or_insert_with(HashMap::new).remove(&d) {
            for mut p in x.procs.into_iter().rev() {
                let _ = p.kill();
                let _ = p.wait();
            }
        }
    }
}
pub fn stop_all() {
    let keys: Vec<u32> = DISPS.lock().ok().and_then(|g| g.as_ref().map(|m| m.keys().cloned().collect())).unwrap_or_default();
    for d in keys {
        stop_display(d);
    }
}

// ---------- screen recording ----------
static REC: Mutex<Option<(Child, String)>> = Mutex::new(None);
fn rec_start(mic: bool) -> Res {
    if let Err(r) = need("wf-recorder") {
        return r;
    }
    let mut g = match REC.lock() {
        Ok(g) => g,
        Err(_) => return Res::err("busy"),
    };
    if g.is_some() {
        return Res::err("Already recording");
    }
    let dir = home().join("Videos");
    let _ = std::fs::create_dir_all(&dir);
    let t = run("date", &["+%Y-%m-%d %H.%M.%S"], 5).out.trim().to_string();
    let file = dir.join(format!("Screen recording {}.mp4", t)).to_string_lossy().into_owned();
    let env = wl_env();
    let e: Vec<(&str, &str)> = env.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let mut args = vec!["-f", file.as_str()];
    if mic {
        args.push("-a");
    }
    match spawn_bg("wf-recorder", &args, &e) {
        Ok(c) => {
            *g = Some((c, file.clone()));
            j(obj(vec![("ok", b(true)), ("file", s(file))]))
        }
        Err(e) => Res::err(e),
    }
}
fn rec_stop() -> Res {
    let taken = REC.lock().ok().and_then(|mut g| g.take());
    match taken {
        Some((mut c, file)) => {
            let _ = run("kill", &["-INT", &c.id().to_string()], 5);
            for _ in 0..50 {
                if let Ok(Some(_)) = c.try_wait() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = c.kill();
            let _ = c.wait();
            j(obj(vec![("ok", b(true)), ("file", s(file))]))
        }
        None => Res::err("Not recording"),
    }
}

// ---------- updates ----------
pub fn page_version() -> String {
    let Some(p) = cfg().page.as_ref() else { return "unknown".into() };
    let t = read_s(p).unwrap_or_default();
    t.split("HROS_VERSION=\"").nth(1).and_then(|x| x.split('"').next()).map(|x| x.to_string()).unwrap_or_else(|| "17".into())
}
pub fn ver_newer(a: &str, b: &str) -> bool {
    let p = |v: &str| v.split('.').map(|x| x.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (x, y) = (p(a), p(b));
    for i in 0..x.len().max(y.len()) {
        let (m, n) = (*x.get(i).unwrap_or(&0), *y.get(i).unwrap_or(&0));
        if m != n {
            return m > n;
        }
    }
    false
}
fn update_url() -> String {
    setting("updateUrl").and_then(|v| v.str().map(|x| x.to_string())).or_else(|| read_s(Path::new("/etc/hros/update-url")).map(|x| x.trim().to_string())).unwrap_or_default()
}
pub fn manifest() -> Result<J, String> {
    let u = update_url();
    if u.is_empty() {
        return Err("none".into());
    }
    let r = crate::net::fetch(&u, "GET", true, "hros-backend", None, 20).map_err(|_| "offline".to_string())?;
    json::parse(&String::from_utf8_lossy(&r.body)).map_err(|_| "offline".to_string())
}
fn system_updates() -> Option<u64> {
    if !which("apt-get") {
        return None;
    }
    let o = run("apt-get", &["-s", "-o", "Debug::NoLocking=1", "upgrade"], 60);
    if !o.ok() {
        return None;
    }
    Some(o.out.lines().filter(|l| l.starts_with("Inst ")).count() as u64)
}
fn update_check() -> Res {
    let cur = page_version();
    let (latest, source) = match manifest() {
        Ok(m) => (m.s("version"), "server".to_string()),
        Err(e) => (String::new(), e),
    };
    let newer = !latest.is_empty() && ver_newer(&latest, &cur);
    j(obj(vec![("ok", b(true)), ("current", s(cur)), ("latest", s(latest)), ("newer", b(newer)), ("source", s(source)), ("system", system_updates().map(|x| n(x as f64)).unwrap_or(J::Null))]))
}
fn update_hros() -> Res {
    let m = match manifest() {
        Ok(m) => m,
        Err(_) => return Res::err("Couldn't reach the update server"),
    };
    let url = m.s("url");
    let ver = m.s("version");
    let r = match crate::net::fetch(&url, "GET", true, "hros-backend", None, 300) {
        Ok(r) if r.status == 200 && r.body.len() > 10000 => r,
        _ => return Res::err("Couldn't download the update"),
    };
    let t = String::from_utf8_lossy(&r.body);
    if !t.contains("HROS_VERSION") || !t.contains("<html") {
        return Res::err("The download isn't an HrOS page");
    }
    let tmp = std::env::temp_dir().join("hros-update.html");
    if std::fs::write(&tmp, &r.body).is_err() {
        return Res::err("The disk is full");
    }
    let o = install_page(&tmp);
    let _ = std::fs::remove_file(&tmp);
    if o.ok() { j(obj(vec![("ok", b(true)), ("version", s(ver))])) } else { Res::err(o.msg()) }
}
/// puts a new page in place, keeping the old one for "undo"
pub fn install_page(new: &Path) -> Out {
    let Some(page) = cfg().page.clone() else { return Out { code: 1, out: String::new(), err: "No HrOS page found".into(), raw: vec![] } };
    let prev = page.with_file_name("hros17.prev.html");
    if std::fs::copy(&page, &prev).is_ok() && std::fs::copy(new, &page).is_ok() {
        return Out { code: 0, out: String::new(), err: String::new(), raw: vec![] };
    }
    as_root("install-page", &[&new.to_string_lossy()])
}
fn update_undo() -> Res {
    let Some(page) = cfg().page.clone() else { return Res::err("No HrOS page found") };
    let prev = page.with_file_name("hros17.prev.html");
    if !prev.exists() {
        return Res::err("There's no earlier version to go back to");
    }
    let tmp = std::env::temp_dir().join("hros-undo.html");
    if std::fs::copy(&prev, &tmp).is_err() {
        return Res::err("Couldn't read the earlier version");
    }
    let o = install_page(&tmp);
    let _ = std::fs::remove_file(&tmp);
    if o.ok() { j(obj(vec![("ok", b(true)), ("version", s(page_version()))])) } else { Res::err(o.msg()) }
}

// ---------- battery details and hibernate ----------
fn battery_info() -> Res {
    let Some(d) = crate::sys::bat_dir() else { return Res::err("This computer has no battery") };
    let num = |f: &str| read_num(&d.join(f).to_string_lossy());
    let txt = |f: &str| read_s(&d.join(f)).map(|x| x.trim().to_string()).filter(|x| !x.is_empty());
    let volt = num("voltage_min_design").or_else(|| num("voltage_now")).unwrap_or(0.0) / 1e6;
    let wh = |e: &str, c: &str| num(e).map(|x| x / 1e6).or_else(|| num(c).map(|x| x / 1e6 * volt)).filter(|x| *x > 0.0);
    let full = wh("energy_full", "charge_full");
    let design = wh("energy_full_design", "charge_full_design");
    let rate = num("power_now").map(|x| x / 1e6).or_else(|| num("current_now").map(|x| x / 1e6 * volt));
    let health = match (full, design) {
        (Some(f), Some(d)) if d > 0.0 => Some((f / d * 100.0).min(100.0)),
        _ => None,
    };
    let limit_file = d.join("charge_control_end_threshold");
    let limit = read_num(&limit_file.to_string_lossy());
    let temp = num("temp").map(|x| x / 10.0);
    j(obj(vec![
        ("ok", b(true)),
        ("health", opt_n(health.map(|x| x.round()))),
        ("cycles", opt_n(num("cycle_count").filter(|x| *x > 0.0))),
        ("fullWh", opt_n(full)),
        ("designWh", opt_n(design)),
        ("rateW", opt_n(rate)),
        ("tempC", opt_n(temp)),
        ("vendor", s(txt("manufacturer").unwrap_or_default())),
        ("model", s(txt("model_name").unwrap_or_default())),
        ("technology", s(txt("technology").unwrap_or_default())),
        ("limitSupported", b(limit.is_some())),
        ("limit", opt_n(limit)),
    ]))
}
fn mem_gb() -> f64 {
    read_s(Path::new("/proc/meminfo")).unwrap_or_default().lines().find(|l| l.starts_with("MemTotal")).and_then(|l| l.split_whitespace().nth(1)).and_then(|x| x.parse::<f64>().ok()).map(|k| k / 1048576.0).unwrap_or(4.0)
}
fn disk_swap_gb() -> f64 {
    // zram doesn't count: hibernate needs swap on the disk
    read_s(Path::new("/proc/swaps")).unwrap_or_default().lines().skip(1).filter(|l| !l.starts_with("/dev/zram")).filter_map(|l| l.split_whitespace().nth(2)?.parse::<f64>().ok()).sum::<f64>() / 1048576.0
}
fn hibernate_info() -> Res {
    let states = read_s(Path::new("/sys/power/state")).unwrap_or_default();
    let cmdline = read_s(Path::new("/proc/cmdline")).unwrap_or_default();
    let mem = mem_gb();
    let swap = disk_swap_gb();
    let resume = cmdline.contains("resume=");
    let can = states.contains("disk") && resume && swap + 0.2 >= mem && !cfg().live;
    let need = mem.ceil() + 1.0;
    let free = crate::sys::system().get("disk").and_then(|d| d.get("free")).and_then(|x| x.num()).unwrap_or(0.0) / 1e9;
    let reason = if cfg().live {
        "Hibernate works after HrOS is installed (not from the USB stick).".to_string()
    } else if !states.contains("disk") {
        "This computer doesn't support hibernate (Secure Boot can block it).".to_string()
    } else if swap + 0.2 < mem {
        format!("There's no room set aside to save your memory ({:.0} GB) yet.", mem.ceil())
    } else if !resume {
        "Hibernate isn't switched on in the start-up settings yet.".to_string()
    } else {
        String::new()
    };
    let conf = read_s(Path::new("/etc/systemd/sleep.conf.d/hros.conf")).unwrap_or_default();
    let after = conf.lines().find(|l| l.starts_with("HibernateDelaySec=")).and_then(|l| l[18..].trim().trim_end_matches("min").parse::<f64>().ok()).unwrap_or(0.0);
    let after = if read_s(Path::new("/etc/systemd/logind.conf.d/hros-sleep.conf")).map(|t| t.contains("suspend-then-hibernate")).unwrap_or(false) { after } else { 0.0 };
    let crit = read_s(Path::new("/etc/UPower/UPower.conf")).unwrap_or_default().lines().find(|l| l.starts_with("CriticalPowerAction=")).map(|l| l[20..].trim().to_lowercase()).unwrap_or_else(|| "hibernate".into());
    let crit = match crit.as_str() {
        "poweroff" => "poweroff",
        "ignore" => "nothing",
        _ => "hibernate",
    };
    j(obj(vec![
        ("ok", b(true)),
        ("can", b(can)),
        ("reason", s(reason)),
        ("canSetup", b(!can && states.contains("disk") && !cfg().live && free > need + 2.0)),
        ("needGB", n(need)),
        ("after", n(after)),
        ("critical", s(crit)),
    ]))
}

// ---------- network: interfaces, Ethernet IP settings, proxy, VPN ----------
fn net_info() -> Res {
    if let Err(r) = need("nmcli") {
        return r;
    }
    let o = run("nmcli", &["-t", "-f", "DEVICE,TYPE,STATE,CONNECTION", "device"], 8);
    let mut ifs = Vec::new();
    for l in o.out.lines() {
        let f: Vec<String> = l.split(':').map(|x| x.to_string()).collect();
        if f.len() < 4 || !(f[1] == "ethernet" || f[1] == "wifi") {
            continue;
        }
        let dev = f[0].clone();
        let show = run("nmcli", &["-t", "device", "show", &dev], 8).out;
        let get = |k: &str| -> Vec<String> { show.lines().filter(|l| l.starts_with(k)).filter_map(|l| l.splitn(2, ':').nth(1).map(|x| x.replace("\\:", ":"))).filter(|x| !x.is_empty() && x != "--").collect() };
        let state = if f[2].starts_with("connected") { "connected" } else if f[2] == "unavailable" { "unavailable" } else { "disconnected" };
        let speed = read_num(&format!("/sys/class/net/{}/speed", dev)).filter(|x| *x > 0.0);
        let conn = f[3].clone();
        let (method, dnsm) = if !conn.is_empty() && conn != "--" {
            let c = run("nmcli", &["-t", "-f", "ipv4.method,ipv4.dns", "connection", "show", &conn], 8).out;
            let m = c.lines().find(|l| l.starts_with("ipv4.method:")).map(|l| l[12..].to_string()).unwrap_or_default();
            let d: Vec<String> = c.lines().find(|l| l.starts_with("ipv4.dns:")).map(|l| l[9..].split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
            (m, d)
        } else {
            (String::new(), vec![])
        };
        ifs.push(obj(vec![
            ("name", s(dev)),
            ("type", s(f[1].clone())),
            ("state", s(state)),
            ("connection", s(if conn == "--" { String::new() } else { conn })),
            ("ip4", arr_s(&get("IP4.ADDRESS"))),
            ("ip6", arr_s(&get("IP6.ADDRESS").into_iter().filter(|x| !x.starts_with("fe80")).collect::<Vec<_>>())),
            ("gateway", s(get("IP4.GATEWAY").into_iter().next().unwrap_or_default())),
            ("mac", s(get("GENERAL.HWADDR").into_iter().next().unwrap_or_default().to_lowercase())),
            ("speed", opt_n(speed)),
            ("method", s(if method == "manual" { "manual" } else { "auto" })),
            ("dnsManual", arr_s(&dnsm)),
        ]));
    }
    j(obj(vec![("ok", b(true)), ("interfaces", J::Arr(ifs))]))
}
fn ip4_ok(x: &str) -> bool {
    let p: Vec<&str> = x.split('.').collect();
    p.len() == 4 && p.iter().all(|y| y.parse::<u8>().is_ok())
}
fn net_ip(f: &HashMap<String, String>) -> Res {
    let g = |k: &str| f.get(k).cloned().unwrap_or_default();
    let iface = g("iface");
    if !safe_id(&iface, "-_.") {
        return Res::err("Unknown network");
    }
    let conn = run("nmcli", &["-g", "GENERAL.CONNECTION", "device", "show", &iface], 8).out.trim().to_string();
    if conn.is_empty() || conn == "--" {
        return Res::err("Plug in the cable first, then change the settings");
    }
    let dns: Vec<String> = g("dns").split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
    if dns.iter().any(|d| !safe_id(d, ".:")) {
        return Res::err("DNS servers should be numbers like 1.1.1.1");
    }
    let dns_s = dns.join(" ");
    let mut a: Vec<String> = vec!["connection".into(), "modify".into(), conn.clone()];
    if g("method") == "manual" {
        let addr = g("addr");
        let pf: u8 = g("prefix").parse().unwrap_or(24);
        let gw = g("gw");
        if !ip4_ok(&addr) || pf > 32 || (!gw.is_empty() && !ip4_ok(&gw)) {
            return Res::err("Check the IP address and gateway");
        }
        a.extend(["ipv4.method".into(), "manual".into(), "ipv4.addresses".into(), format!("{}/{}", addr, pf), "ipv4.gateway".into(), gw]);
    } else {
        a.extend(["ipv4.method".into(), "auto".into(), "ipv4.addresses".into(), "".into(), "ipv4.gateway".into(), "".into()]);
    }
    a.extend(["ipv4.dns".into(), dns_s, "ipv4.ignore-auto-dns".into(), if dns.is_empty() { "no".into() } else { "yes".into() }]);
    let av: Vec<&str> = a.iter().map(|x| x.as_str()).collect();
    let o = run("nmcli", &av, 15);
    if !o.ok() {
        return Res::err(o.msg());
    }
    done(run("nmcli", &["connection", "up", &conn], 40))
}
fn vpn_list() -> Res {
    if let Err(r) = need("nmcli") {
        return r;
    }
    let o = run("nmcli", &["-t", "-f", "UUID,NAME,TYPE,ACTIVE", "connection", "show"], 8);
    let list: Vec<J> = o.out.lines().filter_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        if f.len() < 4 {
            return None;
        }
        let t = if f[2] == "wireguard" { "wireguard" } else if f[2] == "vpn" { "openvpn" } else { return None };
        Some(obj(vec![("id", s(f[0])), ("name", s(f[1])), ("type", s(t)), ("active", b(f[3] == "yes"))]))
    }).collect();
    j(obj(vec![("ok", b(true)), ("list", J::Arr(list))]))
}
fn vpn_import(f: &HashMap<String, String>) -> Res {
    let name: String = f.get("name").cloned().unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).take(15).collect();
    let name = if name.is_empty() { "hros-vpn".to_string() } else { name };
    let ty = f.get("type").cloned().unwrap_or_default();
    let conf = f.get("config").cloned().unwrap_or_default();
    if conf.len() > 200_000 {
        return Res::err("That file is too big");
    }
    let (ext, nm) = match ty.as_str() {
        "wireguard" => ("conf", "wireguard"),
        "openvpn" => ("ovpn", "openvpn"),
        _ => return Res::err("Only WireGuard and OpenVPN files work"),
    };
    let dir = std::env::temp_dir().join(format!("hros-vpn-{}", now_ms()));
    let _ = std::fs::create_dir_all(&dir);
    let p = dir.join(format!("{}.{}", name, ext));
    if std::fs::write(&p, conf.as_bytes()).is_err() {
        return Res::err("Couldn't read the file");
    }
    crate::sys::set_private(&p);
    let o = run("nmcli", &["connection", "import", "type", nm, "file", &p.to_string_lossy()], 30);
    let _ = std::fs::remove_dir_all(&dir);
    if o.ok() {
        Res::ok()
    } else {
        let m = o.msg();
        Res::err(if m.contains("plugin") || m.contains("Unknown VPN") { "OpenVPN support isn't installed (network-manager-openvpn)".to_string() } else { m })
    }
}
fn vpn_do(op: &str, f: &HashMap<String, String>) -> Res {
    let id = f.get("id").cloned().unwrap_or_default();
    if !safe_id(&id, "-") {
        return Res::err("Unknown VPN");
    }
    let a = match op {
        "up" => "up",
        "down" => "down",
        _ => "delete",
    };
    let o = run("nmcli", &["connection", a, "uuid", &id], 45);
    if o.ok() { Res::ok() } else { Res::err(o.msg()) }
}

// ---------- firewall (ufw) ----------
pub fn firewall_allow_sync(on: bool) {
    if cfg().os_mode && which("ufw") {
        let _ = as_root("firewall", &[if on { "sync-on" } else { "sync-off" }]);
    }
}

fn lsblk() -> J {
    let o = run("lsblk", &["-J", "-b", "-o", "NAME,PATH,SIZE,TYPE,FSTYPE,LABEL,MODEL,MOUNTPOINT,RM,HOTPLUG,TRAN"], 10);
    obj(vec![("ok", b(o.ok())), ("lsblk", json::parse(&o.out).unwrap_or(J::Null))])
}

fn printers() -> J {
    let names: Vec<String> = run("lpstat", &["-e"], 10).out.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    let def = run("lpstat", &["-d"], 5).out.split(':').nth(1).map(|x| x.trim().to_string()).unwrap_or_default();
    obj(vec![("ok", b(true)), ("printers", J::Arr(names.into_iter().map(|p| obj(vec![("default", b(p == def)), ("name", s(p))])).collect()))])
}

fn drivers() -> Res {
    if let Err(r) = need("lspci") {
        return r;
    }
    let o = run("lspci", &["-k"], 10);
    let mut devs: Vec<J> = Vec::new();
    let mut cur: Option<(String, String, String)> = None;
    for l in o.out.lines() {
        if !l.starts_with(char::is_whitespace) {
            if let Some((nm, cl, dr)) = cur.take() {
                devs.push(obj(vec![("name", s(nm)), ("class", s(cl)), ("driver", s(dr))]));
            }
            let rest = l.splitn(2, ' ').nth(1).unwrap_or("");
            let (cl, nm) = rest.split_once(": ").unwrap_or(("", rest));
            cur = Some((nm.to_string(), cl.to_string(), String::new()));
        } else if let Some(c) = cur.as_mut() {
            if let Some(d) = l.trim().strip_prefix("Kernel driver in use:") {
                c.2 = d.trim().to_string();
            }
        }
    }
    if let Some((nm, cl, dr)) = cur {
        devs.push(obj(vec![("name", s(nm)), ("class", s(cl)), ("driver", s(dr))]));
    }
    j(obj(vec![("ok", b(true)), ("devices", J::Arr(devs))]))
}

// ---------- touchpad (labwc reads ~/.config/labwc/rc.xml) ----------
fn touchpad_get() -> J {
    let t = setting("touchpad").unwrap_or(J::Null);
    let tap = t.get("tap").map(|v| *v != J::Bool(false)).unwrap_or(true);
    let nat = t.get("natural") == Some(&J::Bool(true));
    let dwt = t.get("dwt").map(|v| *v != J::Bool(false)).unwrap_or(true);
    let sp = t.get("speed").and_then(|x| x.num()).unwrap_or(0.0).clamp(-1.0, 1.0);
    obj(vec![("ok", b(true)), ("tap", b(tap)), ("natural", b(nat)), ("dwt", b(dwt)), ("speed", n(sp))])
}
fn touchpad_apply(t: &J) -> Result<(), String> {
    let tpl = ["/usr/share/hros/labwc-rc.xml.in", "/etc/hros/labwc-rc.xml.in"].iter().find_map(|p| read_s(Path::new(p))).ok_or("The screen settings template is missing (HrOS ISO only)")?;
    let yn = |k: &str, d: bool| if t.get(k).map(|v| *v == J::Bool(true)).unwrap_or(d) { "yes" } else { "no" };
    let sp = t.get("speed").and_then(|x| x.num()).unwrap_or(0.0).clamp(-1.0, 1.0);
    let x = tpl.replace("{{TAP}}", yn("tap", true)).replace("{{NATURAL}}", yn("natural", false)).replace("{{DWT}}", yn("dwt", true)).replace("{{SPEED}}", &format!("{:.2}", sp));
    write_atomic(&home().join(".config/labwc/rc.xml"), x.as_bytes()).map_err(|e| e.to_string())?;
    // tell the running screen to read it again
    let pid = run("pgrep", &["-x", "labwc"], 5).out.lines().next().unwrap_or("").trim().to_string();
    if !pid.is_empty() {
        let _ = run("kill", &["-HUP", &pid], 5);
    }
    Ok(())
}
fn touchpad_set(f: &HashMap<String, String>) -> Res {
    let cur = touchpad_get();
    let pick = |k: &str| -> J {
        match f.get(k).map(|x| x.as_str()) {
            Some("1") | Some("true") => J::Bool(true),
            Some("0") | Some("false") => J::Bool(false),
            _ => cur.get(k).cloned().unwrap_or(J::Null),
        }
    };
    let sp = f.get("speed").and_then(|x| x.parse::<f64>().ok()).map(|x| x.clamp(-1.0, 1.0)).unwrap_or_else(|| cur.get("speed").and_then(|x| x.num()).unwrap_or(0.0));
    let t = obj(vec![("tap", pick("tap")), ("natural", pick("natural")), ("dwt", pick("dwt")), ("speed", n(sp))]);
    set_setting("touchpad", t.clone());
    match touchpad_apply(&t) {
        Ok(()) => Res::ok(),
        Err(e) => Res::err(e),
    }
}

/// a Linux app straight on the screen (full graphics speed), instead of inside an HrOS window
fn launch_native(id: &str) -> Res {
    if !safe_id(id, "._-") || !id.contains('.') {
        return Res::err("Unknown app");
    }
    let mut env = wl_env();
    if !env.iter().any(|(k, _)| k == "WAYLAND_DISPLAY") {
        return Res::err("The screen isn't ready");
    }
    env.push(("DISPLAY".into(), ":0".into()));
    let e: Vec<(&str, &str)> = env.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    match spawn_bg("flatpak", &["run", id], &e) {
        Ok(_) => j(obj(vec![("ok", b(true)), ("native", b(true))])),
        Err(e) => Res::err(e),
    }
}

fn os_only() -> Res {
    Res::err("This works when HrOS is the operating system")
}

pub fn route(req: &Req) -> Option<Res> {
    let p = req.path.as_str();
    if !p.starts_with("/api/os/") {
        return None;
    }
    let post = req.method == "POST";
    // the thermal routes also work on a Mac
    if let Some(r) = crate::thermal::route(req) {
        return Some(r);
    }
    if !cfg().os_mode {
        return Some(os_only());
    }
    let f = req.form();
    let g = |k: &str| f.get(k).cloned().unwrap_or_default();
    Some(match p {
        "/api/os/status" => j(obj(vec![("ok", b(true)), ("volume", volume()), ("brightness", brightness()), ("timezone", s(timezone())), ("live", b(cfg().live))])),
        "/api/os/power" if post => {
            let a = match g("action").as_str() {
                "shutdown" => "poweroff",
                "restart" => "reboot",
                "sleep" => "suspend",
                "hibernate" => "hibernate",
                _ => return Some(Res::err("Unknown action")),
            };
            // answer first, then do it
            let a = a.to_string();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(600));
                let o = run("systemctl", &[&a], 60);
                if !o.ok() {
                    let _ = as_root("power", &[&a]);
                }
            });
            Res::ok()
        }
        "/api/os/volume" if post => {
            if let Some(m) = f.get("mute") {
                let v = if m == "1" { "1" } else { "0" };
                if which("wpctl") { done(run_wl("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", v], 5)) } else { done(run_wl("pactl", &["set-sink-mute", "@DEFAULT_SINK@", v], 5)) }
            } else {
                let lv: u32 = g("level").parse().unwrap_or(50).min(100);
                if which("wpctl") {
                    done(run_wl("wpctl", &["set-volume", "@DEFAULT_AUDIO_SINK@", &format!("{:.2}", lv as f64 / 100.0)], 5))
                } else {
                    done(run_wl("pactl", &["set-sink-volume", "@DEFAULT_SINK@", &format!("{}%", lv)], 5))
                }
            }
        }
        "/api/os/brightness" if post => {
            let lv: u32 = g("level").parse().unwrap_or(80).clamp(5, 100);
            done(run("brightnessctl", &["-q", "-c", "backlight", "set", &format!("{}%", lv)], 5))
        }
        "/api/os/timezones" => {
            let o = run("timedatectl", &["list-timezones"], 10);
            let mut z: Vec<String> = o.out.lines().map(|x| x.to_string()).collect();
            if z.is_empty() {
                z = run("find", &["/usr/share/zoneinfo/", "-type", "f", "-path", "*/*/*"], 10).out.lines().filter_map(|l| l.split("zoneinfo/").nth(1).map(|x| x.to_string())).filter(|x| x.contains('/') && !x.starts_with("posix") && !x.starts_with("right")).collect();
                z.sort();
            }
            j(obj(vec![("ok", b(true)), ("zones", arr_s(&z))]))
        }
        "/api/os/timezone" if post => {
            let tz = g("tz");
            if !safe_id(&tz, "/_-+") || !Path::new("/usr/share/zoneinfo").join(&tz).is_file() {
                return Some(Res::err("Unknown time zone"));
            }
            let o = run("timedatectl", &["set-timezone", &tz], 15);
            if o.ok() { Res::ok() } else { done(as_root("timezone", &[&tz])) }
        }
        "/api/os/keyboard" if post => {
            let l = g("layout");
            if !safe_id(&l, "-_") || l.len() > 12 {
                return Some(Res::err("Unknown keyboard layout"));
            }
            set_setting("kbLayout", s(l.clone()));
            // the screen (labwc) reads this when it starts
            let envf = home().join(".config/labwc/environment");
            let old = read_s(&envf).unwrap_or_default();
            let mut lines: Vec<String> = old.lines().filter(|x| !x.starts_with("XKB_DEFAULT_LAYOUT=")).map(|x| x.to_string()).collect();
            lines.push(format!("XKB_DEFAULT_LAYOUT={}", l));
            let _ = write_atomic(&envf, (lines.join("\n") + "\n").as_bytes());
            let _ = as_root("keymap", &[&l]);
            Res::ok()
        }
        "/api/os/keyboard" => {
            let ls: Vec<String> = run("localectl", &["list-x11-keymap-layouts"], 10).out.lines().map(|x| x.to_string()).collect();
            j(obj(vec![("ok", b(true)), ("layout", s(kb_layout())), ("layouts", arr_s(&ls))]))
        }
        "/api/os/restart-screen" if post => {
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(500));
                let _ = as_root("restart-screen", &[]);
            });
            Res::ok()
        }
        "/api/os/display" if post => {
            let o = display_set(&f);
            if o.ok() {
                set_setting("display", obj(vec![("output", s(g("output"))), ("mode", s(g("mode"))), ("scale", s(g("scale"))), ("transform", s(g("transform")))]));
            }
            done(o)
        }
        "/api/os/display" => {
            if let Err(r) = need("wlr-randr") {
                return Some(r);
            }
            let o = run_wl("wlr-randr", &["--json"], 10);
            match json::parse(&o.out) {
                Ok(v) => j(obj(vec![("ok", b(true)), ("outputs", v)])),
                Err(_) => Res::err(if o.ok() { "Couldn't read the screens".to_string() } else { o.msg() }),
            }
        }
        "/api/os/sound" if post => sound_set(&f),
        "/api/os/sound" => sound(),
        "/api/os/bluetooth" if post => bt_do(&f),
        "/api/os/bluetooth" => bt(),
        "/api/os/drives" => j(lsblk()),
        "/api/os/drive" if post => drive(&f),
        "/api/os/printers" => j(printers()),
        "/api/os/print" if post => {
            let pr = req.q("printer");
            let name: String = req.q("name").chars().filter(|c| !c.is_control()).take(80).collect();
            if !safe_id(&pr, "-_.@") {
                return Some(Res::err("Unknown printer"));
            }
            let tmp = std::env::temp_dir().join(format!("hros-print-{}", now_ms()));
            if std::fs::write(&tmp, &req.body).is_err() {
                return Some(Res::err("Couldn't prepare the file"));
            }
            let o = run("lp", &["-d", &pr, "-t", &name, &tmp.to_string_lossy()], 60);
            let _ = std::fs::remove_file(&tmp);
            done(o)
        }
        "/api/os/lid" if post => {
            let a = g("action");
            if !["suspend", "lock", "ignore", "poweroff"].contains(&a.as_str()) {
                return Some(Res::err("Unknown action"));
            }
            done(as_root("lid", &[&a]))
        }
        "/api/os/drivers" => drivers(),
        "/api/os/firewall" if post => {
            let on = g("set") == "on";
            done(as_root("firewall", &[if on { "on" } else { "off" }]))
        }
        "/api/os/firewall" => {
            if !which("ufw") {
                return Some(Res::err("The firewall (ufw) isn't installed"));
            }
            let o = as_root("firewall", &["status"]);
            if !o.ok() {
                return Some(Res::err(o.msg()));
            }
            j(obj(vec![("ok", b(true)), ("on", b(o.out.contains("Status: active"))), ("sync", b(o.out.contains(&cfg().sync_port.to_string())))]))
        }
        "/api/os/installer" => j(obj(vec![("ok", b(true)), ("live", b(cfg().live && which("calamares")))])),
        "/api/os/update/check" => update_check(),
        "/api/os/update/hros" if post => update_hros(),
        "/api/os/update/undo" if post => update_undo(),
        "/api/os/update/system" if post => match job("Installing system updates…", vec![self_root_step("apt-upgrade", &[])]) {
            Ok(()) => Res::ok(),
            Err(e) => Res::err(e),
        },
        "/api/os/job" => {
            let (r, l) = JOB.lock().map(|g| (g.running, g.log.clone())).unwrap_or_default();
            j(obj(vec![("ok", b(true)), ("running", b(r)), ("log", s(l))]))
        }
        "/api/os/apps" => apps_list(),
        "/api/os/apps/search" => apps_search(&req.q("q")),
        "/api/os/apps/install" if post => {
            let id = g("id");
            if !safe_id(&id, "._-") || !id.contains('.') {
                return Some(Res::err("Unknown app"));
            }
            flathub();
            match job(&format!("Installing {}…", id), vec![vec!["flatpak".into(), "install".into(), "--user".into(), "-y".into(), "--noninteractive".into(), "flathub".into(), id]]) {
                Ok(()) => Res::ok(),
                Err(e) => Res::err(e),
            }
        }
        "/api/os/apps/remove" if post => {
            let id = g("id");
            if !safe_id(&id, "._-") {
                return Some(Res::err("Unknown app"));
            }
            let o = run("flatpak", &["uninstall", "--user", "-y", "--noninteractive", &id], 300);
            let o = if o.ok() { o } else { run("flatpak", &["uninstall", "-y", "--noninteractive", &id], 300) };
            done(o)
        }
        "/api/os/apps/launch" if post => {
            if g("native") == "1" {
                launch_native(&g("id"))
            } else {
                launch(&f)
            }
        }
        "/api/os/touchpad" if post => touchpad_set(&f),
        "/api/os/touchpad" => j(touchpad_get()),
        "/api/os/wake" if post => {
            // wakes the computer from sleep for the next alarm (0 = cancel)
            let at: u64 = g("at").parse().unwrap_or(0);
            if at != 0 && (at < now_s() + 60 || at > now_s() + 8 * 86400) {
                return Some(Res::err("That time doesn't work"));
            }
            done(as_root("wake", &[&at.to_string()]))
        }
        "/api/os/apps/stop" if post => {
            if let Ok(d) = g("display").parse::<u32>() {
                stop_display(d);
            }
            Res::ok()
        }
        "/api/os/apps/clip" => {
            let d: u32 = req.q("display").parse().unwrap_or(0);
            if d < 10 || !which("xclip") {
                return Some(Res::err("No clipboard"));
            }
            let disp = format!(":{}", d);
            if post {
                done(run_in("xclip", &["-display", &disp, "-selection", "clipboard", "-i"], &req.body, 5))
            } else {
                let o = run("xclip", &["-display", &disp, "-selection", "clipboard", "-o"], 5);
                j(obj(vec![("ok", b(o.ok())), ("text", s(if o.ok() { o.out } else { String::new() }))]))
            }
        }
        "/api/os/record/start" if post => rec_start(g("mic") == "1"),
        "/api/os/record/stop" if post => rec_stop(),
        "/api/os/battery" => battery_info(),
        "/api/os/battery/limit" if post => {
            let pct: u32 = g("pct").parse().unwrap_or(100);
            if ![60, 80, 90, 100].contains(&pct) {
                return Some(Res::err("Pick 60, 80, 90 or 100%"));
            }
            done(as_root("battery-limit", &[&pct.to_string()]))
        }
        "/api/os/hibernate" if post => {
            let after = g("after");
            let crit = g("critical");
            if !after.is_empty() {
                let m: u32 = after.parse().unwrap_or(0).min(1440);
                let o = as_root("hibernate-after", &[&m.to_string()]);
                if !o.ok() {
                    return Some(Res::err(o.msg()));
                }
            }
            if !crit.is_empty() {
                if !["hibernate", "poweroff", "nothing"].contains(&crit.as_str()) {
                    return Some(Res::err("Unknown choice"));
                }
                let o = as_root("critical", &[&crit]);
                if !o.ok() {
                    return Some(Res::err(o.msg()));
                }
            }
            Res::ok()
        }
        "/api/os/hibernate" => hibernate_info(),
        "/api/os/hibernate/setup" if post => {
            let gb = format!("{}", mem_gb().ceil() as u64 + 1);
            let o = as_root("hibernate-setup", &[&gb]);
            if o.ok() { Res::ok() } else { Res::err(o.msg()) }
        }
        "/api/os/net" => net_info(),
        "/api/os/net/ip" if post => net_ip(&f),
        "/api/os/proxy" if post => {
            let mode = g("mode");
            let host = g("host");
            let port = g("port");
            let pac = g("pac");
            let bypass = g("bypass");
            match mode.as_str() {
                "off" => {}
                "manual" if safe_id(&host, ".-_") && port.parse::<u16>().is_ok() => {}
                "auto" if (pac.starts_with("http://") || pac.starts_with("https://")) && !pac.contains(char::is_whitespace) && !pac.contains('\'') && !pac.contains('"') => {}
                _ => return Some(Res::err("Check the proxy settings")),
            }
            if !bypass.chars().all(|c| c.is_ascii_alphanumeric() || ".,*- _:".contains(c)) {
                return Some(Res::err("Check the list of addresses to skip"));
            }
            set_setting("proxy", obj(vec![("mode", s(mode.clone())), ("host", s(host.clone())), ("port", s(port.clone())), ("pac", s(pac.clone())), ("bypass", s(bypass.clone()))]));
            done(as_root("proxy", &[&mode, &host, &port, &pac, &bypass]))
        }
        "/api/os/vpn" => vpn_list(),
        "/api/os/vpn/import" if post => vpn_import(&f),
        "/api/os/vpn/up" if post => vpn_do("up", &f),
        "/api/os/vpn/down" if post => vpn_do("down", &f),
        "/api/os/vpn/remove" if post => vpn_do("remove", &f),
        _ => Res::not_found(),
    })
}

/// applied when the backend starts (the screen settings chosen last time)
pub fn restore_display() {
    if let Some(d) = setting("display") {
        if let J::Obj(items) = d {
            let m: HashMap<String, String> = items.into_iter().map(|(k, v)| (k, v.str().unwrap_or("").to_string())).collect();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(4));
                let _ = display_set(&m);
            });
        }
    }
}
