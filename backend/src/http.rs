//! A small HTTP/1.1 server and client, standard library only.

use crate::json::{self, J};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::time::Duration;

pub const MAX_BODY: usize = 1536 * 1024 * 1024; // backups and big files

pub struct Req {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
    #[allow(dead_code)]
    pub peer: String,
}

impl Req {
    pub fn q(&self, k: &str) -> String {
        self.query.get(k).cloned().unwrap_or_default()
    }
    pub fn header(&self, k: &str) -> String {
        self.headers.get(&k.to_ascii_lowercase()).cloned().unwrap_or_default()
    }
    /// form fields (application/x-www-form-urlencoded), falling back to the query string
    pub fn form(&self) -> HashMap<String, String> {
        let mut m = self.query.clone();
        let ct = self.header("content-type");
        if ct.contains("json") {
            if let Ok(J::Obj(items)) = json::parse(&String::from_utf8_lossy(&self.body)) {
                for (k, v) in items {
                    let s = match v {
                        J::Str(s) => s,
                        J::Num(_) | J::Bool(_) => v.to_string(),
                        J::Null => String::new(),
                        other => other.to_string(),
                    };
                    m.insert(k, s);
                }
            }
        } else if !ct.starts_with("application/octet-stream") {
            for (k, v) in parse_qs(&String::from_utf8_lossy(&self.body)) {
                m.insert(k, v);
            }
        }
        m
    }
    pub fn body_str(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn json(&self) -> J {
        json::parse(&self.body_str()).unwrap_or(J::Null)
    }
}

pub enum Body {
    Bytes(Vec<u8>),
    /// streamed with chunked encoding (AI replies, big files)
    Stream(Box<dyn Read + Send>),
}

pub struct Res {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Body,
}

impl Res {
    pub fn json(v: J) -> Res {
        Res::bytes(200, "application/json; charset=utf-8", v.to_string().into_bytes())
    }
    pub fn ok() -> Res {
        Res::json(json::obj(vec![("ok", J::Bool(true))]))
    }
    pub fn err<T: Into<String>>(msg: T) -> Res {
        Res::json(json::obj(vec![("ok", J::Bool(false)), ("error", J::Str(msg.into()))]))
    }
    pub fn bytes(status: u16, ctype: &str, body: Vec<u8>) -> Res {
        Res { status, headers: vec![("Content-Type".into(), ctype.into())], body: Body::Bytes(body) }
    }
    pub fn stream(ctype: &str, r: Box<dyn Read + Send>) -> Res {
        Res { status: 200, headers: vec![("Content-Type".into(), ctype.into())], body: Body::Stream(r) }
    }
    pub fn not_found() -> Res {
        let mut r = Res::err("Not found");
        r.status = 404;
        r
    }
    pub fn header(mut self, k: &str, v: &str) -> Res {
        self.headers.push((k.into(), v.into()));
        self
    }
}

pub fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
                out.push(b'%');
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn url_encode(s: &str) -> String {
    let mut o = String::new();
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || b"-_.~".contains(&c) {
            o.push(c as char);
        } else {
            o.push_str(&format!("%{:02X}", c));
        }
    }
    o
}

pub fn parse_qs(s: &str) -> Vec<(String, String)> {
    s.split('&')
        .filter(|x| !x.is_empty())
        .map(|kv| {
            let mut it = kv.splitn(2, '=');
            (url_decode(it.next().unwrap_or("")), url_decode(it.next().unwrap_or("")))
        })
        .collect()
}

