//! GoAssist's AI brain: Ollama running on this computer. The backend downloads it into the
//! hros-data folder (or uses an Ollama that's already running) and passes the chat through.

use crate::http::{self, j, Req, Res};
use crate::json::{self, b, n, obj, s, J};
use crate::util::*;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

const PORT: u16 = 11434;

struct St {
    engine: String, // "", "downloading", "failed"
    pct: f64,
    msg: String,
    child: Option<std::process::Child>,
}
static ST: Mutex<St> = Mutex::new(St { engine: String::new(), pct: 0.0, msg: String::new(), child: None });

fn dir() -> PathBuf {
    cfg().data.join("ollama")
}
fn our_bin() -> Option<PathBuf> {
    for c in ["bin/ollama", "ollama"] {
        let p = dir().join(c);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}
fn system_bin() -> Option<PathBuf> {
    for c in ["/usr/local/bin/ollama", "/usr/bin/ollama", "/opt/homebrew/bin/ollama", "/Applications/Ollama.app/Contents/Resources/ollama"] {
        if std::path::Path::new(c).is_file() {
            return Some(PathBuf::from(c));
        }
    }
    None
}

fn call(method: &str, path: &str, body: &[u8], secs: u64) -> Result<http::ClientRes, String> {
    http::request(method, "127.0.0.1", PORT, path, &[("Content-Type", "application/json".into())], body, Duration::from_secs(secs))
}

/// model names Ollama has, or None when it isn't running
fn tags() -> Option<Vec<String>> {
    let r = call("GET", "/api/tags", b"", 4).ok()?;
    if r.status != 200 {
        return None;
    }
    let v = json::parse(&String::from_utf8_lossy(&r.bytes())).ok()?;
    Some(v.get("models").map(|m| m.arr().iter().map(|x| x.s("name")).filter(|x| !x.is_empty()).collect()).unwrap_or_default())
}

fn start_engine() -> Result<(), String> {
    let bin = our_bin().or_else(system_bin).ok_or("The AI engine isn't downloaded yet")?;
    let mut st = ST.lock().map_err(|_| "busy")?;
    if let Some(c) = st.child.as_mut() {
        if c.try_wait().ok().flatten().is_none() {
            return Ok(());
        }
    }
    let models = dir().join("models");
    let _ = std::fs::create_dir_all(&models);
    let host = format!("127.0.0.1:{}", PORT);
    let ch = spawn_bg(&bin.to_string_lossy(), &["serve"], &[("OLLAMA_HOST", host.as_str()), ("OLLAMA_MODELS", &models.to_string_lossy())])?;
    st.child = Some(ch);
    Ok(())
}

fn status() -> J {
    let ours = ST.lock().map(|g| g.child.is_some()).unwrap_or(false);
    if let Some(models) = tags() {
        return obj(vec![("ok", b(true)), ("engine", s("ready")), ("running", b(true)), ("models", J::Arr(models.into_iter().map(J::Str).collect())), ("external", b(!ours)), ("pct", n(100.0)), ("msg", s(""))]);
    }
    let (engine, pct, msg) = ST.lock().map(|g| (g.engine.clone(), g.pct, g.msg.clone())).unwrap_or_default();
    if engine == "downloading" || engine == "failed" {
        return obj(vec![("ok", b(true)), ("engine", s(engine)), ("running", b(false)), ("models", J::Arr(vec![])), ("pct", n(pct)), ("msg", s(msg))]);
    }
    if our_bin().or_else(system_bin).is_some() {
        let e = start_engine();
        return obj(vec![("ok", b(true)), ("engine", s(if e.is_ok() { "ready" } else { "failed" })), ("running", b(false)), ("models", J::Arr(vec![])), ("pct", n(100.0)), ("msg", s(e.err().unwrap_or_default()))]);
    }
    obj(vec![("ok", b(true)), ("engine", s("missing")), ("running", b(false)), ("models", J::Arr(vec![])), ("pct", n(0.0)), ("msg", s(""))])
}

fn set(engine: &str, pct: f64, msg: &str) {
    if let Ok(mut g) = ST.lock() {
        g.engine = engine.into();
        g.pct = pct;
        g.msg = msg.into();
    }
}

fn install() {
    if ST.lock().map(|g| g.engine == "downloading").unwrap_or(false) {
        return;
    }
    set("downloading", 1.0, "Starting…");
    std::thread::spawn(|| {
        let d = dir();
        let _ = std::fs::create_dir_all(&d);
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" };
        let names: Vec<String> = if cfg().mac { vec!["ollama-darwin.tgz".into()] } else { vec![format!("ollama-linux-{}.tgz", arch), format!("ollama-linux-{}.tar.zst", arch)] };
        let mut last_err = String::from("Couldn't download the AI engine");
        for name in names {
            let url = format!("https://github.com/ollama/ollama/releases/latest/download/{}", name);
            let out = d.join(&name);
            let _ = std::fs::remove_file(&out);
            // total size, for the progress bar
            let head = run("curl", &["-sSLI", "--max-time", "30", &url], 40).out;
            let total: f64 = head.lines().filter(|l| l.to_lowercase().starts_with("content-length:")).last().and_then(|l| l[15..].trim().parse().ok()).unwrap_or(0.0);
            let mut px: Vec<String> = vec!["-sSL".into(), "--fail".into(), "-o".into(), out.to_string_lossy().into(), url.clone()];
            px.extend(crate::net::proxy_args());
            let pa: Vec<String> = px.clone();
            let child = std::process::Command::new("curl").args(&pa).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn();
            let mut child = match child {
                Ok(c) => c,
                Err(_) => {
                    last_err = "curl isn't installed".into();
                    break;
                }
            };
            loop {
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
                let got = std::fs::metadata(&out).map(|m| m.len() as f64).unwrap_or(0.0);
                if total > 0.0 {
                    let p = (got / total * 95.0).max(1.0);
                    set("downloading", p, &format!("Downloading… {:.0} of {:.0} MB", got / 1e6, total / 1e6));
                } else {
                    set("downloading", 5.0, &format!("Downloading… {:.0} MB", got / 1e6));
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            let ok = child.wait().map(|s| s.success()).unwrap_or(false);
            if !ok {
                last_err = format!("Download failed ({})", name);
                continue;
            }
            set("downloading", 97.0, "Unpacking…");
            let o = if name.ends_with(".zst") { run("tar", &["--zstd", "-xf", &out.to_string_lossy(), "-C", &d.to_string_lossy()], 600) } else { run("tar", &["-xzf", &out.to_string_lossy(), "-C", &d.to_string_lossy()], 600) };
            let _ = std::fs::remove_file(&out);
            if !o.ok() {
                last_err = format!("Couldn't unpack the AI engine: {}", o.msg());
                continue;
            }
            if let Some(bin) = our_bin() {
                let _ = run("chmod", &["+x", &bin.to_string_lossy()], 5);
                set("", 100.0, "");
                let _ = start_engine();
                return;
            }
            last_err = "The download didn't contain the AI engine".into();
        }
        set("failed", 0.0, &last_err);
    });
}

/// passes Ollama's streamed answer straight to the page
fn stream(path: &str, body: &[u8]) -> Res {
    if tags().is_none() {
        let _ = start_engine();
        for _ in 0..30 {
            if tags().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }
    match call("POST", path, body, 600) {
        Ok(r) => Res::stream("application/x-ndjson", r.reader),
        Err(e) => Res::err(format!("The AI engine isn't running ({})", e)),
    }
}

pub fn route(req: &Req) -> Option<Res> {
    let post = req.method == "POST";
    Some(match req.path.as_str() {
        "/api/ai/status" => j(status()),
        "/api/ai/install" if post => {
            install();
            Res::ok()
        }
        "/api/ai/chat" if post => stream("/api/chat", &req.body),
        "/api/ai/pull" if post => {
            let v = req.json();
            let m = v.s("model");
            if !safe_id(&m, ":._-/") {
                return Some(Res::err("Unknown model"));
            }
            let body = obj(vec![("model", s(m)), ("stream", b(true))]).to_string();
            stream("/api/pull", body.as_bytes())
        }
        "/api/ai/delete" if post => {
            let m = req.json().s("model");
            match call("DELETE", "/api/delete", obj(vec![("model", s(m))]).to_string().as_bytes(), 30) {
                Ok(_) => Res::ok(),
                Err(e) => Res::err(e),
            }
        }
        _ => return None,
    })
}

pub fn stop() {
    if let Ok(mut g) = ST.lock() {
        if let Some(mut c) = g.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
