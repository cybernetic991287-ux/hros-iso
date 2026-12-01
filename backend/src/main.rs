//! hros-backend: the local server behind HrOS 17.
//!
//! On a Mac it keeps HrOS's data in the hros-data folder and gives HrOS real Wi-Fi, battery,
//! internet (weather, search, maps), mail, the AI brain and sync, while HrOS never touches the
//! Mac's own files. When HrOS is the operating system (from the ISO) it also runs the computer:
//! power, sound, screens, Bluetooth, drives, printers, Linux apps, updates, network and heat.
//!
//! Standard library only, so it builds even when crates.io is blocked.

mod ai;
mod data;
mod extra;
mod fsapi;
mod http;
mod json;
mod mail;
mod net;
mod os;
mod root;
mod sync;
mod sys;
mod thermal;
mod util;

use http::{Req, Res};
use json::{arr_s, b, n, obj, s};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use util::*;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn usage() {
    println!(
        "hros-backend {VERSION} — the local server for HrOS 17

USAGE:  hros-backend [options]

  --port N       port to listen on (default 7171, only on this computer)
  --data DIR     where HrOS keeps its data (default: hros-data next to this program)
  --page FILE    the HrOS page to serve (default: hros17.html next to this program)
  --os           run as the operating system (normally found by itself)
  --no-open      don't open HrOS in the browser (Mac)
  --version      show the version

Then open http://127.0.0.1:7171 (the Mac opens it by itself)."
    );
}

fn find_page(exe_dir: &Path) -> Option<PathBuf> {
    let mut c = vec![exe_dir.join("hros17.html"), exe_dir.join("../hros17.html"), exe_dir.join("web/hros17.html")];
    if let Ok(cwd) = std::env::current_dir() {
        c.push(cwd.join("hros17.html"));
    }
    c.push(PathBuf::from("/usr/share/hros/hros17.html"));
    c.into_iter().find(|p| p.is_file()).map(|p| std::fs::canonicalize(&p).unwrap_or(p))
}

fn default_data(exe_dir: &Path, os_mode: bool) -> PathBuf {
    if let Ok(d) = std::env::var("HROS_DATA") {
        return PathBuf::from(d);
    }
    let sys_dir = exe_dir.starts_with("/usr") || exe_dir.starts_with("/opt") || exe_dir.starts_with("/bin");
    if !os_mode && !sys_dir {
        let d = exe_dir.join("hros-data");
        if std::fs::create_dir_all(&d).is_ok() && std::fs::metadata(&d).map(|m| !m.permissions().readonly()).unwrap_or(false) {
            return d;
        }
    }
    home().join(".hros-data")
}

fn features() -> Vec<String> {
    let mut f = vec!["thermal".to_string(), "storage-gen".to_string()];
    if cfg().os_mode {
        for x in ["location", "battery", "hibernate", "net", "proxy", "vpn", "files", "apps", "touchpad", "native-apps", "wake"] {
            f.push(x.into());
        }
    }
    for x in extra::features() {
        f.push(x.into());
    }
    f.push("msmail".into());
    f
}

fn host_ok(req: &Req) -> bool {
    let h = req.header("host");
    let p = cfg().port;
    let ok_host = [format!("127.0.0.1:{}", p), format!("localhost:{}", p), format!("[::1]:{}", p)].contains(&h) || (p == 80 && (h == "127.0.0.1" || h == "localhost"));
    let origin = req.header("origin");
    let ok_origin = origin.is_empty() || origin == "null" || origin.ends_with(&format!("//127.0.0.1:{}", p)) || origin.ends_with(&format!("//localhost:{}", p)) || origin.starts_with("file://") || origin.starts_with("app://");
    ok_host && ok_origin
}

fn serve_file(rel: &str) -> Res {
    let Some(page) = cfg().page.as_ref() else {
        return Res::bytes(200, "text/html; charset=utf-8", b"<!doctype html><meta charset=utf-8><title>HrOS</title><body style=\"font:16px system-ui;padding:40px\"><h1>HrOS page not found</h1><p>Put <b>hros17.html</b> next to hros-backend and start it again.</p>".to_vec());
    };
    if rel.is_empty() || rel == "index.html" || rel == "hros17.html" {
        return match std::fs::read(page) {
            Ok(b) => Res::bytes(200, "text/html; charset=utf-8", b),
            Err(e) => Res::err(e.to_string()),
        };
    }
    let base = page.parent().unwrap_or(Path::new("/"));
    if rel.contains("..") || rel.starts_with('/') || rel.contains('\\') || rel.split('/').any(|x| x.starts_with('.')) {
        return Res::not_found();
    }
    let p = base.join(rel);
    match std::fs::read(&p) {
        Ok(b) if p.is_file() => Res::bytes(200, mime(rel), b).header("Cache-Control", "max-age=3600"),
        _ => Res::not_found(),
    }
}

