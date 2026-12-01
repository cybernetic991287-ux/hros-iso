//! Internet for HrOS: fetching pages (weather, search, maps), ping, and Wi-Fi location.
//! HTTPS goes through the system's curl (the standard library has no TLS).

use crate::http::{j, Req, Res};
use crate::json::{self, b, n, obj, s, J};
use crate::util::*;
use std::sync::Mutex;

const BROWSER_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36";

/// curl options for the proxy set in Settings › Network
pub fn proxy_args() -> Vec<String> {
    let p = setting("proxy").unwrap_or(J::Null);
    match p.s("mode").as_str() {
        "manual" => {
            let host = p.s("host");
            let port = p.s("port");
            if safe_id(&host, ".-_") && port.parse::<u16>().is_ok() {
                let mut v = vec!["-x".to_string(), format!("http://{}:{}", host, port)];
                let by = p.s("bypass").replace(' ', "");
                if !by.is_empty() {
                    v.push("--noproxy".into());
                    v.push(by.replace("*.", "."));
                }
                return v;
            }
            vec![]
        }
        _ => vec![],
    }
}

pub struct Fetched {
    pub status: u16,
    pub url: String,
    pub headers: String,
    pub body: Vec<u8>,
}

/// GET/HEAD/POST a URL with curl
pub fn fetch(url: &str, method: &str, follow: bool, ua: &str, body: Option<(&str, &[u8])>, max_secs: u64) -> Result<Fetched, String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) || url.len() > 4000 || url.contains(char::is_whitespace) {
        return Err("Only http:// and https:// addresses work here".into());
    }
    let dir = std::env::temp_dir();
    let id = format!("{}-{}", std::process::id(), now_ms() ^ (random_bytes(2)[0] as u64));
    let hf = dir.join(format!("hros-h-{}", id));
    let bf = dir.join(format!("hros-b-{}", id));
    let mut a: Vec<String> = vec![
        "-sS".into(), "--compressed".into(), "--proto".into(), "=http,https".into(), "--max-time".into(), max_secs.to_string(), "--max-filesize".into(), "60000000".into(),
        "-A".into(), if ua.is_empty() || ua == "browser" { BROWSER_UA.into() } else { ua.into() },
        "-D".into(), hf.to_string_lossy().into(), "-o".into(), bf.to_string_lossy().into(), "-w".into(), "%{http_code} %{url_effective}".into(),
    ];
    if follow {
        a.push("-L".into());
        a.push("--max-redirs".into());
        a.push("8".into());
    }
    a.extend(proxy_args());
    let input;
    match method {
        "HEAD" => a.push("-I".into()),
        "POST" => {
            a.push("-X".into());
            a.push("POST".into());
            if let Some((ct, _)) = body {
                a.push("-H".into());
                a.push(format!("Content-Type: {}", ct));
            }
            a.push("--data-binary".into());
            a.push("@-".into());
        }
        _ => {}
    }
    a.push("--".into());
    a.push(url.into());
    let args: Vec<&str> = a.iter().map(|x| x.as_str()).collect();
    let o = match body {
        Some((_, data)) if method == "POST" => {
            input = data.to_vec();
            run_in("curl", &args, &input, max_secs + 5)
        }
        _ => run("curl", &args, max_secs + 5),
    };
    let hdr = std::fs::read_to_string(&hf).unwrap_or_default();
    let data = std::fs::read(&bf).unwrap_or_default();
    let _ = std::fs::remove_file(&hf);
    let _ = std::fs::remove_file(&bf);
    let mut w = o.out.trim().splitn(2, ' ');
    let status: u16 = w.next().and_then(|x| x.parse().ok()).unwrap_or(0);
    let eff = w.next().unwrap_or(url).to_string();
    if status == 0 {
        let m = o.msg();
        return Err(if m.contains("Could not resolve") { "No internet (couldn't find that website)".into() } else if m.contains("timed out") { "The website took too long to answer".into() } else { m });
    }
    // only the last response's headers (after redirects)
    let last = hdr.replace("\r\n", "\n");
    let last = last.split("\n\n").filter(|x| x.starts_with("HTTP/")).last().unwrap_or("").to_string();
    Ok(Fetched { status, url: eff, headers: last, body: data })
}

