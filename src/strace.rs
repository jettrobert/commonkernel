//! Turning `strace -f -ttt` output lines into events.
//!
//! Line shape: `PID  SECONDS.MICROS  name(args) = ret`. When two processes make syscalls at
//! the same time, strace splits one call across two lines (`<unfinished ...>`, later
//! `<... name resumed>`); those are joined back into one event whose raw bytes keep both lines.
//! Syscalls without a dedicated event kind become `Event::Syscall`, so nothing strace reports
//! is dropped.

use std::collections::HashMap;

use crate::event::Event;

pub struct Parsed {
    pub wall_ns: i64,
    pub pid: u32,
    pub event: Event,
    /// The line(s) exactly as strace wrote them.
    pub raw: String,
    /// For clone/fork: the new child's pid.
    pub spawned: Option<u32>,
}

#[derive(Default)]
pub struct StraceParser {
    /// pid → (timestamp line part, text before `<unfinished ...>`, raw line).
    unfinished: HashMap<u32, (i64, String, String)>,
}

impl StraceParser {
    /// Parse one line. Returns None for the first half of a split call, and for lines that
    /// aren't strace records at all.
    pub fn line(&mut self, line: &str) -> Option<Parsed> {
        let line = line.trim_end();
        let mut it = line.split_whitespace();
        let pid: u32 = it.next()?.parse().ok()?;
        let ts = it.next()?;
        let wall_ns = parse_ts(ts)?;
        let body = line[line.find(ts)? + ts.len()..].trim_start();

        if let Some(head) = body.strip_suffix("<unfinished ...>") {
            self.unfinished.insert(
                pid,
                (wall_ns, head.trim_end().to_string(), line.to_string()),
            );
            return None;
        }
        let (wall_ns, body, raw) = match body.strip_prefix("<... ") {
            Some(rest) => {
                // `<... read resumed>, "..."..., 4096) = 120`
                let after = rest.split_once("resumed>").map(|(_, a)| a)?;
                let (start, head, first_raw) = self.unfinished.remove(&pid)?;
                (
                    start,
                    format!("{head}{after}"),
                    format!("{first_raw}\n{line}"),
                )
            }
            None => (wall_ns, body.to_string(), line.to_string()),
        };
        let (event, spawned) = to_event(pid, &body);
        Some(Parsed {
            wall_ns,
            pid,
            event,
            raw,
            spawned,
        })
    }
}

/// `1792691401.002113` → nanoseconds since the epoch.
fn parse_ts(ts: &str) -> Option<i64> {
    let (s, frac) = ts.split_once('.')?;
    let secs: i64 = s.parse().ok()?;
    let mut frac = frac.to_string();
    frac.truncate(9);
    while frac.len() < 9 {
        frac.push('0');
    }
    Some(secs * 1_000_000_000 + frac.parse::<i64>().ok()?)
}

