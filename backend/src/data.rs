//! HrOS's saved data: settings (localStorage), accounts, the Files library, restore points.
//! Everything lives in the hros-data folder, one sub-folder per account ("profile").

use crate::http::{j, Req, Res};
use crate::json::{self, b, n, obj, s, J};
use crate::util::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static LOCK: Mutex<()> = Mutex::new(());
pub static GEN: AtomicU64 = AtomicU64::new(0);

pub fn init() {
    let g = read_s(&cfg().data.join("sync-gen")).and_then(|t| t.trim().parse().ok()).unwrap_or(1);
    GEN.store(g, Ordering::SeqCst);
    let _ = std::fs::create_dir_all(profile_dir());
}

/// sync from another computer changed the data: pages holding the old data must reload
pub fn bump_gen() -> u64 {
    let g = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let _ = std::fs::write(cfg().data.join("sync-gen"), g.to_string());
    g
}

pub fn profile() -> String {
    let p = read_s(&cfg().data.join("profile.txt")).unwrap_or_default();
    let p = p.trim();
    if safe_id(p, "-_") { p.to_string() } else { "main".into() }
}
pub fn profile_dir_of(id: &str) -> PathBuf {
    cfg().data.join("profiles").join(id)
}
pub fn profile_dir() -> PathBuf {
    profile_dir_of(&profile())
}
fn files_dir() -> PathBuf {
    profile_dir().join("files")
}

// ---------- settings (the page's localStorage) ----------
pub fn storage_json() -> J {
    match read_s(&profile_dir().join("storage.json")) {
        Some(t) if t.trim_start().starts_with('{') => obj(vec![("ok", b(true)), ("exists", b(true)), ("data", J::Raw(t))]),
        _ => obj(vec![("ok", b(true)), ("exists", b(false)), ("data", J::Null)]),
    }
}
pub fn storage_write(body: &[u8]) -> Result<(), String> {
    let t = String::from_utf8_lossy(body);
    let tt = t.trim();
    if !(tt.starts_with('{') && tt.ends_with('}')) {
        return Err("That isn't HrOS data".into());
    }
    if tt.len() < 64 * 1024 * 1024 && json::parse(tt).is_err() {
        return Err("That HrOS data is damaged".into());
    }
    let _g = LOCK.lock().map_err(|_| "busy")?;
    write_atomic(&profile_dir().join("storage.json"), tt.as_bytes()).map_err(|e| e.to_string())
}

// ---------- the Files library ----------
fn clean_id(id: &str) -> Option<String> {
    if safe_id(id, "-_.") && !id.contains("..") { Some(id.to_string()) } else { None }
}
pub fn files_list() -> J {
    let mut v = Vec::new();
    if let Ok(rd) = std::fs::read_dir(files_dir()) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x == "json").unwrap_or(false) {
                if let Some(m) = read_s(&p).and_then(|t| json::parse(&t).ok()) {
                    v.push(m);
                }
            }
        }
    }
    J::Arr(v)
}
pub fn file_get(id: &str) -> Res {
    let Some(id) = clean_id(id) else { return Res::not_found() };
    let d = files_dir();
    match std::fs::read(d.join(format!("{}.bin", id))) {
        Ok(bytes) => {
            let meta = read_s(&d.join(format!("{}.json", id))).and_then(|t| json::parse(&t).ok()).unwrap_or(J::Null);
            let ct = meta.s("type");
            Res::bytes(200, if ct.is_empty() { "application/octet-stream" } else { &ct }, bytes)
        }
        Err(_) => Res::not_found(),
    }
}
pub fn file_put(id: &str, meta: &str, body: &[u8]) -> Result<(), String> {
    let id = clean_id(id).ok_or("bad id")?;
    let m = json::parse(meta).unwrap_or(obj(vec![("id", s(id.clone()))]));
    let d = files_dir();
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    write_atomic(&d.join(format!("{}.bin", id)), body).map_err(|e| e.to_string())?;
    write_atomic(&d.join(format!("{}.json", id)), m.to_string().as_bytes()).map_err(|e| e.to_string())
}
pub fn file_delete(id: &str) {
    if let Some(id) = clean_id(id) {
        let d = files_dir();
        let _ = std::fs::remove_file(d.join(format!("{}.bin", id)));
        let _ = std::fs::remove_file(d.join(format!("{}.json", id)));
    }
}

// ---------- restore points ----------
fn rp_dir() -> PathBuf {
    profile_dir().join("restore")
}
fn rp_list() -> Vec<J> {
    let mut v: Vec<J> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(rp_dir()) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().map(|x| x == "json").unwrap_or(false) {
                if let Some(m) = read_s(&p).and_then(|t| json::parse(&t).ok()) {
                    v.push(m);
                }
            }
        }
    }
    v.sort_by(|a, b| b.get("t").and_then(|x| x.num()).unwrap_or(0.0).partial_cmp(&a.get("t").and_then(|x| x.num()).unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal));
    v
}

