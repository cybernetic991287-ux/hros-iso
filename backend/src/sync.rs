//! Sync between two HrOS computers on the same network.
//! The computer running HrOS as the OS "hosts" (listens on the local network, port 7172, only with the code).
//! The other one (for example HrOS on a Mac) calls /api/sync/remote, which this backend forwards.

use crate::data;
use crate::http::{self, j, Req, Res};
use crate::json::{self, arr_s, b, n, obj, s, J};
use crate::util::*;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

static RUNNING: AtomicBool = AtomicBool::new(false);
static STOP: AtomicBool = AtomicBool::new(false);
static FAILS: Mutex<(u32, u64)> = Mutex::new((0, 0));

fn state() -> (bool, String) {
    let en = setting("syncEnabled").map(|v| v == J::Bool(true)).unwrap_or(false);
    let code = setting("syncCode").and_then(|v| v.str().map(|x| x.to_string())).unwrap_or_default();
    (en, code)
}
fn new_code() -> String {
    // no 0/O/1/I so it's easy to type
    const A: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let r = random_bytes(8);
    let c: String = r.iter().map(|x| A[(*x as usize) % A.len()] as char).collect();
    format!("{}-{}", &c[..4], &c[4..])
}
pub fn can_host() -> bool {
    cfg().os_mode
}

pub fn start_if_enabled() {
    let (en, code) = state();
    if en && !code.is_empty() && can_host() {
        start();
    }
}
fn start() {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    STOP.store(false, Ordering::SeqCst);
    let port = cfg().sync_port;
    std::thread::spawn(move || {
        let l = match TcpListener::bind(("0.0.0.0", port)) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("sync: can't listen on port {}: {}", port, e);
                RUNNING.store(false, Ordering::SeqCst);
                return;
            }
        };
        let _ = l.set_nonblocking(true);
        eprintln!("sync: listening on port {}", port);
        loop {
            if STOP.load(Ordering::SeqCst) {
                break;
            }
            match l.accept() {
                Ok((st, _)) => {
                    let _ = st.set_nonblocking(false);
                    std::thread::spawn(move || http::serve_one(st, peer_route));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
        RUNNING.store(false, Ordering::SeqCst);
        eprintln!("sync: stopped");
    });
}
fn stop() {
    STOP.store(true, Ordering::SeqCst);
}

fn same(a: &str, b: &str) -> bool {
    // compare without leaking how much matched
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// what the other computer may ask for (only with the right code)
fn peer_route(req: Req) -> Res {
    let (en, code) = state();
    if !en || code.is_empty() {
        let mut r = Res::err("Sync is off on this computer");
        r.status = 403;
        return r;
    }
    {
        let f = FAILS.lock().map(|g| *g).unwrap_or((0, 0));
        if f.0 >= 5 && now_s() < f.1 + 60 {
            let mut r = Res::err("Too many wrong codes. Wait a minute.");
            r.status = 403;
            return r;
        }
    }
    if !same(&req.header("x-hros-code").to_uppercase(), &code) {
        if let Ok(mut g) = FAILS.lock() {
            g.0 += 1;
            g.1 = now_s();
        }
        std::thread::sleep(Duration::from_millis(800));
        let mut r = Res::err("Wrong sync code");
        r.status = 403;
        return r;
    }
    if let Ok(mut g) = FAILS.lock() {
        *g = (0, 0);
    }
    let post = req.method == "POST";
    match req.path.as_str() {
        "/sync/hello" => j(obj(vec![("ok", b(true)), ("name", s(hostname())), ("app", s("hros-backend"))])),
        "/sync/storage" if post => match data::storage_write(&req.body) {
            Ok(()) => {
                data::bump_gen();
                Res::ok()
            }
            Err(e) => Res::err(e),
        },
        "/sync/storage" => j(data::storage_json()),
        "/sync/files" => j(obj(vec![("ok", b(true)), ("files", data::files_list())])),
        "/sync/file" if post => match data::file_put(&req.q("id"), &req.q("meta"), &req.body) {
            Ok(()) => Res::ok(),
            Err(e) => Res::err(e),
        },
        "/sync/file" => data::file_get(&req.q("id")),
        "/sync/done" => {
            data::bump_gen();
            Res::ok()
        }
        _ => Res::not_found(),
    }
}

pub fn route(req: &Req) -> Option<Res> {
    let post = req.method == "POST";
    Some(match req.path.as_str() {
        "/api/sync/status" => {
            let (en, code) = state();
            j(obj(vec![
                ("ok", b(true)),
                ("gen", n(data::GEN.load(Ordering::SeqCst) as f64)),
                ("canHost", b(can_host())),
                ("enabled", b(en && can_host())),
                ("running", b(RUNNING.load(Ordering::SeqCst))),
                ("code", s(if en { code } else { String::new() })),
                ("ips", arr_s(&if en { local_ips() } else { vec![] })),
                ("port", n(cfg().sync_port as f64)),
            ]))
        }
        "/api/sync/setup" if post => {
            if !can_host() {
                return Some(Res::err("Only HrOS running as the operating system can be synced to"));
            }
            let f = req.form();
            let en = f.get("enable").map(|v| v == "1").unwrap_or(false);
            let (_, mut code) = state();
            if code.is_empty() || f.get("renew").map(|v| v == "1").unwrap_or(false) {
                code = new_code();
                set_setting("syncCode", s(code.clone()));
            }
            set_setting("syncEnabled", b(en));
            if en {
                crate::os::firewall_allow_sync(true);
                start();
            } else {
                crate::os::firewall_allow_sync(false);
                stop();
            }
            Res::ok()
        }
        "/api/sync/remote" => remote(req),
        _ => return None,
    })
}

/// forwards a sync step to the other computer
fn remote(req: &Req) -> Res {
    let host = req.q("host");
    let code = req.q("code").trim().to_uppercase();
    let path = req.q("path");
    let (host, port) = match host.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => (h.to_string(), p.parse().unwrap()),
        _ => (host.clone(), cfg().sync_port),
    };
    if !safe_id(&host, ".-:") || !path.starts_with("/sync/") || path.contains("..") || code.len() > 20 {
        return Res::err("That address or code doesn't look right");
    }
    let method = if req.method == "POST" { "POST" } else { "GET" };
    let mut hdr = vec![("X-HrOS-Code", code)];
    if method == "POST" {
        hdr.push(("Content-Type", req.header("content-type")));
    }
    match http::request(method, &host, port, &path, &hdr, &req.body, Duration::from_secs(300)) {
        Ok(r) => {
            let ct = r.headers.get("content-type").cloned().unwrap_or_else(|| "application/octet-stream".into());
            let status = r.status;
            let body = r.bytes();
            if status == 403 {
                let msg = json::parse(&String::from_utf8_lossy(&body)).ok().map(|v| v.s("error")).filter(|m| !m.is_empty()).unwrap_or_else(|| "Wrong sync code".into());
                return Res::err(msg);
            }
            if status == 404 {
                return Res::err("The other computer doesn't know that sync step (update HrOS on both)");
            }
            Res::bytes(200, &ct, body)
        }
        Err(e) => Res::err(format!("Couldn't reach {} ({}). Are both computers on the same Wi-Fi, with sync turned on?", host, e)),
    }
}
