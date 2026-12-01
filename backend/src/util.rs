//! Running programs, paths, settings and small helpers shared by every part.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub struct Cfg {
    pub data: PathBuf,
    pub page: Option<PathBuf>,
    pub port: u16,
    pub sync_port: u16,
    pub os_mode: bool,
    pub live: bool,
    pub exe: PathBuf,
    pub mac: bool,
    pub linux: bool,
}

static CFG: OnceLock<Cfg> = OnceLock::new();
pub fn cfg() -> &'static Cfg {
    CFG.get().expect("config not set")
}
pub fn set_cfg(c: Cfg) {
    let _ = CFG.set(c);
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}
pub fn now_s() -> u64 {
    now_ms() / 1000
}

pub struct Out {
    pub code: i32,
    pub out: String,
    pub err: String,
    #[allow(dead_code)]
    pub raw: Vec<u8>,
}
impl Out {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
    /// the most useful error text for a person
    pub fn msg(&self) -> String {
        let e = self.err.trim();
        let o = self.out.trim();
        let t = if !e.is_empty() { e } else { o };
        let t = t.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("").trim();
        if t.is_empty() {
            format!("it stopped with code {}", self.code)
        } else {
            t.chars().take(300).collect()
        }
    }
}

pub fn which(cmd: &str) -> bool {
    if cmd.contains('/') {
        return Path::new(cmd).exists();
    }
    std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .chain(["/usr/sbin", "/sbin", "/usr/local/bin", "/opt/homebrew/bin"].into_iter())
        .any(|d| Path::new(d).join(cmd).is_file())
}

/// Runs a program (never through a shell) and waits up to `secs`.
pub fn run_env(cmd: &str, args: &[&str], input: Option<&[u8]>, secs: u64, env: &[(&str, &str)]) -> Out {
    let mut c = Command::new(cmd);
    c.args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    for (k, v) in env {
        c.env(k, v);
    }
    if std::env::var("LANG").is_err() {
        c.env("LANG", "C.UTF-8");
    }
    c.env("LC_ALL", "C.UTF-8");
    let mut ch = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => {
            return Out { code: 127, out: String::new(), err: if e.kind() == std::io::ErrorKind::NotFound { format!("{} isn't installed on this computer", cmd) } else { e.to_string() }, raw: vec![] }
        }
    };
    if let Some(data) = input {
        if let Some(mut si) = ch.stdin.take() {
            let d = data.to_vec();
            std::thread::spawn(move || {
                let _ = si.write_all(&d);
            });
        }
    }
    let mut so = ch.stdout.take().unwrap();
    let mut se = ch.stderr.take().unwrap();
    let t1 = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = so.read_to_end(&mut v);
        v
    });
    let t2 = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = se.read_to_end(&mut v);
        v
    });
    let start = Instant::now();
    let code = loop {
        match ch.try_wait() {
            Ok(Some(st)) => break st.code().unwrap_or(-1),
            Ok(None) => {
                if start.elapsed() > Duration::from_secs(secs) {
                    let _ = ch.kill();
                    let _ = ch.wait();
                    break 124;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => break -1,
        }
    };
    let raw = t1.join().unwrap_or_default();
    let err = String::from_utf8_lossy(&t2.join().unwrap_or_default()).into_owned();
    let mut err = err;
    if code == 124 {
        err = format!("{} took too long (more than {} seconds)", cmd, secs);
    }
    Out { code, out: String::from_utf8_lossy(&raw).into_owned(), err, raw }
}
pub fn run(cmd: &str, args: &[&str], secs: u64) -> Out {
    run_env(cmd, args, None, secs, &[])
}
pub fn run_in(cmd: &str, args: &[&str], input: &[u8], secs: u64) -> Out {
    run_env(cmd, args, Some(input), secs, &[])
}
/// starts a program in the background and forgets it
pub fn spawn_bg(cmd: &str, args: &[&str], env: &[(&str, &str)]) -> Result<std::process::Child, String> {
    let mut c = Command::new(cmd);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    for (k, v) in env {
        c.env(k, v);
    }
    c.spawn().map_err(|e| format!("couldn't start {}: {}", cmd, e))
}

pub fn is_root() -> bool {
    static R: OnceLock<bool> = OnceLock::new();
    *R.get_or_init(|| run("id", &["-u"], 5).out.trim() == "0")
}

/// Runs one of the backend's own privileged actions (see root.rs) as root.
pub fn as_root(op: &str, args: &[&str]) -> Out {
    let exe = cfg().exe.to_string_lossy().into_owned();
    let mut a: Vec<&str> = vec!["--root", op];
    a.extend_from_slice(args);
    if is_root() {
        return run(&exe, &a, 600);
    }
    let mut full: Vec<&str> = vec!["-n", &exe];
    full.extend_from_slice(&a);
    let o = run("sudo", &full, 600);
    if o.code != 0 && (o.err.contains("password is required") || o.err.contains("a terminal is required") || o.err.contains("not allowed")) {
        return Out { code: 1, out: String::new(), err: "HrOS isn't allowed to change system settings (the sudo rule for hros-backend is missing)".into(), raw: vec![] };
    }
    o
}

pub fn home() -> PathBuf {
    std::env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("/root"))
}

