//! The computer itself: name, battery, disk, memory, and Wi-Fi (Mac and Linux).

use crate::http::{j, Req, Res};
use crate::json::{self, arr_s, b, n, obj, opt_n, s, J};
use crate::util::*;
use std::path::Path;

// ---------- battery ----------
pub struct Batt {
    pub present: bool,
    pub level: f64,
    pub charging: bool,
    pub plugged: bool,
    pub minutes_left: Option<f64>,
}

pub fn bat_dir() -> Option<std::path::PathBuf> {
    let rd = std::fs::read_dir("/sys/class/power_supply").ok()?;
    let mut v: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| read_s(&p.join("type")).map(|t| t.trim() == "Battery").unwrap_or(false) && read_s(&p.join("scope")).map(|t| t.trim() != "Device").unwrap_or(true)).collect();
    v.sort();
    v.into_iter().next()
}

pub fn battery() -> Batt {
    if cfg().mac {
        let o = run("pmset", &["-g", "batt"], 5).out;
        let ac = o.contains("'AC Power'");
        if let Some(l) = o.lines().find(|l| l.contains("InternalBattery")) {
            let pct = l.split('\t').nth(1).unwrap_or(l).split('%').next().and_then(|x| x.trim().rsplit(' ').next()).and_then(|x| x.parse::<f64>().ok()).unwrap_or(100.0);
            let charging = l.contains("; charging") || l.contains("finishing charge");
            let mins = l.split(';').nth(2).and_then(|x| x.trim().split(' ').next()).and_then(|t| {
                let (h, m) = t.split_once(':')?;
                Some(h.parse::<f64>().ok()? * 60.0 + m.parse::<f64>().ok()?)
            });
            return Batt { present: true, level: pct / 100.0, charging, plugged: ac, minutes_left: mins };
        }
        return Batt { present: false, level: 1.0, charging: false, plugged: true, minutes_left: None };
    }
    let Some(d) = bat_dir() else {
        return Batt { present: false, level: 1.0, charging: false, plugged: true, minutes_left: None };
    };
    let cap = read_num(&d.join("capacity").to_string_lossy()).unwrap_or(100.0);
    let status = read_s(&d.join("status")).unwrap_or_default();
    let status = status.trim();
    let ac = std::fs::read_dir("/sys/class/power_supply")
        .map(|rd| rd.flatten().any(|e| read_s(&e.path().join("type")).map(|t| t.trim() == "Mains").unwrap_or(false) && read_s(&e.path().join("online")).map(|t| t.trim() == "1").unwrap_or(false)))
        .unwrap_or(false);
    let charging = status == "Charging";
    let num = |f: &str| read_num(&d.join(f).to_string_lossy());
    let (now, full, rate) = match (num("energy_now"), num("energy_full"), num("power_now")) {
        (Some(a), Some(b), Some(c)) => (a, b, c),
        _ => (num("charge_now").unwrap_or(0.0), num("charge_full").unwrap_or(0.0), num("current_now").unwrap_or(0.0)),
    };
    let mins = if rate > 1000.0 {
        if charging { Some(((full - now).max(0.0) / rate) * 60.0) } else if !ac { Some((now / rate) * 60.0) } else { None }
    } else {
        None
    };
    Batt { present: true, level: (cap / 100.0).clamp(0.0, 1.0), charging, plugged: ac || status == "Full" || status == "Not charging", minutes_left: mins.map(|m| m.round()) }
}

fn disk() -> J {
    let o = run("df", &["-kP", &home().to_string_lossy()], 5).out;
    if let Some(l) = o.lines().nth(1) {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() >= 4 {
            let total = f[1].parse::<f64>().unwrap_or(0.0) * 1024.0;
            let free = f[3].parse::<f64>().unwrap_or(0.0) * 1024.0;
            return obj(vec![("total", n(total)), ("free", n(free))]);
        }
    }
    J::Null
}