fn read_request(stream: &mut TcpStream, peer: String) -> Result<Option<Req>, String> {
    let mut rd = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut line = String::new();
    let n = rd.read_line(&mut line).map_err(|e| e.to_string())?;
    if n == 0 {
        return Ok(None);
    }
    let mut parts = line.trim_end().splitn(3, ' ');
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let mut headers = HashMap::new();
    let mut total = 0usize;
    loop {
        let mut h = String::new();
        let n = rd.read_line(&mut h).map_err(|e| e.to_string())?;
        total += n;
        if n == 0 || total > 64 * 1024 {
            break;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some(i) = h.find(':') {
            headers.insert(h[..i].trim().to_ascii_lowercase(), h[i + 1..].trim().to_string());
        }
    }
    let mut body = Vec::new();
    if headers.get("transfer-encoding").map(|v| v.to_ascii_lowercase().contains("chunked")).unwrap_or(false) {
        loop {
            let mut sz = String::new();
            rd.read_line(&mut sz).map_err(|e| e.to_string())?;
            let len = usize::from_str_radix(sz.trim().split(';').next().unwrap_or("0"), 16).unwrap_or(0);
            if len == 0 {
                let mut end = String::new();
                let _ = rd.read_line(&mut end);
                break;
            }
            if body.len() + len > MAX_BODY {
                return Err("too big".into());
            }
            let st = body.len();
            body.resize(st + len, 0);
            rd.read_exact(&mut body[st..]).map_err(|e| e.to_string())?;
            let mut crlf = [0u8; 2];
            let _ = rd.read_exact(&mut crlf);
        }
    } else if let Some(cl) = headers.get("content-length") {
        let len: usize = cl.parse().unwrap_or(0);
        if len > MAX_BODY {
            return Err("too big".into());
        }
        body.resize(len, 0);
        rd.read_exact(&mut body).map_err(|e| e.to_string())?;
    }
    let (path, qs) = match target.find('?') {
        Some(i) => (target[..i].to_string(), target[i + 1..].to_string()),
        None => (target.clone(), String::new()),
    };
    let query = parse_qs(&qs).into_iter().collect();
    Ok(Some(Req { method, path: url_decode(&path), query, headers, body, peer }))
}

fn status_text(c: u16) -> &'static str {
    match c {
        200 => "OK",
        204 => "No Content",
        206 => "Partial Content",
        304 => "Not Modified",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        _ => "OK",
    }
}

pub fn write_response(stream: &mut TcpStream, res: Res, head_only: bool) -> std::io::Result<()> {
    let mut h = format!("HTTP/1.1 {} {}\r\n", res.status, status_text(res.status));
    let mut has_cache = false;
    for (k, v) in &res.headers {
        if k.eq_ignore_ascii_case("cache-control") {
            has_cache = true;
        }
        h.push_str(&format!("{}: {}\r\n", k, v));
    }
    if !has_cache {
        h.push_str("Cache-Control: no-store\r\n");
    }
    h.push_str("X-Content-Type-Options: nosniff\r\nConnection: close\r\n");
    match res.body {
        Body::Bytes(b) => {
            h.push_str(&format!("Content-Length: {}\r\n\r\n", b.len()));
            stream.write_all(h.as_bytes())?;
            if !head_only {
                stream.write_all(&b)?;
            }
        }
        Body::Stream(mut r) => {
            h.push_str("Transfer-Encoding: chunked\r\n\r\n");
            stream.write_all(h.as_bytes())?;
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                let n = match r.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(_) => break,
                };
                stream.write_all(format!("{:x}\r\n", n).as_bytes())?;
                stream.write_all(&buf[..n])?;
                stream.write_all(b"\r\n")?;
                stream.flush()?;
            }
            stream.write_all(b"0\r\n\r\n")?;
        }
    }
    stream.flush()
}

/// Runs a server; each connection gets its own thread.
pub fn serve<F>(listener: TcpListener, handler: F)
where
    F: Fn(Req) -> Res + Send + Sync + 'static,
{
    let handler = std::sync::Arc::new(handler);
    for conn in listener.incoming() {
        let stream = match conn {
            Ok(s) => s,
            Err(_) => continue,
        };
        let h = handler.clone();
        std::thread::spawn(move || serve_one(stream, move |r| h(r)));
    }
}