fn to_event(pid: u32, body: &str) -> (Event, Option<u32>) {
    let generic = |name: &str, args: &str, ret: &str| Event::Syscall {
        pid,
        name: name.into(),
        args: args.into(),
        ret: ret.into(),
    };
    if let Some(rest) = body.strip_prefix("+++ exited with ") {
        let code = rest.trim_end_matches(" +++").trim().parse().unwrap_or(-1);
        return (Event::Exit { pid, code }, None);
    }
    if let Some(rest) = body.strip_prefix("+++ killed by ") {
        // Shell convention: killed by signal N reads as exit code 128 + N.
        let sig = rest.split_whitespace().next().unwrap_or("");
        return (
            Event::Exit {
                pid,
                code: 128 + signal_number(sig),
            },
            None,
        );
    }
    if body.starts_with("---") {
        return (
            generic("signal", body.trim_matches(|c| c == '-' || c == ' '), ""),
            None,
        );
    }
    let Some(open) = body.find('(') else {
        return (generic("?", body, ""), None);
    };
    let name = &body[..open];
    // strace pads before the return value to align columns (`close(3)        = 0`), so find
    // the last ` = ` that follows the closing parenthesis, whatever the spacing.
    let Some((close, eq)) = body.rfind(" = ").and_then(|eq| {
        let close = body[..eq].trim_end();
        close.ends_with(')').then(|| (close.len() - 1, eq))
    }) else {
        return (generic(name, &body[open + 1..], "?"), None);
    };
    let args = &body[open + 1..close];
    let ret = body[eq + 3..].trim();
    let ret_num: i64 = ret
        .split_whitespace()
        .next()
        .and_then(|r| r.parse().ok())
        .unwrap_or(-1);
    let a = split_args(args);
    let arg_num = |i: usize| a.get(i).and_then(|s| s.parse::<i64>().ok()).unwrap_or(-1);

    let event = match name {
        "execve" if ret_num == 0 => Event::Exec {
            pid,
            argv: a.get(1).map(|v| string_array(v)).unwrap_or_default(),
            // strace's line doesn't say who the parent is; the launcher fills it in.
            ppid: None,
        },
        "openat" | "open" => {
            let (path_at, flags_at) = if name == "openat" { (1, 2) } else { (0, 1) };
            Event::Openat {
                pid,
                path: a.get(path_at).map(|p| unquote(p)).unwrap_or_default(),
                flags: a.get(flags_at).cloned().unwrap_or_default(),
                fd: ret_num,
            }
        }
        "connect" => match a.get(1).and_then(|s| sockaddr(s)) {
            Some((addr, port)) => Event::Connect { addr, port },
            None => generic(name, args, ret),
        },
        "read" => Event::Read {
            pid,
            fd: arg_num(0),
            bytes: ret_num,
        },
        "write" => Event::Write {
            pid,
            fd: arg_num(0),
            bytes: ret_num,
        },
        "close" => Event::Close {
            pid,
            fd: arg_num(0),
        },
        _ => generic(name, args, ret),
    };
    let spawned = matches!(name, "clone" | "clone3" | "fork" | "vfork")
        .then(|| u32::try_from(ret_num).ok())
        .flatten();
    (event, spawned)
}

