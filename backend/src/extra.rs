//! HrOS 17.15: open files in Linux apps, real web windows, screenshots of an area,
//! two screens (arrange / mirror), and updating the backend itself from GitHub.

use crate::http::{j, Req, Res};
use crate::json::{b, obj, s, J};
use crate::os::{run_wl, wl_env};
use crate::util::*;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

fn os_only() -> Res {
    Res::err("This works when HrOS is the operating system")
}
fn env_pairs(extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut e = wl_env();
    for (k, v) in extra {
        e.push((k.to_string(), v.to_string()));
    }
    e
}
fn spawn_wl(cmd: &str, args: &[&str]) -> Result<std::process::Child, String> {
    let e = env_pairs(&[("DISPLAY", ":0")]);
    if !e.iter().any(|(k, _)| k == "WAYLAND_DISPLAY") {
        return Err("The screen isn't ready".into());
    }
    let ev: Vec<(&str, &str)> = e.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    spawn_bg(cmd, args, &ev)
}

// ---------- Linux apps that can open a file ----------
fn desktop_dirs() -> Vec<PathBuf> {
    vec![PathBuf::from("/var/lib/flatpak/exports/share/applications"), home().join(".local/share/flatpak/exports/share/applications")]
}
/// (flatpak id, name, mime types) for every installed Linux app
fn app_mimes() -> Vec<(String, String, Vec<String>)> {
    let mut out = Vec::new();
    for d in desktop_dirs() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x != "desktop").unwrap_or(true) {
                continue;
            }
            let Some(t) = read_s(&p) else { continue };
            let (mut name, mut mimes, mut id, mut main) = (String::new(), Vec::new(), String::new(), false);
            for l in t.lines() {
                let l = l.trim();
                if l.starts_with('[') {
                    main = l == "[Desktop Entry]";
                    continue;
                }
                if !main {
                    continue;
                }
                if let Some(v) = l.strip_prefix("Name=") {
                    if name.is_empty() {
                        name = v.to_string();
                    }
                } else if let Some(v) = l.strip_prefix("MimeType=") {
                    mimes = v.split(';').filter(|x| !x.is_empty()).map(|x| x.to_string()).collect();
                } else if let Some(v) = l.strip_prefix("X-Flatpak=") {
                    id = v.to_string();
                }
            }
            if id.is_empty() {
                id = p.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
            }
            if !name.is_empty() && safe_id(&id, "._-") && !out.iter().any(|(i, _, _): &(String, String, Vec<String>)| i == &id) {
                out.push((id, name, mimes));
            }
        }
    }
    out
}
fn file_mime(p: &str) -> String {
    let o = run("file", &["--mime-type", "-b", "--", p], 10);
    let m = o.out.trim().to_string();
    if o.ok() && m.contains('/') { m } else { mime(p).to_string() }
}
fn real_file(p: &str) -> Option<PathBuf> {
    let p = if let Some(r) = p.strip_prefix("~/") { home().join(r) } else if p == "~" { home() } else { PathBuf::from(p) };
    let c = p.canonicalize().ok()?;
    if c.is_file() { Some(c) } else { None }
}
fn handlers(path: &str) -> Res {
    let Some(f) = real_file(path) else { return Res::err("No such file") };
    let fs = f.to_string_lossy().into_owned();
    let m = file_mime(&fs);
    let top = m.split('/').next().unwrap_or("").to_string() + "/*";
    let mut list: Vec<(u8, J)> = app_mimes()
        .into_iter()
        .filter_map(|(id, name, ms)| {
            let rank = if ms.iter().any(|x| x == &m) { 2 } else if ms.iter().any(|x| x == &top) { 1 } else { 0 };
            if rank == 0 { None } else { Some((rank, obj(vec![("id", s(id)), ("name", s(name)), ("exact", b(rank == 2))]))) }
        })
        .collect();
    list.sort_by(|a, b| b.0.cmp(&a.0));
    j(obj(vec![("ok", b(true)), ("mime", s(m)), ("apps", J::Arr(list.into_iter().map(|x| x.1).collect()))]))
}
fn open_in_app(id: &str, path: &str) -> Res {
    if !safe_id(id, "._-") || !id.contains('.') {
        return Res::err("Unknown app");
    }
    let Some(f) = real_file(path) else { return Res::err("No such file") };
    let fs = f.to_string_lossy().into_owned();
    match spawn_wl("flatpak", &["run", "--file-forwarding", id, "@@", &fs, "@@"]) {
        Ok(_) => Res::ok(),
        Err(e) => Res::err(e),
    }
}

