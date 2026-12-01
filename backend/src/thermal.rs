//! Heat control. Every few seconds: read the CPU temperature, and when it gets too hot for the chosen
//! mode, lower the CPU's top speed a little (and run the fan harder where the laptop allows it).
//! When it cools down, the speed comes back slowly ("compensation"), so it doesn't jump between
//! fast and slow. On a Mac, macOS controls this itself: HrOS only reads how hot macOS says it is.

use crate::http::{j, Req, Res};
use crate::json::{b, n, obj, opt_n, s, J};
use crate::util::*;
use std::sync::Mutex;
use std::time::Duration;

const TICK: u64 = 4;

#[derive(Clone)]
struct Heat {
    temp: Option<f64>,
    ema: Option<f64>,
    source: String,
    load: Option<f64>,
    fan: Option<f64>,
    cap: f64,
    applied: f64,
    control: bool,
    fan_full: bool,
    level: String,
    mac_limit: Option<f64>,
    hist: Vec<(u64, f64, f64)>,
    last_cpu: Option<(u64, u64)>,
}
static H: Mutex<Option<Heat>> = Mutex::new(None);

pub fn mode() -> String {
    setting("heatMode").and_then(|v| v.str().map(|x| x.to_string())).filter(|m| ["quiet", "balanced", "performance"].contains(&m.as_str())).unwrap_or_else(|| "balanced".into())
}
fn target(m: &str) -> f64 {
    match m {
        "quiet" => 68.0,
        "performance" => 90.0,
        _ => 80.0,
    }
}
const CRITICAL: f64 = 96.0;

/// the hottest CPU sensor, in °C
fn read_temp() -> (Option<f64>, String) {
    // for testing on a computer without sensors: HROS_FAKE_TEMP=/path/to/file with °C in it
    if let Ok(f) = std::env::var("HROS_FAKE_TEMP") {
        return (read_num(&f), "test".into());
    }
    let mut best: Option<(f64, String)> = None;
    fn consider(best: &mut Option<(f64, String)>, v: f64, name: String) {
        if (5.0..130.0).contains(&v) && best.as_ref().map(|b| v > b.0).unwrap_or(true) {
            *best = Some((v, name));
        }
    }
    // hwmon: coretemp (Intel), k10temp (AMD), cpu_thermal (ARM)
    if let Ok(rd) = std::fs::read_dir("/sys/class/hwmon") {
        for e in rd.flatten() {
            let p = e.path();
            let name = read_s(&p.join("name")).unwrap_or_default().trim().to_string();
            if !["coretemp", "k10temp", "zenpower", "cpu_thermal", "soc_thermal", "acpitz", "thinkpad"].contains(&name.as_str()) {
                continue;
            }
            for i in 1..40 {
                if let Some(v) = read_num(&p.join(format!("temp{}_input", i)).to_string_lossy()) {
                    consider(&mut best, v / 1000.0, name.clone());
                }
            }
        }
    }
    if best.is_none() {
        if let Ok(rd) = std::fs::read_dir("/sys/class/thermal") {
            for e in rd.flatten() {
                let p = e.path();
                let ty = read_s(&p.join("type")).unwrap_or_default().trim().to_string();
                if !(ty.contains("x86_pkg") || ty.contains("cpu") || ty.contains("acpitz") || ty.contains("soc") || ty.contains("TCPU")) {
                    continue;
                }
                if let Some(v) = read_num(&p.join("temp").to_string_lossy()) {
                    consider(&mut best, v / 1000.0, ty);
                }
            }
        }
    }
    match best {
        Some((v, nme)) => (Some((v * 10.0).round() / 10.0), nme),
        None => (None, String::new()),
    }
}
fn read_fan() -> Option<f64> {
    let rd = std::fs::read_dir("/sys/class/hwmon").ok()?;
    let mut mx: Option<f64> = None;
    for e in rd.flatten() {
        for i in 1..6 {
            if let Some(v) = read_num(&e.path().join(format!("fan{}_input", i)).to_string_lossy()) {
                if v > 0.0 {
                    mx = Some(mx.map(|m: f64| m.max(v)).unwrap_or(v));
                }
            }
        }
    }
    mx
}
fn read_cpu() -> Option<(u64, u64)> {
    let t = read_s(std::path::Path::new("/proc/stat"))?;
    let l = t.lines().next()?;
    let v: Vec<u64> = l.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    if v.len() < 5 {
        return None;
    }
    let idle = v[3] + v.get(4).copied().unwrap_or(0);
    Some((v.iter().sum(), idle))
}
fn mac_limit() -> Option<f64> {
    let o = run("pmset", &["-g", "therm"], 5).out;
    o.lines().find(|l| l.contains("CPU_Speed_Limit")).and_then(|l| l.split('=').nth(1)).and_then(|x| x.trim().parse().ok())
}
fn epp_for(m: &str, hot: bool) -> &'static str {
    if hot {
        return "balance_power";
    }
    match m {
        "quiet" => "power",
        "performance" => "performance",
        _ => "balance_performance",
    }
}

