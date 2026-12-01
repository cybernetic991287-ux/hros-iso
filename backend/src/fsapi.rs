//! This Computer: real files in the home folder and on plugged-in drives.

use crate::http::{j, Body, Req, Res};
use crate::json::{arr_s, b, n, obj, s, J};
use crate::util::*;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

fn roots() -> Vec<PathBuf> {
    let mut v = vec![home()];
    for r in ["/media", "/run/media", "/mnt", "/Volumes"] {
        if Path::new(r).is_dir() {
            v.push(PathBuf::from(r));
        }
    }
    v
}

/// turns "~/x" or "/home/me/x" into a clean absolute path, and refuses anything outside the allowed places
pub fn resolve(p: &str) -> Result<PathBuf, String> {
    let p = p.trim();
    if p.is_empty() {
        return Err("No path".into());
    }
    let raw = if p == "~" { home() } else if let Some(r) = p.strip_prefix("~/") { home().join(r) } else { PathBuf::from(p) };
    if !raw.is_absolute() {
        return Err("Use a full path".into());
    }
    let mut clean = PathBuf::new();
    for c in raw.components() {
        match c {
            Component::RootDir => clean.push("/"),
            Component::Normal(x) => clean.push(x),
            Component::ParentDir => {
                clean.pop();
            }
            _ => {}
        }
    }
    // follow links in the part that exists, so a link can't lead outside
    let mut existing = clean.clone();
    let mut tail = Vec::new();
    while !existing.exists() {
        match (existing.file_name().map(|x| x.to_os_string()), existing.parent()) {
            (Some(n), Some(par)) => {
                tail.push(n);
                existing = par.to_path_buf();
            }
            _ => break,
        }
    }
    let mut real = std::fs::canonicalize(&existing).unwrap_or(existing);
    for t in tail.into_iter().rev() {
        real.push(t);
    }
    let ok = roots().iter().any(|r| {
        let rr = std::fs::canonicalize(r).unwrap_or(r.clone());
        real.starts_with(&rr) || real.starts_with(r)
    });
    if !ok {
        return Err("HrOS can only open your home folder and plugged-in drives".into());
    }
    Ok(real)
}

fn list(req: &Req) -> Res {
    let p = match resolve(&req.q("path")) {
        Ok(p) => p,
        Err(e) => return Res::err(e),
    };
    let hidden = req.q("hidden") == "1";
    let rd = match std::fs::read_dir(&p) {
        Ok(r) => r,
        Err(e) => return Res::err(if e.kind() == std::io::ErrorKind::NotFound { "Not found".to_string() } else if e.kind() == std::io::ErrorKind::PermissionDenied { "You don't have permission to open that folder".to_string() } else { e.to_string() }),
    };
    let mut items = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if !hidden && name.starts_with('.') {
            continue;
        }
        let md = match std::fs::metadata(e.path()) {
            Ok(m) => m,
            Err(_) => match e.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            },
        };
        let mt = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
        items.push(obj(vec![("name", s(name)), ("dir", b(md.is_dir())), ("size", n(if md.is_dir() { 0.0 } else { md.len() as f64 })), ("mtime", n(mt as f64))]));
    }
    let rts: Vec<String> = roots().iter().map(|r| r.to_string_lossy().into_owned()).collect();
    j(obj(vec![("ok", b(true)), ("path", s(p.to_string_lossy())), ("home", s(home().to_string_lossy())), ("roots", arr_s(&rts)), ("items", J::Arr(items))]))
}