/// reads one request from a connection, answers it, closes it
pub fn serve_one<F: Fn(Req) -> Res>(mut stream: TcpStream, handler: F) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
    let peer = stream.peer_addr().map(|a| a.ip().to_string()).unwrap_or_default();
    match read_request(&mut stream, peer) {
        Ok(Some(req)) => {
            let head = req.method == "HEAD";
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(req))).unwrap_or_else(|_| {
                let mut r = Res::err("The backend hit a bug handling that");
                r.status = 500;
                r
            });
            let _ = write_response(&mut stream, res, head);
        }
        Ok(None) => {}
        Err(e) => {
            let mut r = Res::err(e);
            r.status = 413;
            let _ = write_response(&mut stream, r, false);
        }
    }
}

// ---- a tiny HTTP client (for Ollama and HrOS sync on the local network) ----
pub struct ClientRes {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub reader: Box<dyn Read + Send>,
}

impl ClientRes {
    pub fn bytes(mut self) -> Vec<u8> {
        let mut v = Vec::new();
        let _ = self.reader.read_to_end(&mut v);
        v
    }
}

/// Plain HTTP request (no TLS). Follows nothing; returns the body as a reader (chunked is decoded).
pub fn request(method: &str, host: &str, port: u16, path: &str, headers: &[(&str, String)], body: &[u8], timeout: Duration) -> Result<ClientRes, String> {
    let addr = (host, port).to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("no address")?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(4)).map_err(|e| e.to_string())?;
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(Duration::from_secs(60)));
    let mut h = format!("{} {} HTTP/1.1\r\nHost: {}:{}\r\nConnection: close\r\nContent-Length: {}\r\n", method, path, host, port, body.len());
    for (k, v) in headers {
        h.push_str(&format!("{}: {}\r\n", k, v));
    }
    h.push_str("\r\n");
    s.write_all(h.as_bytes()).map_err(|e| e.to_string())?;
    s.write_all(body).map_err(|e| e.to_string())?;
    let mut rd = BufReader::new(s);
    let mut line = String::new();
    rd.read_line(&mut line).map_err(|e| e.to_string())?;
    let status: u16 = line.split_whitespace().nth(1).and_then(|x| x.parse().ok()).ok_or("bad reply")?;
    let mut headers = HashMap::new();
    loop {
        let mut l = String::new();
        if rd.read_line(&mut l).map_err(|e| e.to_string())? == 0 {
            break;
        }
        let l = l.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some(i) = l.find(':') {
            headers.insert(l[..i].trim().to_ascii_lowercase(), l[i + 1..].trim().to_string());
        }
    }
    let chunked = headers.get("transfer-encoding").map(|v| v.contains("chunked")).unwrap_or(false);
    let reader: Box<dyn Read + Send> = if chunked {
        Box::new(Chunked { r: rd, left: 0, done: false })
    } else if let Some(cl) = headers.get("content-length").and_then(|v| v.parse::<u64>().ok()) {
        Box::new(rd.take(cl))
    } else {
        Box::new(rd)
    };
    Ok(ClientRes { status, headers, reader })
}

struct Chunked<R: BufRead> {
    r: R,
    left: usize,
    done: bool,
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        if self.left == 0 {
            let mut l = String::new();
            self.r.read_line(&mut l)?;
            if l.trim().is_empty() {
                l.clear();
                self.r.read_line(&mut l)?;
            }
            self.left = usize::from_str_radix(l.trim().split(';').next().unwrap_or("0"), 16).unwrap_or(0);
            if self.left == 0 {
                self.done = true;
                return Ok(0);
            }
        }
        let n = buf.len().min(self.left);
        let got = self.r.read(&mut buf[..n])?;
        self.left -= got;
        if got == 0 {
            self.done = true;
        }
        Ok(got)
    }
}

/// a JSON reply helper used everywhere
pub fn j(v: J) -> Res {
    Res::json(v)
}