fn route(req: Req) -> Res {
    if !host_ok(&req) {
        let mut r = Res::err("Not allowed");
        r.status = 403;
        return r;
    }
    let p = req.path.clone();
    if !p.starts_with("/api/") {
        if req.method != "GET" && req.method != "HEAD" {
            return Res::not_found();
        }
        return serve_file(p.trim_start_matches('/'));
    }
    if req.method != "GET" && req.method != "HEAD" && req.header("x-hros") != "1" {
        let mut r = Res::err("Missing X-HrOS header");
        r.status = 403;
        return r;
    }
    if p == "/api/ping" {
        let c = cfg();
        return http::j(obj(vec![
            ("ok", b(true)),
            ("name", s("hros-backend")),
            ("version", s(VERSION)),
            ("osMode", b(c.os_mode)),
            ("live", b(c.live)),
            ("demo", b(false)),
            // no live-page viewer yet: HrOS Search uses Reader view (the HrOS app uses its own browser view)
            ("webPort", n(0.0)),
            ("platform", s(if c.mac { "mac" } else if c.linux { "linux" } else { "other" })),
            ("hrosVersion", s(os::page_version())),
            ("features", arr_s(&features())),
            ("heat", s(thermal::level())),
        ]));
    }
    if p.starts_with("/api/fs/") && !cfg().os_mode {
        return Res::err("This Computer works when HrOS is the operating system. On a Mac, HrOS keeps its own files in the Files app.");
    }
    let r = data::route(&req)
        .or_else(|| sync::route(&req))
        .or_else(|| sys::route(&req))
        .or_else(|| net::route(&req))
        .or_else(|| fsapi::route(&req))
        .or_else(|| mail::route(&req))
        .or_else(|| ai::route(&req))
        .or_else(|| extra::route(&req))
        .or_else(|| os::route(&req));
    r.unwrap_or_else(Res::not_found)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let exe = std::env::current_exe().ok().and_then(|p| std::fs::canonicalize(&p).ok()).unwrap_or_else(|| PathBuf::from(&args[0]));
    let exe_dir = exe.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
    let mac = cfg!(target_os = "macos");
    let linux = cfg!(target_os = "linux");

    let mut port: u16 = std::env::var("HROS_PORT").ok().and_then(|x| x.parse().ok()).unwrap_or(7171);
    let mut data: Option<PathBuf> = None;
    let mut page: Option<PathBuf> = None;
    let mut os_flag = std::env::var("HROS_OS").map(|v| v == "1").unwrap_or(false);
    let mut open = mac;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                // privileged actions (see root.rs); needs a minimal config for paths
                util::set_cfg(util::Cfg { data: PathBuf::from("/tmp"), page: None, port, sync_port: 7172, os_mode: true, live: false, exe: exe.clone(), mac, linux });
                std::process::exit(root::main(&args[i + 1..]));
            }
            "--port" => {
                i += 1;
                port = args.get(i).and_then(|x| x.parse().ok()).unwrap_or(port);
            }
            "--data" => {
                i += 1;
                data = args.get(i).map(PathBuf::from);
            }
            "--page" => {
                i += 1;
                page = args.get(i).map(PathBuf::from);
            }
            "--os" => os_flag = true,
            "--no-open" => open = false,
            "--version" | "-V" => {
                println!("hros-backend {}", VERSION);
                return;
            }
            "--help" | "-h" => {
                usage();
                return;
            }
            other => {
                eprintln!("Unknown option {} (try --help)", other);
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let os_mode = linux && (os_flag || Path::new("/etc/hros-release").exists());
    let live = os_mode && (Path::new("/run/live/medium").exists() || std::fs::read_to_string("/proc/cmdline").map(|c| c.contains("boot=live")).unwrap_or(false));
    let data = data.unwrap_or_else(|| default_data(&exe_dir, os_mode));
    if let Err(e) = std::fs::create_dir_all(&data) {
        eprintln!("Can't use the data folder {}: {}", data.display(), e);
        std::process::exit(1);
    }
    let data = std::fs::canonicalize(&data).unwrap_or(data);
    let page = page.filter(|p| p.is_file()).map(|p| std::fs::canonicalize(&p).unwrap_or(p)).or_else(|| find_page(&exe_dir));
    util::set_cfg(util::Cfg { data: data.clone(), page: page.clone(), port, sync_port: 7172, os_mode, live, exe, mac, linux });

    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Port {} is busy ({}). Is hros-backend already running? Try --port 7181", port, e);
            std::process::exit(1);
        }
    };
    data::init();
    sync::start_if_enabled();
    thermal::start();
    extra::restore_screens();
    if os_mode {
        // after a crash or restart: full speed, the saved charge limit, the last screen settings
        if Path::new("/sys/devices/system/cpu/cpufreq").is_dir() {
            std::thread::spawn(|| {
                let _ = as_root("cpu-cap", &["100", "default"]);
            });
        }
        if let Some(l) = read_s(Path::new("/etc/hros/battery-limit")) {
            let l = l.trim().to_string();
            std::thread::spawn(move || {
                let _ = as_root("battery-limit", &[&l]);
            });
        }
        os::restore_display();
    }
    println!("HrOS backend {} · http://127.0.0.1:{}", VERSION, port);
    println!("  data: {}", data.display());
    println!("  page: {}", page.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "(not found: put hros17.html next to hros-backend)".into()));
    println!("  mode: {}", if os_mode { if live { "operating system (live USB)" } else { "operating system" } } else if mac { "Mac app" } else { "app" });
    if open && mac {
        let url = format!("http://127.0.0.1:{}/", port);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            let _ = run("open", &[&url], 10);
        });
    }
    http::serve(listener, route);
    ai::stop();
    os::stop_all();
    thermal::reset();
}
