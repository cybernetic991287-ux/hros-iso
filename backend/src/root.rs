//! The few things that need the administrator (root). The backend runs as the person's own user and
//! calls itself with `sudo -n hros-backend --root <action> …` (one sudo rule allows exactly that).
//! Every action and every value is checked again here.

use crate::util::*;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn fail(m: &str) -> i32 {
    eprintln!("{}", m);
    1
}
fn sh(cmd: &str, args: &[&str]) -> i32 {
    // keeps the output visible (the updates log shows it)
    Command::new(cmd).args(args).env("DEBIAN_FRONTEND", "noninteractive").status().map(|s| s.code().unwrap_or(1)).unwrap_or_else(|e| fail(&format!("{}: {}", cmd, e)))
}
fn write(p: &str, data: &str) -> i32 {
    if let Some(d) = Path::new(p).parent() {
        let _ = std::fs::create_dir_all(d);
    }
    match std::fs::write(p, data) {
        Ok(()) => 0,
        Err(e) => fail(&format!("{}: {}", p, e)),
    }
}
fn replace_lines(p: &str, prefix_list: &[&str], add: &[String]) -> i32 {
    let old = std::fs::read_to_string(p).unwrap_or_default();
    let mut lines: Vec<String> = old.lines().filter(|l| !prefix_list.iter().any(|x| l.trim_start().starts_with(x))).map(|x| x.to_string()).collect();
    lines.extend(add.iter().cloned());
    write(p, &(lines.join("\n") + "\n"))
}