pub fn system() -> J {
    let c = cfg();
    let bt = battery();
    let (model, os, cpu, mem, up) = if c.mac {
        let model = run("sysctl", &["-n", "hw.model"], 5).out.trim().to_string();
        let ver = run("sw_vers", &["-productVersion"], 5).out.trim().to_string();
        let cpu = run("sysctl", &["-n", "machdep.cpu.brand_string"], 5).out.trim().to_string();
        let mem: f64 = run("sysctl", &["-n", "hw.memsize"], 5).out.trim().parse().unwrap_or(0.0);
        let bt_s = run("sysctl", &["-n", "kern.boottime"], 5).out;
        let boot = bt_s.split("sec = ").nth(1).and_then(|x| x.split(',').next()).and_then(|x| x.trim().parse::<u64>().ok());
        (model, format!("macOS {}", ver), cpu, mem, boot.map(|b| (now_s().saturating_sub(b)) as f64))
    } else {
        let model = read_s(Path::new("/sys/class/dmi/id/product_name")).unwrap_or_default().trim().to_string();
        let vendor = read_s(Path::new("/sys/class/dmi/id/sys_vendor")).unwrap_or_default().trim().to_string();
        let model = if !vendor.is_empty() && !model.starts_with(&vendor) && !vendor.contains("To be filled") { format!("{} {}", vendor, model) } else { model };
        let osr = read_s(Path::new("/etc/os-release")).unwrap_or_default();
        let os = if c.os_mode {
            "HrOS 17".to_string()
        } else {
            osr.lines().find(|l| l.starts_with("PRETTY_NAME=")).map(|l| l[12..].trim_matches('"').to_string()).unwrap_or_else(|| "Linux".into())
        };
        let cpu = read_s(Path::new("/proc/cpuinfo")).unwrap_or_default().lines().find(|l| l.starts_with("model name")).and_then(|l| l.split(':').nth(1)).map(|x| x.trim().to_string()).unwrap_or_default();
        let mem = read_s(Path::new("/proc/meminfo")).unwrap_or_default().lines().find(|l| l.starts_with("MemTotal")).and_then(|l| l.split_whitespace().nth(1)).and_then(|x| x.parse::<f64>().ok()).map(|k| k * 1024.0).unwrap_or(0.0);
        let up = read_s(Path::new("/proc/uptime")).and_then(|t| t.split_whitespace().next().and_then(|x| x.parse::<f64>().ok()));
        (model, os, cpu, mem, up)
    };
    obj(vec![
        ("ok", b(true)),
        ("name", s(hostname())),
        ("model", s(model)),
        ("os", s(os)),
        ("cpu", s(cpu)),
        ("memory", n(mem)),
        ("battery", obj(vec![("present", b(bt.present)), ("level", n(bt.level)), ("charging", b(bt.charging)), ("plugged", b(bt.plugged)), ("minutesLeft", opt_n(bt.minutes_left))])),
        ("disk", disk()),
        ("uptime", opt_n(up)),
    ])
}

// ---------- Wi-Fi ----------
fn mac_wifi_dev() -> Option<String> {
    let o = run("networksetup", &["-listallhardwareports"], 8).out;
    let mut lines = o.lines();
    while let Some(l) = lines.next() {
        if l.contains("Wi-Fi") || l.contains("AirPort") {
            if let Some(d) = lines.next() {
                return d.split(": ").nth(1).map(|x| x.trim().to_string());
            }
        }
    }
    None
}
fn lx_wifi_dev() -> Option<String> {
    let o = run("nmcli", &["-t", "-f", "DEVICE,TYPE", "device"], 8);
    o.out.lines().find(|l| l.ends_with(":wifi")).map(|l| l.split(':').next().unwrap_or("").to_string())
}
/// nmcli -t escapes ':' as '\:'
fn nm_split(l: &str) -> Vec<String> {
    let mut v = vec![String::new()];
    let mut esc = false;
    for c in l.chars() {
        if esc {
            v.last_mut().unwrap().push(c);
            esc = false;
        } else if c == '\\' {
            esc = true;
        } else if c == ':' {
            v.push(String::new());
        } else {
            v.last_mut().unwrap().push(c);
        }
    }
    v
}