fn read(req: &Req) -> Res {
    let p = match resolve(&req.q("path")) {
        Ok(p) => p,
        Err(e) => return Res::err(e),
    };
    let mut f = match std::fs::File::open(&p) {
        Ok(f) => f,
        Err(_) => return Res::not_found(),
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if f.metadata().map(|m| m.is_dir()).unwrap_or(false) {
        return Res::err("That's a folder");
    }
    let ct = mime(&p.to_string_lossy());
    let name = p.file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
    // Range requests let videos and music jump around
    let range = req.header("range");
    if let Some(r) = range.strip_prefix("bytes=") {
        let (a, bb) = r.split_once('-').unwrap_or((r, ""));
        let start: u64 = a.parse().unwrap_or(0);
        let end: u64 = bb.parse().unwrap_or(len.saturating_sub(1)).min(len.saturating_sub(1));
        if start < len && start <= end {
            let n = (end - start + 1).min(8 * 1024 * 1024);
            let mut buf = vec![0u8; n as usize];
            if f.seek(SeekFrom::Start(start)).is_ok() && f.read_exact(&mut buf).is_ok() {
                return Res::bytes(206, ct, buf).header("Content-Range", &format!("bytes {}-{}/{}", start, start + n - 1, len)).header("Accept-Ranges", "bytes");
            }
        }
    }
    let disp = format!("inline; filename*=UTF-8''{}", crate::http::url_encode(&name));
    if len > 16 * 1024 * 1024 {
        let mut r = Res::stream(ct, Box::new(f)).header("Accept-Ranges", "bytes").header("Content-Disposition", &disp);
        r.status = 200;
        return r;
    }
    let mut v = Vec::with_capacity(len as usize);
    let _ = f.read_to_end(&mut v);
    Res { status: 200, headers: vec![("Content-Type".into(), ct.into()), ("Accept-Ranges".into(), "bytes".into()), ("Content-Disposition".into(), disp)], body: Body::Bytes(v) }
}

fn write(req: &Req) -> Res {
    let p = match resolve(&req.q("path")) {
        Ok(p) => p,
        Err(e) => return Res::err(e),
    };
    if p.exists() && req.q("overwrite") != "1" {
        return Res::err(format!("{} already exists", p.file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default()));
    }
    if !p.parent().map(|d| d.is_dir()).unwrap_or(false) {
        return Res::err("That folder doesn't exist");
    }
    match std::fs::write(&p, &req.body) {
        Ok(()) => j(obj(vec![("ok", b(true)), ("path", s(p.to_string_lossy()))])),
        Err(e) => Res::err(if e.kind() == std::io::ErrorKind::PermissionDenied { "You don't have permission to save there".into() } else { e.to_string() }),
    }
}

fn op(req: &Req) -> Res {
    let f = req.form();
    let p = match resolve(f.get("path").map(|x| x.as_str()).unwrap_or("")) {
        Ok(p) => p,
        Err(e) => return Res::err(e),
    };
    if roots().iter().any(|r| *r == p || std::fs::canonicalize(r).map(|c| c == p).unwrap_or(false)) {
        return Res::err("That folder can't be changed");
    }
    let r = match f.get("op").map(|x| x.as_str()).unwrap_or("") {
        "mkdir" => {
            if p.exists() {
                Err("Something with that name is already there".to_string())
            } else {
                std::fs::create_dir(&p).map_err(|e| e.to_string())
            }
        }
        "rename" => match resolve(f.get("to").map(|x| x.as_str()).unwrap_or("")) {
            Ok(t) => {
                if t.exists() {
                    Err("Something with that name is already there".to_string())
                } else {
                    std::fs::rename(&p, &t).or_else(|e| {
                        // across drives: copy then remove
                        if e.raw_os_error() == Some(18) {
                            // -R -P with times only: works onto USB sticks (FAT/exFAT can't keep owners or permissions)
                let o = run("cp", &["-R", "-P", "--preserve=timestamps", &p.to_string_lossy(), &t.to_string_lossy()], 3600);
                            if o.ok() {
                                remove_all(&p)
                            } else {
                                Err(o.msg())
                            }
                        } else {
                            Err(e.to_string())
                        }
                    })
                }
            }
            Err(e) => Err(e),
        },
        "delete" => remove_all(&p),
        "copy" => match resolve(f.get("to").map(|x| x.as_str()).unwrap_or("")) {
            Ok(t) => {
                // -R -P with times only: works onto USB sticks (FAT/exFAT can't keep owners or permissions)
                let o = run("cp", &["-R", "-P", "--preserve=timestamps", &p.to_string_lossy(), &t.to_string_lossy()], 3600);
                if o.ok() { Ok(()) } else { Err(o.msg()) }
            }
            Err(e) => Err(e),
        },
        _ => Err("Unknown action".to_string()),
    };
    match r {
        Ok(()) => Res::ok(),
        Err(e) => Res::err(if e.contains("ermission denied") { "You don't have permission to change that".into() } else if e.contains("No such file") { "Not found".into() } else { e }),
    }
}

fn remove_all(p: &Path) -> Result<(), String> {
    let md = std::fs::symlink_metadata(p).map_err(|e| e.to_string())?;
    if md.is_dir() {
        std::fs::remove_dir_all(p).map_err(|e| e.to_string())
    } else {
        std::fs::remove_file(p).map_err(|e| e.to_string())
    }
}

pub fn route(req: &Req) -> Option<Res> {
    Some(match req.path.as_str() {
        "/api/fs/list" => list(req),
        "/api/fs/read" => read(req),
        "/api/fs/write" if req.method == "POST" => write(req),
        "/api/fs/op" if req.method == "POST" => op(req),
        _ => return None,
    })
}