pub fn main(args: &[String]) -> i32 {
    let op = args.first().map(|x| x.as_str()).unwrap_or("");
    let a = |i: usize| args.get(i).map(|x| x.as_str()).unwrap_or("");
    match op {
        "power" => match a(1) {
            "poweroff" | "reboot" | "suspend" | "hibernate" | "suspend-then-hibernate" => sh("systemctl", &[a(1)]),
            _ => fail("unknown power action"),
        },
        "timezone" => {
            let tz = a(1);
            if !safe_id(tz, "/_-+") || !Path::new("/usr/share/zoneinfo").join(tz).is_file() {
                return fail("unknown time zone");
            }
            sh("timedatectl", &["set-timezone", tz])
        }
        "keymap" => {
            let l = a(1);
            if !safe_id(l, "-_") || l.len() > 12 {
                return fail("unknown layout");
            }
            let r = sh("localectl", &["set-x11-keymap", l]);
            let _ = Command::new("localectl").args(["set-keymap", l]).stderr(Stdio::null()).status();
            r
        }
        "restart-screen" => sh("systemctl", &["restart", "hros-session.service"]),
        "lid" => {
            let act = a(1);
            if !["suspend", "lock", "ignore", "poweroff"].contains(&act) {
                return fail("unknown lid action");
            }
            let hib = std::fs::read_to_string("/etc/systemd/sleep.conf.d/hros.conf").map(|t| t.contains("HibernateDelaySec=") && !t.contains("HibernateDelaySec=0")).unwrap_or(false);
            let act = if act == "suspend" && hib { "suspend-then-hibernate" } else { act };
            let r = write("/etc/systemd/logind.conf.d/hros.conf", &format!("[Login]\nHandleLidSwitch={}\nHandleLidSwitchExternalPower={}\n", act, if act == "poweroff" { "poweroff" } else { act }));
            let _ = sh("systemctl", &["kill", "-s", "HUP", "systemd-logind"]);
            r
        }
        "firewall" => {
            let port = format!("{}/tcp", a(2).parse::<u16>().unwrap_or(7172));
            match a(1) {
                "on" => sh("ufw", &["--force", "enable"]),
                "off" => sh("ufw", &["disable"]),
                "status" => sh("ufw", &["status"]),
                "sync-on" => sh("ufw", &["allow", &port]),
                "sync-off" => sh("ufw", &["delete", "allow", &port]),
                _ => fail("unknown firewall action"),
            }
        }
        "apt-upgrade" => {
            let r = sh("apt-get", &["update"]);
            if r != 0 {
                return r;
            }
            sh("apt-get", &["-y", "-o", "Dpkg::Options::=--force-confold", "upgrade"])
        }
        "install-page" => {
            let src = a(1);
            let t = std::fs::read_to_string(src).unwrap_or_default();
            if !t.contains("HROS_VERSION") || !t.contains("<html") {
                return fail("not an HrOS page");
            }
            let dest = "/usr/share/hros/hros17.html";
            let _ = std::fs::copy(dest, "/usr/share/hros/hros17.prev.html");
            match std::fs::copy(src, dest) {
                Ok(_) => 0,
                Err(e) => fail(&e.to_string()),
            }
        }
        "battery-limit" => {
            let pct: u32 = a(1).parse().unwrap_or(0);
            if ![60, 80, 90, 100].contains(&pct) {
                return fail("bad limit");
            }
            let mut done = false;
            if let Ok(rd) = std::fs::read_dir("/sys/class/power_supply") {
                for e in rd.flatten() {
                    let p = e.path().join("charge_control_end_threshold");
                    if p.exists() && std::fs::write(&p, pct.to_string()).is_ok() {
                        done = true;
                    }
                }
            }
            // keep it after restarts
            let _ = write("/etc/hros/battery-limit", &pct.to_string());
            if done { 0 } else { fail("This battery doesn't allow a charge limit") }
        }
        "hibernate-after" => {
            let m: u32 = a(1).parse().unwrap_or(0).min(1440);
            let r = if m == 0 {
                let _ = std::fs::remove_file("/etc/systemd/sleep.conf.d/hros.conf");
                let _ = std::fs::remove_file("/etc/systemd/logind.conf.d/hros-sleep.conf");
                0
            } else {
                write("/etc/systemd/sleep.conf.d/hros.conf", &format!("[Sleep]\nHibernateDelaySec={}min\n", m))
                    | write("/etc/systemd/logind.conf.d/hros-sleep.conf", "[Login]\nHandleSuspendKey=suspend-then-hibernate\nHandleLidSwitch=suspend-then-hibernate\n")
            };
            let _ = sh("systemctl", &["kill", "-s", "HUP", "systemd-logind"]);
            r
        }
        "critical" => {
            let v = match a(1) {
                "hibernate" => "Hibernate",
                "poweroff" => "PowerOff",
                "nothing" => "Ignore",
                _ => return fail("unknown choice"),
            };
            let mut add = vec![format!("CriticalPowerAction={}", v)];
            if v == "Ignore" {
                add.push("AllowRiskyCriticalPowerAction=true".into());
            }
            if !Path::new("/etc/UPower/UPower.conf").exists() {
                add.insert(0, "[UPower]".into());
            }
            let r = replace_lines("/etc/UPower/UPower.conf", &["CriticalPowerAction=", "AllowRiskyCriticalPowerAction="], &add);
            let _ = Command::new("systemctl").args(["restart", "upower"]).stderr(Stdio::null()).status();
            r
        }
        "hibernate-setup" => {
            let gb: u32 = a(1).parse().unwrap_or(0);
            if !(1..=256).contains(&gb) {
                return fail("bad size");
            }
            if Path::new("/swapfile").exists() {
                let _ = sh("swapoff", &["/swapfile"]);
                let _ = std::fs::remove_file("/swapfile");
            }
            let fs = run("findmnt", &["-no", "FSTYPE", "/"], 5).out.trim().to_string();
            if fs == "btrfs" {
                if sh("btrfs", &["filesystem", "mkswapfile", "--size", &format!("{}g", gb), "/swapfile"]) != 0 {
                    return fail("couldn't make the hibernate file");
                }
            } else {
                if sh("fallocate", &["-l", &format!("{}G", gb), "/swapfile"]) != 0 {
                    return fail("not enough free space");
                }
                let _ = sh("chmod", &["600", "/swapfile"]);
                if sh("mkswap", &["/swapfile"]) != 0 {
                    return fail("couldn't prepare the hibernate file");
                }
            }
            let _ = sh("swapon", &["--priority", "0", "/swapfile"]);
            let _ = replace_lines("/etc/fstab", &["/swapfile "], &["/swapfile none swap defaults,pri=0 0 0".into()]);
            let uuid = run("findmnt", &["-no", "UUID", "/"], 5).out.trim().to_string();
            let offset = if fs == "btrfs" {
                run("btrfs", &["inspect-internal", "map-swapfile", "-r", "/swapfile"], 30).out.trim().to_string()
            } else {
                let o = run("filefrag", &["-v", "/swapfile"], 30).out;
                o.lines().find(|l| l.trim_start().starts_with("0:")).and_then(|l| l.split(':').nth(2)).and_then(|x| x.trim().split("..").next()).map(|x| x.trim().to_string()).unwrap_or_default()
            };
            if uuid.is_empty() || offset.parse::<u64>().is_err() {
                return fail("couldn't find where the hibernate file is");
            }
            let resume = format!("resume=UUID={} resume_offset={}", uuid, offset);
            let _ = write("/etc/default/grub.d/hros-resume.cfg", &format!("GRUB_CMDLINE_LINUX_DEFAULT=\"$GRUB_CMDLINE_LINUX_DEFAULT {}\"\n", resume));
            let _ = write("/etc/initramfs-tools/conf.d/resume", &format!("RESUME=UUID={} resume_offset={}\n", uuid, offset));
            let _ = sh("update-initramfs", &["-u"]);
            sh("update-grub", &[])
        }
        "proxy" => {
            let (mode, host, port, pac, bypass) = (a(1), a(2), a(3), a(4), a(5));
            let keys = ["http_proxy=", "https_proxy=", "HTTP_PROXY=", "HTTPS_PROXY=", "no_proxy=", "NO_PROXY=", "ftp_proxy="];
            let add: Vec<String> = match mode {
                "manual" => {
                    if !safe_id(host, ".-_") || port.parse::<u16>().is_err() || !bypass.chars().all(|c| c.is_ascii_alphanumeric() || ".,*- _:".contains(c)) {
                        return fail("bad proxy");
                    }
                    let u = format!("http://{}:{}/", host, port);
                    let nb = bypass.replace(' ', "");
                    vec![format!("http_proxy={}", u), format!("https_proxy={}", u), format!("HTTP_PROXY={}", u), format!("HTTPS_PROXY={}", u), format!("no_proxy={}", nb), format!("NO_PROXY={}", nb)]
                }
                "auto" | "off" => vec![],
                _ => return fail("bad mode"),
            };
            let r = replace_lines("/etc/environment", &keys, &add);
            // the HrOS screen (Chromium) reads this when it starts
            let flag = match mode {
                "manual" => format!("--proxy-server=http://{}:{} --proxy-bypass-list={}", host, port, bypass.replace(' ', "").replace(',', ";")),
                "auto" if (pac.starts_with("http://") || pac.starts_with("https://")) && !pac.contains(char::is_whitespace) => format!("--proxy-pac-url={}", pac),
                _ => String::new(),
            };
            let _ = write("/etc/hros/chromium-proxy", &(flag + "\n"));
            r
        }
        "cpu-cap" => {
            let pct: u32 = a(1).parse().unwrap_or(100).clamp(30, 100);
            let epp = a(2);
            let mut n = 0;
            if let Ok(rd) = std::fs::read_dir("/sys/devices/system/cpu/cpufreq") {
                for e in rd.flatten() {
                    let p = e.path();
                    let mn = read_num(&p.join("cpuinfo_min_freq").to_string_lossy());
                    let mx = read_num(&p.join("cpuinfo_max_freq").to_string_lossy());
                    if let (Some(mn), Some(mx)) = (mn, mx) {
                        let v = (mn + (mx - mn) * pct as f64 / 100.0).round() as u64;
                        if std::fs::write(p.join("scaling_max_freq"), v.to_string()).is_ok() {
                            n += 1;
                        }
                    }
                    if ["performance", "balance_performance", "balance_power", "power", "default"].contains(&epp) {
                        let _ = std::fs::write(p.join("energy_performance_preference"), epp);
                    }
                }
            }
            if n > 0 { 0 } else { fail("this computer doesn't allow changing the CPU speed") }
        }
        "wake" => {
            let at: u64 = a(1).parse().unwrap_or(0);
            if at == 0 {
                return sh("rtcwake", &["-m", "disable"]);
            }
            let now = now_s();
            if at < now + 30 || at > now + 8 * 86400 {
                return fail("bad wake time");
            }
            sh("rtcwake", &["-m", "no", "-t", &at.to_string()])
        }
        "fan" => {
            let lv = match a(1) {
                "auto" => "level auto",
                "full" => "level full-speed",
                _ => return fail("bad fan level"),
            };
            match std::fs::OpenOptions::new().write(true).open("/proc/acpi/ibm/fan") {
                Ok(mut f) => {
                    if f.write_all(lv.as_bytes()).is_ok() { 0 } else { fail("fan control refused") }
                }
                Err(_) => fail("no fan control"),
            }
        }
        "install-backend" => {
            // a new hros-backend from the update server: must be a program that runs and says its version
            let src = a(1);
            if !src.starts_with("/tmp/hros-backend-new-") || src.contains("..") {
                return fail("bad file");
            }
            let ok = Command::new(src).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false);
            if !ok {
                // it may not be executable yet
                let _ = Command::new("chmod").args(["0755", src]).status();
                if !Command::new(src).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false) {
                    return fail("the new backend doesn't run on this computer");
                }
            }
            let dst = "/usr/lib/hros/hros-backend";
            let _ = std::fs::copy(dst, "/usr/lib/hros/hros-backend.prev");
            let tmp = "/usr/lib/hros/hros-backend.new";
            if std::fs::copy(src, tmp).is_err() {
                return fail("couldn't copy the new backend");
            }
            let _ = Command::new("chmod").args(["0755", tmp]).status();
            if std::fs::rename(tmp, dst).is_err() {
                return fail("couldn't put the new backend in place");
            }
            // restart a moment later, so this answer still gets back to HrOS
            let _ = Command::new("systemd-run").args(["--on-active=2", "--unit=hros-backend-restart", "systemctl", "restart", "hros-backend.service"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
            0
        }
        _ => fail("unknown action"),
    }
}