/// Split a syscall's argument list on top-level commas (not inside quotes, [], {} or ()).
fn split_args(args: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut escaped = false;
    for c in args.chars() {
        if in_str {
            cur.push(c);
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                cur.push(c);
            }
            '[' | '{' | '(' => {
                depth += 1;
                cur.push(c);
            }
            ']' | '}' | ')' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => out.push(std::mem::take(&mut cur).trim().to_string()),
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// `"a\n\"b\""...` → `a` newline `"b"`. Handles strace's C escapes; drops the `...`
/// truncation marker.
fn unquote(s: &str) -> String {
    let s = s.trim().trim_end_matches("...");
    let s = s
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(s);
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('x') => {
                let hex: String = chars.by_ref().take(2).collect();
                if let Ok(b) = u8::from_str_radix(&hex, 16) {
                    out.push(b as char);
                }
            }
            Some(d) if d.is_ascii_digit() => {
                let mut oct = d.to_string();
                while oct.len() < 3 && chars.peek().is_some_and(|c| c.is_ascii_digit()) {
                    oct.push(chars.next().unwrap());
                }
                if let Ok(b) = u8::from_str_radix(&oct, 8) {
                    out.push(b as char);
                }
            }
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// `["curl", "-sS"]` → `curl`, `-sS`.
fn string_array(s: &str) -> Vec<String> {
    let inner = s.trim().trim_start_matches('[').trim_end_matches(']');
    split_args(inner)
        .iter()
        .filter(|p| p.starts_with('"'))
        .map(|p| unquote(p))
        .collect()
}

/// IPv4/IPv6 address and port from a strace sockaddr struct. None for other families (e.g.
/// AF_UNIX), which stay generic syscalls.
fn sockaddr(s: &str) -> Option<(String, u16)> {
    let port_at = s.find("_port=htons(")? + "_port=htons(".len();
    let port = s[port_at..].split(')').next()?.parse().ok()?;
    let addr = if let Some(i) = s.find("inet_addr(\"") {
        s[i + 11..].split('"').next()?
    } else {
        let i = s.find("inet_pton(AF_INET6, \"")?;
        s[i + 21..].split('"').next()?
    };
    Some((addr.to_string(), port))
}

fn signal_number(name: &str) -> i32 {
    match name {
        "SIGHUP" => 1,
        "SIGINT" => 2,
        "SIGQUIT" => 3,
        "SIGABRT" => 6,
        "SIGKILL" => 9,
        "SIGSEGV" => 11,
        "SIGPIPE" => 13,
        "SIGALRM" => 14,
        "SIGTERM" => 15,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(line: &str) -> Parsed {
        StraceParser::default().line(line).expect("parses")
    }

    #[test]
    fn exec_open_connect_io_exit() {
        let p = one(
            r#"7     1792691401.002113 execve("/usr/bin/curl", ["curl", "-sS", "-d", "{\"a\":1}"], 0x7ffd2f0c8a40 /* 9 vars */) = 0"#,
        );
        assert_eq!(p.wall_ns, 1_792_691_401_002_113_000);
        assert_eq!(
            p.event,
            Event::Exec {
                pid: 7,
                argv: vec![
                    "curl".into(),
                    "-sS".into(),
                    "-d".into(),
                    r#"{"a":1}"#.into()
                ],
                ppid: None,
            }
        );

        let p = one(
            r#"7     1792691401.005402 openat(AT_FDCWD, "/etc/hosts", O_RDONLY|O_CLOEXEC) = 3"#,
        );
        assert_eq!(
            p.event,
            Event::Openat {
                pid: 7,
                path: "/etc/hosts".into(),
                flags: "O_RDONLY|O_CLOEXEC".into(),
                fd: 3
            }
        );
        let p = one(
            r#"7 1792691401.0054 openat(AT_FDCWD, "/nope", O_RDONLY) = -1 ENOENT (No such file or directory)"#,
        );
        assert!(matches!(p.event, Event::Openat { fd: -1, .. }));

        let p = one(
            r#"7     1792691401.009871 connect(4, {sa_family=AF_INET, sin_port=htons(8787), sin_addr=inet_addr("0.250.250.254")}, 16) = -1 EINPROGRESS (Operation now in progress)"#,
        );
        assert_eq!(
            p.event,
            Event::Connect {
                addr: "0.250.250.254".into(),
                port: 8787
            }
        );

        let p =
            one(r#"7     1792691401.1 write(1, "event: message_start\ndata: {"..., 188) = 188"#);
        assert_eq!(
            p.event,
            Event::Write {
                pid: 7,
                fd: 1,
                bytes: 188
            }
        );

        // strace pads before ` = ` to align columns.
        let p = one("8     1792701493.532753 close(3)        = 0");
        assert_eq!(p.event, Event::Close { pid: 8, fd: 3 });

        let p = one("7     1792691402.240518 +++ exited with 0 +++");
        assert_eq!(p.event, Event::Exit { pid: 7, code: 0 });
        let p = one("9     1792691402.3 +++ killed by SIGKILL +++");
        assert_eq!(p.event, Event::Exit { pid: 9, code: 137 });
    }

    #[test]
    fn failed_exec_and_unknown_calls_stay_generic() {
        let p = one(
            r#"1 1792691401.0 execve("/usr/local/sbin/curl", ["curl"], 0x7ffc /* 6 vars */) = -1 ENOENT (No such file or directory)"#,
        );
        assert!(matches!(p.event, Event::Syscall { ref name, .. } if name == "execve"));
        let p = one(
            r#"7 1792691401.0 connect(3, {sa_family=AF_UNIX, sun_path="/var/run/nscd/socket"}, 110) = -1 ENOENT (No such file or directory)"#,
        );
        assert!(matches!(p.event, Event::Syscall { ref name, .. } if name == "connect"));
        let p =
            one("7 1792691401.0 clone(child_stack=NULL, flags=CLONE_CHILD_CLEARTID|SIGCHLD) = 12");
        assert_eq!(p.spawned, Some(12));
    }

    #[test]
    fn split_calls_are_joined() {
        let mut parser = StraceParser::default();
        assert!(
            parser
                .line(r#"8     1792691401.200000 read(3,  <unfinished ...>"#)
                .is_none()
        );
        let p = parser
            .line(r#"8     1792691401.300000 <... read resumed>"hello", 4096) = 5"#)
            .unwrap();
        assert_eq!(
            p.event,
            Event::Read {
                pid: 8,
                fd: 3,
                bytes: 5
            }
        );
        assert_eq!(
            p.wall_ns, 1_792_691_401_200_000_000,
            "timed from when the call started"
        );
        assert_eq!(p.raw.lines().count(), 2);
    }
}
