//! Mail: reads with IMAP (through `openssl s_client` for the encryption) and sends with SMTP (through curl).
//! HrOS's Mail app reads the raw IMAP answers itself, so the backend mostly passes them on.

use crate::http::{j, Req, Res};
use crate::json::{self, b, n, obj, s};
use crate::util::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::Duration;

struct Acc {
    email: String,
    password: String,
    name: String,
    imap: String,
    imap_port: String,
    smtp: String,
    smtp_port: String,
    sec: String,
}

fn acc_path() -> std::path::PathBuf {
    crate::data::profile_dir().join("mail.json")
}
fn load() -> Option<Acc> {
    let v = json::parse(&read_s(&acc_path())?).ok()?;
    let a = Acc { email: v.s("email"), password: v.s("password"), name: v.s("name"), imap: v.s("imap"), imap_port: v.s("imapPort"), smtp: v.s("smtp"), smtp_port: v.s("smtpPort"), sec: v.s("sec") };
    if a.email.is_empty() { None } else { Some(a) }
}

fn host_ok(h: &str) -> bool {
    safe_id(h, ".-") && h.contains('.')
}

// ---------- an IMAP conversation ----------
struct Imap {
    child: Child,
    inp: ChildStdin,
    out: BufReader<std::process::ChildStdout>,
    n: u32,
}