pub fn read_s(p: &Path) -> Option<String> {
    std::fs::read_to_string(p).ok()
}
pub fn read_num(p: &str) -> Option<f64> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}
/// writes a file safely (to a temp file, then renames it)
pub fn write_atomic(p: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_extension(format!("tmp{}", std::process::id()));
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, p)
}

/// small settings saved by the backend itself (hros-data/backend.json)
static SETTINGS_LOCK: Mutex<()> = Mutex::new(());
pub fn setting(key: &str) -> Option<crate::json::J> {
    let _g = SETTINGS_LOCK.lock().ok()?;
    let t = read_s(&cfg().data.join("backend.json"))?;
    crate::json::parse(&t).ok()?.get(key).cloned()
}
pub fn set_setting(key: &str, v: crate::json::J) {
    let _g = SETTINGS_LOCK.lock();
    let p = cfg().data.join("backend.json");
    let mut j = read_s(&p).and_then(|t| crate::json::parse(&t).ok()).unwrap_or(crate::json::J::Obj(vec![]));
    if !matches!(j, crate::json::J::Obj(_)) {
        j = crate::json::J::Obj(vec![]);
    }
    j.set(key, v);
    let _ = write_atomic(&p, j.to_string().as_bytes());
}

pub fn mime(name: &str) -> &'static str {
    let e = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match e.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "txt" | "md" | "log" | "csv" | "py" | "rs" | "c" | "h" | "sh" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "pdf" => "application/pdf",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "aac" => "audio/aac",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mov" => "video/quicktime",
        "ogv" => "video/ogg",
        "wasm" => "application/wasm",
        "onnx" | "bin" => "application/octet-stream",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

pub fn b64(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(data.len() * 4 / 3 + 4);
    for ch in data.chunks(3) {
        let b = [ch[0], *ch.get(1).unwrap_or(&0), *ch.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        o.push(T[(n >> 18) as usize & 63] as char);
        o.push(T[(n >> 12) as usize & 63] as char);
        o.push(if ch.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        o.push(if ch.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    o
}

/// a random-ish code without any crates (time, process id and /dev/urandom when there)
pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        if f.read_exact(&mut v).is_ok() {
            return v;
        }
    }
    let mut x = now_ms() ^ ((std::process::id() as u64) << 32);
    for b in v.iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = x as u8;
    }
    v
}

/// only letters, digits and a few safe characters (for anything passed to a program)
pub fn safe_id(s: &str, extra: &str) -> bool {
    !s.is_empty() && s.len() <= 200 && !s.starts_with('-') && s.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

pub fn hostname() -> String {
    let h = run("hostname", &[], 5).out.trim().to_string();
    if h.is_empty() { "HrOS".into() } else { h }
}

/// the IPv4 addresses of this computer (for sync)
pub fn local_ips() -> Vec<String> {
    let mut ips = Vec::new();
    let o = if cfg().mac { run("ifconfig", &[], 5) } else { run("ip", &["-4", "-o", "addr", "show"], 5) };
    for l in o.out.lines() {
        let t: Vec<&str> = l.split_whitespace().collect();
        for (i, w) in t.iter().enumerate() {
            if *w == "inet" {
                if let Some(a) = t.get(i + 1) {
                    let a = a.split('/').next().unwrap_or("");
                    if !a.starts_with("127.") && !a.is_empty() {
                        ips.push(a.to_string());
                    }
                }
            }
        }
    }
    ips
}