fn tick(h: &mut Heat) {
    let m = mode();
    if cfg().mac {
        h.mac_limit = mac_limit();
        h.level = match h.mac_limit {
            Some(x) if x < 70.0 => "hot",
            Some(x) if x < 100.0 => "warm",
            _ => "cool",
        }
        .into();
        h.control = false;
        h.hist.push((now_s(), h.mac_limit.unwrap_or(100.0), 100.0));
    } else {
        let (t, src) = read_temp();
        h.temp = t;
        h.source = src;
        h.fan = read_fan();
        let cpu = read_cpu();
        if let (Some((a1, i1)), Some((a0, i0))) = (cpu, h.last_cpu) {
            let da = a1.saturating_sub(a0) as f64;
            if da > 0.0 {
                h.load = Some(((1.0 - (i1.saturating_sub(i0)) as f64 / da) * 100.0).clamp(0.0, 100.0).round());
            }
        }
        h.last_cpu = cpu;
        let Some(t) = t else {
            h.level = "cool".into();
            return;
        };
        let ema = h.ema.map(|e| e * 0.6 + t * 0.4).unwrap_or(t);
        h.ema = Some(ema);
        let tg = target(&m);
        // too hot: take speed away, more when it's further over
        if ema > tg + 2.0 {
            h.cap = (h.cap - (4.0 + (ema - tg) * 1.5)).max(40.0);
        } else if ema < tg - 6.0 {
            // cool again: give speed back slowly
            h.cap = (h.cap + 3.0 + ((tg - 6.0 - ema).clamp(0.0, 12.0)) * 0.5).min(100.0);
        }
        if ema >= CRITICAL {
            h.cap = 40.0;
        }
        h.level = if ema >= CRITICAL - 2.0 { "critical" } else if ema > tg { "hot" } else if ema > tg - 10.0 { "warm" } else { "cool" }.into();
        // apply only real changes, so it isn't writing all the time
        if cfg().os_mode && h.control && ((h.cap - h.applied).abs() >= 5.0 || (h.cap >= 100.0 && h.applied < 100.0)) {
            let cap = h.cap.round() as u32;
            let o = as_root("cpu-cap", &[&cap.to_string(), epp_for(&m, h.level == "hot" || h.level == "critical")]);
            if o.ok() {
                h.applied = h.cap;
            } else {
                // a virtual machine or a CPU that doesn't allow it: stop trying
                h.control = false;
            }
        }
        // the fan (ThinkPads and a few others allow it)
        if cfg().os_mode && std::path::Path::new("/proc/acpi/ibm/fan").exists() {
            if !h.fan_full && ema > tg + 5.0 {
                if as_root("fan", &["full"]).ok() {
                    h.fan_full = true;
                }
            } else if h.fan_full && ema < tg - 5.0 && as_root("fan", &["auto"]).ok() {
                h.fan_full = false;
            }
        }
        h.hist.push((now_s(), t, h.cap));
    }
    let keep = (30 * 60 / TICK) as usize;
    if h.hist.len() > keep {
        let cut = h.hist.len() - keep;
        h.hist.drain(..cut);
    }
}

pub fn start() {
    let has_cpufreq = std::path::Path::new("/sys/devices/system/cpu/cpufreq").is_dir();
    if let Ok(mut g) = H.lock() {
        *g = Some(Heat { temp: None, ema: None, source: String::new(), load: None, fan: None, cap: 100.0, applied: 100.0, control: cfg().os_mode && has_cpufreq, fan_full: false, level: "cool".into(), mac_limit: None, hist: vec![], last_cpu: None });
    }
    std::thread::spawn(|| loop {
        let mut snapshot = H.lock().ok().and_then(|g| g.clone());
        if let Some(h) = snapshot.as_mut() {
            tick(h);
            if let Ok(mut g) = H.lock() {
                *g = Some(h.clone());
            }
        }
        std::thread::sleep(Duration::from_secs(TICK));
    });
}

/// gives the full speed back (when the backend stops)
pub fn reset() {
    if let Ok(g) = H.lock() {
        if let Some(h) = g.as_ref() {
            if cfg().os_mode && h.applied < 100.0 {
                let _ = as_root("cpu-cap", &["100", epp_for(&mode(), false)]);
            }
            if h.fan_full {
                let _ = as_root("fan", &["auto"]);
            }
        }
    }
}

pub fn level() -> String {
    H.lock().ok().and_then(|g| g.as_ref().map(|h| h.level.clone())).unwrap_or_else(|| "cool".into())
}

pub fn route(req: &Req) -> Option<Res> {
    if req.path != "/api/os/thermal" {
        return None;
    }
    if req.method == "POST" {
        let m = req.form().get("mode").cloned().unwrap_or_default();
        if !["quiet", "balanced", "performance"].contains(&m.as_str()) {
            return Some(Res::err("Pick Quiet, Balanced or Performance"));
        }
        set_setting("heatMode", s(m));
        // a new mode: let the control try again from the top
        if let Ok(mut g) = H.lock() {
            if let Some(h) = g.as_mut() {
                h.control = cfg().os_mode && std::path::Path::new("/sys/devices/system/cpu/cpufreq").is_dir();
                h.cap = h.cap.max(70.0);
            }
        }
        return Some(Res::ok());
    }
    let h = H.lock().ok().and_then(|g| g.clone());
    let Some(h) = h else { return Some(Res::err("Heat control isn't running")) };
    let m = mode();
    let hist: Vec<J> = h.hist.iter().map(|(t, v, c)| J::Arr(vec![n(*t as f64), n(*v), n(*c)])).collect();
    Some(j(obj(vec![
        ("ok", b(true)),
        ("platform", s(if cfg().mac { "mac" } else { "linux" })),
        ("tempC", opt_n(h.temp)),
        ("smoothC", opt_n(h.ema.map(|x| (x * 10.0).round() / 10.0))),
        ("source", s(h.source)),
        ("level", s(h.level)),
        ("mode", s(m.clone())),
        ("targetC", n(target(&m))),
        ("capPct", n(h.cap.round())),
        ("control", b(h.control)),
        ("fanRpm", opt_n(h.fan)),
        ("fanBoost", b(h.fan_full)),
        ("load", opt_n(h.load)),
        ("macSpeedLimit", opt_n(h.mac_limit)),
        ("history", J::Arr(hist)),
    ])))
}