// ---------- a real web window (for sites that won't show inside HrOS, like sign-ins) ----------
fn web_open(url: &str) -> Res {
    if !(url.starts_with("https://") || url.starts_with("http://")) || url.len() > 4000 || url.contains(char::is_whitespace) {
        return Res::err("That isn't a web address");
    }
    let dir = home().join(".config/hros-chromium");
    let ud = format!("--user-data-dir={}", dir.to_string_lossy());
    let app = format!("--app={}", url);
    match spawn_wl("chromium", &["--ozone-platform=wayland", &ud, "--no-first-run", &app]) {
        Ok(_) => Res::ok(),
        Err(e) => Res::err(e),
    }
}

// ---------- screenshots (grim captures the whole screen, Linux app windows too) ----------
fn screenshot(req: &Req) -> Res {
    if !which("grim") {
        return Res::err("grim isn't installed on this computer");
    }
    let num = |k: &str| req.q(k).parse::<f64>().ok().filter(|x| x.is_finite() && *x >= 0.0 && *x < 100000.0);
    let mut args: Vec<String> = Vec::new();
    if let (Some(x), Some(y), Some(w), Some(h)) = (num("x"), num("y"), num("w"), num("h")) {
        if w >= 2.0 && h >= 2.0 {
            args.push("-g".into());
            args.push(format!("{},{} {}x{}", x.round() as i64, y.round() as i64, w.round() as i64, h.round() as i64));
        }
    }
    let out = req.q("output");
    if !out.is_empty() && safe_id(&out, "-_.") && args.is_empty() {
        args.push("-o".into());
        args.push(out);
    }
    args.push("-t".into());
    args.push("png".into());
    args.push("-".into());
    let av: Vec<&str> = args.iter().map(|x| x.as_str()).collect();
    let o = run_wl("grim", &av, 15);
    if o.ok() && o.raw.len() > 8 && o.raw[..4] == [0x89, b'P', b'N', b'G'] {
        Res::bytes(200, "image/png", o.raw)
    } else {
        Res::err(if o.ok() { "The screenshot came out empty".to_string() } else { o.msg() })
    }
}

// ---------- two screens ----------
static MIRROR: Mutex<Option<std::process::Child>> = Mutex::new(None);
fn screens_layout(f: &std::collections::HashMap<String, String>) -> Res {
    if !which("wlr-randr") {
        return Res::err("wlr-randr isn't installed on this computer");
    }
    let out = f.get("output").cloned().unwrap_or_default();
    if !safe_id(&out, "-_.") || out.is_empty() {
        return Res::err("Unknown screen");
    }
    let mut a: Vec<String> = vec!["--output".into(), out.clone()];
    match f.get("on").map(|x| x.as_str()) {
        Some("0") => a.push("--off".into()),
        Some("1") => a.push("--on".into()),
        _ => {}
    }
    let pos = |k: &str| f.get(k).and_then(|v| v.parse::<i64>().ok()).filter(|v| (-20000..=20000).contains(v));
    if let (Some(x), Some(y)) = (pos("x"), pos("y")) {
        a.push("--pos".into());
        a.push(format!("{},{}", x, y));
    }
    let av: Vec<&str> = a.iter().map(|x| x.as_str()).collect();
    let o = run_wl("wlr-randr", &av, 15);
    if !o.ok() {
        return Res::err(o.msg());
    }
    let mut lay = setting("screensLayout").and_then(|v| if let J::Obj(m) = v { Some(m) } else { None }).unwrap_or_default();
    lay.retain(|(k, _)| k != &out);
    lay.push((out, obj(vec![("on", s(f.get("on").cloned().unwrap_or_default())), ("x", s(f.get("x").cloned().unwrap_or_default())), ("y", s(f.get("y").cloned().unwrap_or_default()))])));
    set_setting("screensLayout", J::Obj(lay));
    Res::ok()
}
fn mirror(from: &str, to: &str) -> Res {
    let mut g = MIRROR.lock().unwrap();
    if let Some(mut c) = g.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
    if from.is_empty() || to.is_empty() {
        set_setting("screensMirror", J::Null);
        return Res::ok();
    }
    if !safe_id(from, "-_.") || !safe_id(to, "-_.") || from == to {
        return Res::err("Unknown screen");
    }
    if !which("wl-mirror") {
        return Res::err("Mirroring needs wl-mirror, which isn't installed");
    }
    match spawn_wl("wl-mirror", &["--fullscreen-output", to, from]) {
        Ok(c) => {
            *g = Some(c);
            set_setting("screensMirror", obj(vec![("from", s(from)), ("to", s(to))]));
            Res::ok()
        }
        Err(e) => Res::err(e),
    }
}
/// after a restart, put the screens back how they were
pub fn restore_screens() {
    if !cfg().os_mode {
        return;
    }
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(6));
        if let Some(J::Obj(m)) = setting("screensLayout") {
            for (out, v) in m {
                let mut f = std::collections::HashMap::new();
                f.insert("output".to_string(), out);
                for k in ["on", "x", "y"] {
                    let x = v.s(k);
                    if !x.is_empty() {
                        f.insert(k.to_string(), x);
                    }
                }
                let _ = screens_layout(&f);
            }
        }
        if let Some(m) = setting("screensMirror") {
            let (a, b) = (m.s("from"), m.s("to"));
            if !a.is_empty() {
                let _ = mirror(&a, &b);
            }
        }
    });
}