fn curl_route(req: &Req) -> Res {
    let f = req.form();
    let url = f.get("url").cloned().unwrap_or_default();
    let method = f.get("method").cloned().unwrap_or_else(|| "GET".into()).to_uppercase();
    let method = if method == "HEAD" { "HEAD" } else if method == "POST" { "POST" } else { "GET" };
    let follow = f.get("follow").map(|v| v != "0").unwrap_or(true);
    let ua = f.get("ua").cloned().unwrap_or_default();
    let body = f.get("body").cloned().unwrap_or_default();
    let ct = f.get("ctype").cloned().filter(|c| ["application/json", "application/x-www-form-urlencoded", "text/plain"].contains(&c.as_str())).unwrap_or_else(|| "application/json".into());
    let send = if method == "POST" { Some((ct.as_str(), body.as_bytes())) } else { None };
    match fetch(&url, method, follow, &ua, send, 30) {
        Ok(r) => j(obj(vec![("ok", b(true)), ("status", n(r.status as f64)), ("url", s(r.url)), ("headers", s(r.headers)), ("body", s(b64(&r.body)))])),
        Err(e) => Res::err(e),
    }
}

fn ping(host: &str) -> Res {
    let host = host.trim();
    if !safe_id(host, ".-:") {
        return Res::err("That doesn't look like a website or address");
    }
    let o = run("ping", &["-c", "4", host], 20);
    let out = if o.out.trim().is_empty() { o.err.clone() } else { o.out.clone() };
    if o.code == 127 {
        return Res::err(o.err);
    }
    j(obj(vec![("ok", b(true)), ("output", s(out.trim_end().to_string())), ("code", n(o.code as f64))]))
}

// ---------- Wi-Fi location (BeaconDB: free, no account) ----------
static LOC_CACHE: Mutex<Option<(u64, String)>> = Mutex::new(None);

fn location() -> Res {
    if let Ok(g) = LOC_CACHE.lock() {
        if let Some((t, v)) = g.as_ref() {
            if now_s() < t + 120 {
                return Res::bytes(200, "application/json", v.clone().into_bytes());
            }
        }
    }
    if cfg().mac || !which("nmcli") {
        return Res::err("Wi-Fi location isn't available here");
    }
    let o = run("nmcli", &["-t", "-f", "BSSID,SIGNAL", "device", "wifi", "list", "--rescan", "auto"], 20);
    let mut aps = Vec::new();
    for l in o.out.lines() {
        // BSSID has escaped colons: AA\:BB\:...:SIGNAL
        let l = l.replace("\\:", "-");
        let mut it = l.rsplitn(2, ':');
        let sig: f64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
        let mac = it.next().unwrap_or("").replace('-', ":").to_lowercase();
        if mac.len() == 17 {
            aps.push(obj(vec![("macAddress", s(mac)), ("signalStrength", n((sig / 2.0 - 100.0).round()))]));
        }
    }
    if aps.len() < 2 {
        return Res::err("Not enough Wi-Fi networks nearby to find the location");
    }
    let body = obj(vec![("considerIp", b(false)), ("wifiAccessPoints", J::Arr(aps))]).to_string();
    match fetch("https://api.beacondb.net/v1/geolocate", "POST", false, "HrOS/17 (hros-backend)", Some(("application/json", body.as_bytes())), 15) {
        Ok(r) if r.status == 200 => {
            let v = json::parse(&String::from_utf8_lossy(&r.body)).unwrap_or(J::Null);
            let lat = v.get("location").and_then(|l| l.get("lat")).and_then(|x| x.num());
            let lon = v.get("location").and_then(|l| l.get("lng")).and_then(|x| x.num());
            match (lat, lon) {
                (Some(lat), Some(lon)) => {
                    let out = obj(vec![("ok", b(true)), ("lat", n(lat)), ("lon", n(lon)), ("accuracy", n(v.get("accuracy").and_then(|x| x.num()).unwrap_or(100.0))), ("source", s("wifi"))]).to_string();
                    if let Ok(mut g) = LOC_CACHE.lock() {
                        *g = Some((now_s(), out.clone()));
                    }
                    Res::bytes(200, "application/json", out.into_bytes())
                }
                _ => Res::err("The location service didn't know these Wi-Fi networks"),
            }
        }
        Ok(r) => Res::err(format!("The location service said {}", r.status)),
        Err(e) => Res::err(e),
    }
}

pub fn route(req: &Req) -> Option<Res> {
    Some(match req.path.as_str() {
        "/api/net/curl" => curl_route(req),
        "/api/net/ping" => ping(&req.form().get("host").cloned().unwrap_or_default()),
        "/api/location" => location(),
        _ => return None,
    })
}