fn wifi_status() -> J {
    if cfg().mac {
        let Some(dev) = mac_wifi_dev() else { return obj(vec![("ok", b(false)), ("error", s("No Wi-Fi hardware found"))]) };
        let power = run("networksetup", &["-getairportpower", &dev], 8).out.trim().ends_with("On");
        let mut ssid = run("networksetup", &["-getairportnetwork", &dev], 8).out.split("Network: ").nth(1).map(|x| x.trim().to_string()).unwrap_or_default();
        if ssid.is_empty() {
            let sm = run("ipconfig", &["getsummary", &dev], 8).out;
            ssid = sm.lines().find(|l| l.trim_start().starts_with("SSID :")).map(|l| l.splitn(2, ':').nth(1).unwrap_or("").trim().to_string()).unwrap_or_default();
            if ssid == "<redacted>" {
                ssid.clear();
            }
        }
        let ip = run("ipconfig", &["getifaddr", &dev], 5).out.trim().to_string();
        let hidden = ssid.is_empty() && !ip.is_empty();
        return obj(vec![("ok", b(true)), ("power", b(power)), ("ssid", s(ssid)), ("ip", s(ip)), ("interface", s(dev)), ("nameHidden", b(hidden))]);
    }
    if !which("nmcli") {
        return obj(vec![("ok", b(false)), ("error", s("No Wi-Fi control on this computer (NetworkManager is missing)"))]);
    }
    let Some(dev) = lx_wifi_dev() else { return obj(vec![("ok", b(false)), ("error", s("No Wi-Fi hardware found"))]) };
    let power = run("nmcli", &["radio", "wifi"], 8).out.trim() == "enabled";
    let ssid = run("nmcli", &["-t", "-f", "ACTIVE,SSID", "device", "wifi", "list", "ifname", &dev, "--rescan", "no"], 10).out.lines().map(nm_split).find(|f| f.first().map(|x| x == "yes").unwrap_or(false)).and_then(|f| f.get(1).cloned()).unwrap_or_default();
    let ip = run("nmcli", &["-g", "IP4.ADDRESS", "device", "show", &dev], 8).out.lines().next().unwrap_or("").split('/').next().unwrap_or("").trim().to_string();
    obj(vec![("ok", b(true)), ("power", b(power)), ("ssid", s(ssid)), ("ip", s(ip)), ("interface", s(dev)), ("nameHidden", b(false))])
}