// ---------- updating the backend itself ----------
fn arch() -> &'static str {
    if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" }
}
fn backend_update() -> Res {
    let m = match crate::os::manifest() {
        Ok(m) => m,
        Err(_) => return Res::err("Couldn't reach the update server"),
    };
    let ver = m.s("backend");
    if ver.is_empty() || !crate::os::ver_newer(&ver, env!("CARGO_PKG_VERSION")) {
        return j(obj(vec![("ok", b(true)), ("updated", b(false)), ("version", s(env!("CARGO_PKG_VERSION")))]));
    }
    let url = m.s(&format!("backend_{}", arch()));
    if !url.starts_with("https://") {
        return Res::err("No backend download for this computer");
    }
    let r = match crate::net::fetch(&url, "GET", true, "hros-backend", None, 300) {
        Ok(r) if r.status == 200 && r.body.len() > 100_000 && r.body[..4] == [0x7f, b'E', b'L', b'F'] => r,
        _ => return Res::err("Couldn't download the new backend"),
    };
    let tmp = std::env::temp_dir().join(format!("hros-backend-new-{}", now_ms()));
    if std::fs::write(&tmp, &r.body).is_err() {
        return Res::err("The disk is full");
    }
    let o = as_root("install-backend", &[&tmp.to_string_lossy()]);
    let _ = std::fs::remove_file(&tmp);
    if o.ok() { j(obj(vec![("ok", b(true)), ("updated", b(true)), ("version", s(ver))])) } else { Res::err(o.msg()) }
}
fn backend_info() -> Res {
    let (latest, src) = match crate::os::manifest() {
        Ok(m) => (m.s("backend"), "server"),
        Err(_) => (String::new(), "offline"),
    };
    let cur = env!("CARGO_PKG_VERSION");
    j(obj(vec![("ok", b(true)), ("current", s(cur)), ("latest", s(latest.clone())), ("newer", b(!latest.is_empty() && crate::os::ver_newer(&latest, cur))), ("source", s(src)), ("arch", s(arch()))]))
}

pub fn features() -> Vec<&'static str> {
    let mut f = vec![];
    if cfg().os_mode {
        f.extend(["appopen", "webwin", "screens2", "selfupdate"]);
        if which("grim") {
            f.push("snip");
        }
        if Path::new("/usr/share/hros/liveframe/manifest.json").is_file() {
            f.push("liveframe");
        }
    }
    f
}

pub fn route(req: &Req) -> Option<Res> {
    let p = req.path.as_str();
    let post = req.method == "POST";
    let r = match p {
        "/api/os/apps/handlers" | "/api/os/apps/open" | "/api/os/web/open" | "/api/os/screenshot" | "/api/os/screens/layout" | "/api/os/screens/mirror" | "/api/os/update/backend" if !cfg().os_mode => os_only(),
        "/api/os/apps/handlers" => handlers(&req.q("path")),
        "/api/os/apps/open" if post => {
            let f = req.form();
            open_in_app(f.get("id").map(|x| x.as_str()).unwrap_or(""), f.get("path").map(|x| x.as_str()).unwrap_or(""))
        }
        "/api/os/web/open" if post => web_open(req.form().get("url").map(|x| x.as_str()).unwrap_or("")),
        "/api/os/screenshot" => screenshot(req),
        "/api/os/screens/layout" if post => screens_layout(&req.form()),
        "/api/os/screens/mirror" if post => {
            let f = req.form();
            mirror(f.get("from").map(|x| x.as_str()).unwrap_or(""), f.get("to").map(|x| x.as_str()).unwrap_or(""))
        }
        "/api/os/screens/mirror" => j(obj(vec![("ok", b(true)), ("mirror", setting("screensMirror").unwrap_or(J::Null)), ("hasTool", b(which("wl-mirror")))])),
        "/api/os/update/backend" if post => backend_update(),
        "/api/os/update/backend" => backend_info(),
        _ => return None,
    };

    Some(r)
}