pub fn route(req: &Req) -> Option<Res> {
    let p = req.path.as_str();
    let post = req.method == "POST";
    Some(match p {
        "/api/data/storage" if post => {
            if let Ok(g) = req.q("gen").parse::<u64>() {
                if g != GEN.load(Ordering::SeqCst) {
                    return Some(Res::err("synced"));
                }
            }
            match storage_write(&req.body) {
                Ok(()) => Res::ok(),
                Err(e) => Res::err(e),
            }
        }
        "/api/data/storage" => j(storage_json()),
        "/api/data/files" => j(obj(vec![("ok", b(true)), ("files", files_list())])),
        "/api/data/file" if post => match file_put(&req.q("id"), &req.q("meta"), &req.body) {
            Ok(()) => Res::ok(),
            Err(e) => Res::err(e),
        },
        "/api/data/file" => file_get(&req.q("id")),
        "/api/data/file-delete" => {
            file_delete(&req.form().get("id").cloned().unwrap_or_default());
            Res::ok()
        }
        "/api/data/files-wipe" => {
            let _ = std::fs::remove_dir_all(files_dir());
            Res::ok()
        }
        "/api/data/accounts" if post => {
            let t = req.body_str();
            match json::parse(&t) {
                Ok(J::Arr(_)) => match write_atomic(&cfg().data.join("accounts.json"), t.as_bytes()) {
                    Ok(()) => Res::ok(),
                    Err(e) => Res::err(e.to_string()),
                },
                _ => Res::err("That isn't a list of accounts"),
            }
        }
        "/api/data/accounts" => {
            let t = read_s(&cfg().data.join("accounts.json")).filter(|t| json::parse(t).map(|v| matches!(v, J::Arr(_))).unwrap_or(false));
            j(obj(vec![("ok", b(true)), ("accounts", J::Raw(t.unwrap_or_else(|| "[]".into())))]))
        }
        "/api/data/profile" if post => {
            let id = req.form().get("id").cloned().unwrap_or_default();
            if !safe_id(&id, "-_") || id.len() > 40 {
                return Some(Res::err("That account name can't be used"));
            }
            let _ = std::fs::create_dir_all(profile_dir_of(&id));
            match write_atomic(&cfg().data.join("profile.txt"), id.as_bytes()) {
                Ok(()) => {
                    bump_gen();
                    Res::ok()
                }
                Err(e) => Res::err(e.to_string()),
            }
        }
        "/api/data/profile" => j(obj(vec![("ok", b(true)), ("profile", s(profile()))])),
        "/api/data/profile-delete" => {
            let id = req.form().get("id").cloned().unwrap_or_default();
            if !safe_id(&id, "-_") || id == "main" {
                return Some(Res::err("That account can't be removed"));
            }
            if id == profile() {
                return Some(Res::err("Switch to another account first"));
            }
            let _ = std::fs::remove_dir_all(profile_dir_of(&id));
            Res::ok()
        }
        "/api/data/restore-save" => {
            let id = now_ms().to_string();
            let d = rp_dir();
            if std::fs::create_dir_all(&d).is_err() || write_atomic(&d.join(format!("{}.hrosbackup", id)), &req.body).is_err() {
                return Some(Res::err("Couldn't save the restore point (is the disk full?)"));
            }
            let label: String = req.q("label").chars().take(80).collect();
            let m = obj(vec![("id", s(id.clone())), ("label", s(if label.is_empty() { "Restore point".into() } else { label })), ("t", n(now_ms() as f64)), ("size", n(req.body.len() as f64))]);
            let _ = write_atomic(&d.join(format!("{}.json", id)), m.to_string().as_bytes());
            // keep the newest 12
            for old in rp_list().into_iter().skip(12) {
                let oid = old.s("id");
                let _ = std::fs::remove_file(d.join(format!("{}.hrosbackup", oid)));
                let _ = std::fs::remove_file(d.join(format!("{}.json", oid)));
            }
            j(obj(vec![("ok", b(true)), ("id", s(id))]))
        }
        "/api/data/restore-list" => j(obj(vec![("ok", b(true)), ("points", J::Arr(rp_list()))])),
        "/api/data/restore-get" => {
            let id = req.q("id");
            if !safe_id(&id, "") {
                return Some(Res::not_found());
            }
            match std::fs::read(rp_dir().join(format!("{}.hrosbackup", id))) {
                Ok(b) => Res::bytes(200, "application/json", b),
                Err(_) => Res::not_found(),
            }
        }
        "/api/data/restore-delete" => {
            let id = req.form().get("id").cloned().unwrap_or_default();
            if safe_id(&id, "") {
                let _ = std::fs::remove_file(rp_dir().join(format!("{}.hrosbackup", id)));
                let _ = std::fs::remove_file(rp_dir().join(format!("{}.json", id)));
            }
            Res::ok()
        }
        _ => return None,
    })
}