fn wifi_scan() -> J {
    let mut nets: Vec<(String, Option<f64>, String, bool)> = Vec::new();
    if cfg().mac {
        let cur = wifi_status().s("ssid");
        let o = run("system_profiler", &["SPAirPortDataType", "-json"], 30);
        let v = json::parse(&o.out).unwrap_or(J::Null);
        fn walk(v: &J, out: &mut Vec<(String, Option<f64>, String, bool)>, cur: &str) {
            match v {
                J::Obj(items) => {
                    for (k, x) in items {
                        if k == "spairport_airport_other_local_wireless_networks" || k == "spairport_current_network_information" {
                            let list: Vec<J> = match x {
                                J::Arr(a) => a.clone(),
                                o @ J::Obj(_) => vec![o.clone()],
                                _ => vec![],
                            };
                            for nw in list {
                                let name = nw.s("_name");
                                if name.is_empty() {
                                    continue;
                                }
                                let sig = nw.s("spairport_signal_noise").split(" dBm").next().and_then(|x| x.trim().replace('−', "-").parse::<f64>().ok());
                                let sec = nw.s("spairport_security_mode").replace("spairport_security_mode_", "");
                                let sec = if sec.is_empty() || sec == "none" { "None".to_string() } else { sec.replace('_', " ") };
                                let current = k == "spairport_current_network_information" || name == cur;
                                out.push((name, sig, sec, current));
                            }
                        } else {
                            walk(x, out, cur);
                        }
                    }
                }
                J::Arr(a) => a.iter().for_each(|x| walk(x, out, cur)),
                _ => {}
            }
        }
        walk(&v, &mut nets, &cur);
        if nets.is_empty() && !o.ok() {
            return obj(vec![("ok", b(false)), ("error", s(o.msg()))]);
        }
    } else {
        let Some(dev) = lx_wifi_dev() else { return obj(vec![("ok", b(false)), ("error", s("No Wi-Fi hardware found"))]) };
        let o = run("nmcli", &["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "device", "wifi", "list", "ifname", &dev, "--rescan", "yes"], 25);
        if !o.ok() {
            return obj(vec![("ok", b(false)), ("error", s(o.msg()))]);
        }
        for l in o.out.lines() {
            let f = nm_split(l);
            if f.len() < 4 || f[1].is_empty() {
                continue;
            }
            let pct: f64 = f[2].parse().unwrap_or(0.0);
            let sec = if f[3].trim().is_empty() || f[3] == "--" { "None".into() } else { f[3].clone() };
            nets.push((f[1].clone(), Some((pct / 2.0 - 100.0).round()), sec, f[0] == "*"));
        }
    }
    // one entry per name: the strongest
    let mut best: Vec<(String, Option<f64>, String, bool)> = Vec::new();
    for x in nets {
        if let Some(e) = best.iter_mut().find(|e| e.0 == x.0) {
            if x.1.unwrap_or(-200.0) > e.1.unwrap_or(-200.0) {
                e.1 = x.1;
            }
            e.3 |= x.3;
        } else {
            best.push(x);
        }
    }
    best.sort_by(|a, b| b.3.cmp(&a.3).then(b.1.unwrap_or(-200.0).partial_cmp(&a.1.unwrap_or(-200.0)).unwrap_or(std::cmp::Ordering::Equal)));
    let list = best.into_iter().map(|(ssid, sig, sec, cur)| obj(vec![("ssid", s(ssid)), ("signal", opt_n(sig)), ("security", s(sec)), ("current", b(cur))])).collect();
    obj(vec![("ok", b(true)), ("networks", J::Arr(list))])
}

fn wifi_known() -> Vec<String> {
    if cfg().mac {
        let Some(dev) = mac_wifi_dev() else { return vec![] };
        return run("networksetup", &["-listpreferredwirelessnetworks", &dev], 8).out.lines().skip(1).map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
    }
    run("nmcli", &["-t", "-f", "NAME,TYPE", "connection", "show"], 8).out.lines().map(nm_split).filter(|f| f.get(1).map(|t| t.contains("wireless")).unwrap_or(false)).map(|f| f[0].clone()).collect()
}

fn wifi_power(on: bool) -> Res {
    if cfg().mac {
        let Some(dev) = mac_wifi_dev() else { return Res::err("No Wi-Fi hardware found") };
        let o = run("networksetup", &["-setairportpower", &dev, if on { "on" } else { "off" }], 15);
        return if o.ok() && o.out.trim().is_empty() { j(obj(vec![("ok", b(true)), ("message", s(if on { "Wi-Fi is on" } else { "Wi-Fi is off" }))])) } else { Res::err(o.msg()) };
    }
    let o = run("nmcli", &["radio", "wifi", if on { "on" } else { "off" }], 15);
    if o.ok() { j(obj(vec![("ok", b(true)), ("message", s(if on { "Wi-Fi is on" } else { "Wi-Fi is off" }))])) } else { Res::err(o.msg()) }
}

fn wifi_connect(ssid: &str, pw: &str) -> Res {
    if ssid.is_empty() || ssid.len() > 64 || ssid.starts_with('-') {
        return Res::err("Pick a network first");
    }
    if cfg().mac {
        let Some(dev) = mac_wifi_dev() else { return Res::err("No Wi-Fi hardware found") };
        let mut a = vec!["-setairportnetwork", dev.as_str(), ssid];
        if !pw.is_empty() {
            a.push(pw);
        }
        let o = run("networksetup", &a, 40);
        let t = o.out.trim();
        if o.ok() && t.is_empty() {
            return j(obj(vec![("ok", b(true)), ("message", s(format!("Connected to {}", ssid)))]));
        }
        let msg = if t.contains("password") || t.contains("-3905") { "That password didn't work".to_string() } else if t.is_empty() { o.msg() } else { t.to_string() };
        return Res::err(msg);
    }
    let known = wifi_known().iter().any(|k| k == ssid);
    let o = if pw.is_empty() && known {
        run("nmcli", &["connection", "up", "id", ssid], 45)
    } else if pw.is_empty() {
        run("nmcli", &["device", "wifi", "connect", ssid], 45)
    } else {
        run("nmcli", &["device", "wifi", "connect", ssid, "password", pw], 45)
    };
    if o.ok() {
        j(obj(vec![("ok", b(true)), ("message", s(format!("Connected to {}", ssid)))]))
    } else {
        let m = o.msg();
        Res::err(if m.contains("Secrets were required") || m.contains("802-1X") || m.contains("password") { "That password didn't work".to_string() } else { m })
    }
}

pub fn set_private(p: &Path) {
    let _ = run("chmod", &["600", &p.to_string_lossy()], 5);
}

pub fn route(req: &Req) -> Option<Res> {
    let post = req.method == "POST";
    Some(match req.path.as_str() {
        "/api/system" => j(system()),
        "/api/wifi/status" => j(wifi_status()),
        "/api/wifi/scan" => j(wifi_scan()),
        "/api/wifi/known" => j(obj(vec![("ok", b(true)), ("known", arr_s(&wifi_known()))])),
        "/api/wifi/power" if post => wifi_power(req.form().get("on").map(|v| v == "1").unwrap_or(true)),
        "/api/wifi/connect" if post => {
            let f = req.form();
            wifi_connect(f.get("ssid").map(|x| x.as_str()).unwrap_or(""), f.get("password").map(|x| x.as_str()).unwrap_or(""))
        }
        _ => return None,
    })
}