impl Imap {
    fn open(a: &Acc) -> Result<Imap, String> {
        if !host_ok(&a.imap) {
            return Err("The incoming (IMAP) server name doesn't look right".into());
        }
        let port = if a.imap_port.parse::<u16>().is_ok() { a.imap_port.clone() } else { "993".into() };
        let target = format!("{}:{}", a.imap, port);
        let mut args = vec!["s_client", "-quiet", "-connect", target.as_str(), "-servername", a.imap.as_str()];
        if a.sec == "starttls" || port == "143" {
            args.push("-starttls");
            args.push("imap");
        }
        let mut child = Command::new("openssl").args(&args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|_| "openssl isn't installed on this computer".to_string())?;
        let inp = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        // a watchdog: no answer within 90 seconds ends the conversation
        let pid = child.id();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(90));
            let _ = Command::new("kill").arg(pid.to_string()).stderr(Stdio::null()).status();
        });
        let mut im = Imap { child, inp, out, n: 0 };
        // greeting (after STARTTLS, s_client has already eaten it)
        if !(a.sec == "starttls" || port == "143") {
            let mut g = String::new();
            im.out.read_line(&mut g).map_err(|e| e.to_string())?;
            if g.is_empty() {
                return Err(format!("Couldn't connect to {}", a.imap));
            }
        }
        let r = im.cmd(&format!("LOGIN {} {}", q(&a.email), q(&a.password)))?;
        if !r.0 {
            return Err(if r.1.to_lowercase().contains("application-specific") || r.1.to_lowercase().contains("app password") { "Use an app password (see the tip on the sign-in screen)".into() } else { format!("Sign-in didn't work: {}", tail(&r.1)) });
        }
        Ok(im)
    }
    /// sends a command; returns (ok, everything the server said)
    fn cmd(&mut self, c: &str) -> Result<(bool, String), String> {
        self.n += 1;
        let tag = format!("h{}", self.n);
        self.inp.write_all(format!("{} {}\r\n", tag, c).as_bytes()).map_err(|_| "The mail server closed the connection".to_string())?;
        self.inp.flush().ok();
        self.read_until(&tag)
    }
    fn read_until(&mut self, tag: &str) -> Result<(bool, String), String> {
        let mut all: Vec<u8> = Vec::new();
        loop {
            let mut line: Vec<u8> = Vec::new();
            let k = self.out.read_until(b'\n', &mut line).map_err(|e| e.to_string())?;
            if k == 0 {
                return Err("The mail server stopped answering".into());
            }
            all.extend_from_slice(&line);
            // a {N} at the end means N bytes of data follow
            let t = String::from_utf8_lossy(&line);
            let tt = t.trim_end();
            if tt.ends_with('}') {
                if let Some(i) = tt.rfind('{') {
                    if let Ok(len) = tt[i + 1..tt.len() - 1].trim_end_matches('+').parse::<usize>() {
                        let mut buf = vec![0u8; len];
                        self.out.read_exact(&mut buf).map_err(|e| e.to_string())?;
                        all.extend_from_slice(&buf);
                        continue;
                    }
                }
            }
            if tt.starts_with(&format!("{} ", tag)) {
                let ok = tt[tag.len() + 1..].starts_with("OK");
                return Ok((ok, String::from_utf8_lossy(&all).into_owned()));
            }
        }
    }
    fn bytes_until(&mut self, tag: &str) -> Result<(bool, Vec<u8>, String), String> {
        // like read_until, but keeps the bytes exactly (for whole messages)
        let mut all: Vec<u8> = Vec::new();
        let mut lit: Vec<u8> = Vec::new();
        loop {
            let mut line: Vec<u8> = Vec::new();
            let k = self.out.read_until(b'\n', &mut line).map_err(|e| e.to_string())?;
            if k == 0 {
                return Err("The mail server stopped answering".into());
            }
            all.extend_from_slice(&line);
            let t = String::from_utf8_lossy(&line).into_owned();
            let tt = t.trim_end();
            if tt.ends_with('}') {
                if let Some(i) = tt.rfind('{') {
                    if let Ok(len) = tt[i + 1..tt.len() - 1].parse::<usize>() {
                        let mut buf = vec![0u8; len];
                        self.out.read_exact(&mut buf).map_err(|e| e.to_string())?;
                        if lit.is_empty() {
                            lit = buf.clone();
                        }
                        all.extend_from_slice(&buf);
                        continue;
                    }
                }
            }
            if tt.starts_with(&format!("{} ", tag)) {
                return Ok((tt[tag.len() + 1..].starts_with("OK"), lit, String::from_utf8_lossy(&all).into_owned()));
            }
        }
    }
    fn tagged(&mut self, c: &str) -> Result<String, String> {
        let r = self.cmd(c)?;
        if r.0 { Ok(r.1) } else { Err(tail(&r.1)) }
    }
    fn close(mut self) {
        let _ = self.cmd("LOGOUT");
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn q(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}
fn tail(t: &str) -> String {
    t.lines().filter(|l| !l.trim().is_empty()).last().unwrap_or("").splitn(3, ' ').nth(2).unwrap_or("").trim().chars().take(200).collect()
}
fn mailbox(name: &str) -> Result<String, String> {
    if name.is_empty() || name.len() > 200 || name.contains('\r') || name.contains('\n') {
        return Err("Unknown folder".into());
    }
    Ok(q(name))
}
fn exists_of(t: &str) -> u64 {
    t.lines().find(|l| l.ends_with(" EXISTS") || l.trim_end().ends_with(" EXISTS")).and_then(|l| l.split_whitespace().nth(1)).and_then(|x| x.parse().ok()).unwrap_or(0)
}
/// keeps only the untagged FETCH answers (what the Mail app reads)
fn fetch_part(t: &str) -> String {
    let i = t.find("* ").unwrap_or(0);
    let body = &t[i..];
    let cut = body.rfind("\r\nh").or_else(|| body.rfind("\nh")).unwrap_or(body.len());
    body[..cut].to_string()
}
const HEAD: &str = "(UID FLAGS RFC822.SIZE BODY.PEEK[HEADER.FIELDS (FROM TO CC SUBJECT DATE CONTENT-TYPE MESSAGE-ID)])";

fn with_imap<F: FnOnce(&mut Imap) -> Result<Res, String>>(f: F) -> Res {
    let Some(a) = load() else { return Res::err("No email account yet") };
    match Imap::open(&a) {
        Ok(mut im) => {
            let r = f(&mut im);
            im.close();
            r.unwrap_or_else(Res::err)
        }
        Err(e) => Res::err(e),
    }
}

fn smtp_send(a: &Acc, rcpt: &[String], raw: &[u8]) -> Result<(), String> {
    if !host_ok(&a.smtp) {
        return Err("The outgoing (SMTP) server name doesn't look right".into());
    }
    let port = if a.smtp_port.parse::<u16>().is_ok() { a.smtp_port.clone() } else { "465".into() };
    let url = if port == "465" || a.sec == "ssl" && port != "587" && port != "25" { format!("smtps://{}:{}", a.smtp, port) } else { format!("smtp://{}:{}", a.smtp, port) };
    // the password goes in a private file, not on the command line
    let dir = std::env::temp_dir();
    let cf = dir.join(format!("hros-smtp-{}-{}", std::process::id(), now_ms()));
    let mf = dir.join(format!("hros-msg-{}-{}", std::process::id(), now_ms()));
    let conf = format!("user = \"{}:{}\"\n", a.email.replace('"', "\\\""), a.password.replace('\\', "\\\\").replace('"', "\\\""));
    std::fs::write(&cf, conf).map_err(|e| e.to_string())?;
    crate::sys::set_private(&cf);
    std::fs::write(&mf, raw).map_err(|e| e.to_string())?;
    let mut args: Vec<String> = vec!["-sS".into(), "--url".into(), url, "--ssl-reqd".into(), "-K".into(), cf.to_string_lossy().into(), "--mail-from".into(), a.email.clone()];
    for r in rcpt {
        if r.contains('@') && !r.contains(char::is_whitespace) && !r.starts_with('-') {
            args.push("--mail-rcpt".into());
            args.push(r.clone());
        }
    }
    args.push("-T".into());
    args.push(mf.to_string_lossy().into());
    let av: Vec<&str> = args.iter().map(|x| x.as_str()).collect();
    let o = run("curl", &av, 120);
    let _ = std::fs::remove_file(&cf);
    let _ = std::fs::remove_file(&mf);
    if o.ok() {
        Ok(())
    } else {
        let m = o.msg();
        Err(if m.contains("Login denied") || m.contains("535") { "The mail server didn't accept the password (use an app password)".into() } else { m })
    }
}

pub fn route(req: &Req) -> Option<Res> {
    let post = req.method == "POST";
    Some(match req.path.as_str() {
        "/api/mail/account" if post => {
            let f = req.form();
            let g = |k: &str| f.get(k).cloned().unwrap_or_default().trim().to_string();
            if g("email").is_empty() || !g("email").contains('@') {
                return Some(Res::err("Type your email address"));
            }
            let mut pw = f.get("password").cloned().unwrap_or_default();
            if pw.is_empty() {
                if let Some(old) = load() {
                    if old.email == g("email") {
                        pw = old.password;
                    }
                }
            }
            let a = Acc { email: g("email"), password: pw, name: g("name"), imap: g("imap"), imap_port: g("imapPort"), smtp: g("smtp"), smtp_port: g("smtpPort"), sec: if g("sec").is_empty() { "ssl".into() } else { g("sec") } };
            // check that signing in works before saving
            match Imap::open(&a) {
                Ok(im) => im.close(),
                Err(e) => return Some(Res::err(e)),
            }
            let v = obj(vec![("email", s(a.email.clone())), ("password", s(a.password.clone())), ("name", s(a.name.clone())), ("imap", s(a.imap.clone())), ("imapPort", s(a.imap_port.clone())), ("smtp", s(a.smtp.clone())), ("smtpPort", s(a.smtp_port.clone())), ("sec", s(a.sec.clone()))]);
            let p = acc_path();
            if let Err(e) = write_atomic(&p, v.to_string().as_bytes()) {
                return Some(Res::err(e.to_string()));
            }
            crate::sys::set_private(&p);
            Res::ok()
        }
        "/api/mail/account" => match load() {
            Some(a) => j(obj(vec![("ok", b(true)), ("has", b(true)), ("email", s(a.email)), ("name", s(a.name)), ("imap", s(a.imap)), ("imapPort", s(a.imap_port)), ("smtp", s(a.smtp)), ("smtpPort", s(a.smtp_port)), ("sec", s(a.sec))])),
            None => j(obj(vec![("ok", b(true)), ("has", b(false))])),
        },
        "/api/mail/signout" => {
            let _ = std::fs::remove_file(acc_path());
            Res::ok()
        }
        "/api/mail/folders" => with_imap(|im| {
            let t = im.tagged("LIST \"\" \"*\"")?;
            Ok(j(obj(vec![("ok", b(true)), ("raw", s(t))])))
        }),
        "/api/mail/list" => {
            let bx = req.q("box");
            let want: u64 = req.q("n").parse().unwrap_or(40).clamp(1, 200);
            let end_q: u64 = req.q("end").parse().unwrap_or(0);
            with_imap(move |im| {
                let t = im.tagged(&format!("EXAMINE {}", mailbox(if bx.is_empty() { "INBOX" } else { &bx })?))?;
                let exists = exists_of(&t);
                if exists == 0 {
                    return Ok(j(obj(vec![("ok", b(true)), ("raw", s("")), ("exists", n(0.0)), ("first", n(1.0))])));
                }
                let end = if end_q > 0 { end_q.min(exists) } else { exists };
                let first = end.saturating_sub(want - 1).max(1);
                let f = im.tagged(&format!("FETCH {}:{} {}", first, end, HEAD))?;
                Ok(j(obj(vec![("ok", b(true)), ("raw", s(fetch_part(&f))), ("exists", n(exists as f64)), ("first", n(first as f64))])))
            })
        }
        "/api/mail/search" => {
            let bx = req.q("box");
            let qq = req.q("q").replace(['"', '\\', '\r', '\n'], " ");
            with_imap(move |im| {
                im.tagged(&format!("EXAMINE {}", mailbox(if bx.is_empty() { "INBOX" } else { &bx })?))?;
                let qs = qq.trim().to_string();
                let r = if qs.is_ascii() {
                    im.tagged(&format!("UID SEARCH TEXT \"{}\"", qs))?
                } else {
                    // non-English words go as UTF-8 bytes
im.tagged(&format!("UID SEARCH CHARSET UTF-8 TEXT \"{}\"", qs)).or_else(|_| im.tagged(&format!("UID SEARCH TEXT \"{}\"", qs)))?
                };
                let ids: Vec<&str> = r.lines().filter(|l| l.starts_with("* SEARCH")).flat_map(|l| l.split_whitespace().skip(2)).collect();
                if ids.is_empty() {
                    return Ok(j(obj(vec![("ok", b(true)), ("raw", s(""))])));
                }
                let last: Vec<&str> = ids.iter().rev().take(60).cloned().collect();
                let f = im.tagged(&format!("UID FETCH {} {}", last.join(","), HEAD))?;
                Ok(j(obj(vec![("ok", b(true)), ("raw", s(fetch_part(&f)))])))
            })
        }
        "/api/mail/read" => {
            let bx = req.q("box");
            let uid: u64 = req.q("uid").parse().unwrap_or(0);
            if uid == 0 {
                return Some(Res::err("Which message?"));
            }
            with_imap(move |im| {
                im.tagged(&format!("SELECT {}", mailbox(if bx.is_empty() { "INBOX" } else { &bx })?))?;
                im.n += 1;
                let tag = format!("h{}", im.n);
                im.inp.write_all(format!("{} UID FETCH {} BODY[]\r\n", tag, uid).as_bytes()).map_err(|e| e.to_string())?;
                let (ok, msg, all) = im.bytes_until(&tag)?;
                if !ok {
                    return Err(tail(&all));
                }
                Ok(Res::bytes(200, "message/rfc822", msg))
            })
        }
        "/api/mail/op" if post => {
            let f = req.form();
            let bx = f.get("box").cloned().unwrap_or_else(|| "INBOX".into());
            let uid: u64 = f.get("uid").and_then(|x| x.parse().ok()).unwrap_or(0);
            let op = f.get("op").cloned().unwrap_or_default();
            let to = f.get("to").cloned().unwrap_or_default();
            if uid == 0 {
                return Some(Res::err("Which message?"));
            }
            with_imap(move |im| {
                im.tagged(&format!("SELECT {}", mailbox(&bx)?))?;
                match op.as_str() {
                    "flag" => im.tagged(&format!("UID STORE {} +FLAGS (\\Flagged)", uid))?,
                    "unflag" => im.tagged(&format!("UID STORE {} -FLAGS (\\Flagged)", uid))?,
                    "seen" => im.tagged(&format!("UID STORE {} +FLAGS (\\Seen)", uid))?,
                    "unseen" => im.tagged(&format!("UID STORE {} -FLAGS (\\Seen)", uid))?,
                    "move" => {
                        let dest = mailbox(&to)?;
                        match im.tagged(&format!("UID MOVE {} {}", uid, dest)) {
                            Ok(t) => t,
                            Err(_) => {
                                im.tagged(&format!("UID COPY {} {}", uid, dest))?;
                                im.tagged(&format!("UID STORE {} +FLAGS (\\Deleted)", uid))?;
                                im.tagged("EXPUNGE")?
                            }
                        }
                    }
                    "delete" => {
                        im.tagged(&format!("UID STORE {} +FLAGS (\\Deleted)", uid))?;
                        im.tagged("EXPUNGE")?
                    }
                    _ => return Err("Unknown action".into()),
                };
                Ok(Res::ok())
            })
        }
        "/api/mail/send" if post => {
            let Some(a) = load() else { return Some(Res::err("No email account yet")) };
            let rcpt: Vec<String> = req.q("rcpt").split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
            if rcpt.is_empty() {
                return Some(Res::err("Who is it to?"));
            }
            if let Err(e) = smtp_send(&a, &rcpt, &req.body) {
                return Some(Res::err(e));
            }
            // keep a copy in the Sent folder (Gmail does this by itself)
            let sent = req.q("sent");
            if !sent.is_empty() {
                if let Ok(mut im) = Imap::open(&a) {
                    if let Ok(mb) = mailbox(&sent) {
                        im.n += 1;
                        let tag = format!("h{}", im.n);
                        let _ = im.inp.write_all(format!("{} APPEND {} (\\Seen) {{{}}}\r\n", tag, mb, req.body.len()).as_bytes());
                        let _ = im.inp.flush();
                        let mut line = String::new();
                        if im.out.read_line(&mut line).is_ok() && line.starts_with('+') {
                            let _ = im.inp.write_all(&req.body);
                            let _ = im.inp.write_all(b"\r\n");
                            let _ = im.inp.flush();
                            let _ = im.read_until(&tag);
                        }
                    }
                    im.close();
                }
            }
            Res::ok()
        }
        _ => return None,
    })
}
