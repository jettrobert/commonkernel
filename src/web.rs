//! A loopback-only host for the browser viewer. The TUI owns navigation and decisions;
//! this module only serves assets and gives each browser its own App/selection stack.
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use crate::{catalog, log::SqliteLog, tui};

const COOKIE: &str = "ck_browser";
const LIMIT: usize = 64 * 1024;
struct Session {
    app: tui::App,
    touched: Instant,
}

pub fn serve(db: &Path, port: u16) -> Result<()> {
    ensure!(db.is_file(), "log not found: {}", db.display());
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
        .context("starting local browser viewer")?;
    let port = listener.local_addr()?.port();
    println!("Common Kernel: http://127.0.0.1:{port}");
    let mut sessions = HashMap::<String, Session>::new();
    // App holds Rc-backed recorded runs, so sessions stay on this thread. Live cockpit
    // rebuilding already happens in the kernel's background refresh worker.
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let result = request(&mut stream).and_then(|req| dispatch(&req, db, port, &mut sessions));
        let response =
            result.unwrap_or_else(|e| Response::json(400, json!({"error": e.to_string()})));
        let _ = response.send(&mut stream);
    }
    Ok(())
}

struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}
fn request(stream: &mut impl Read) -> Result<Request> {
    let mut bytes = Vec::new();
    let end = loop {
        let mut chunk = [0; 4096];
        let n = stream.read(&mut chunk)?;
        ensure!(n > 0, "incomplete request");
        bytes.extend_from_slice(&chunk[..n]);
        if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break end + 4;
        }
        ensure!(bytes.len() <= 16 * 1024, "request headers too large");
    };
    ensure!(end <= 16 * 1024, "request headers too large");
    let header = std::str::from_utf8(&bytes[..end])?;
    let mut lines = header.split("\r\n");
    let first: Vec<_> = lines
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .collect();
    ensure!(
        first.len() == 3 && first[2] == "HTTP/1.1",
        "invalid request"
    );
    let (method, path) = (
        first[0].to_string(),
        first[1].split('?').next().unwrap_or_default().to_string(),
    );
    let mut headers = HashMap::new();
    for line in lines.filter(|s| !s.is_empty()) {
        let (name, value) = line.split_once(':').context("invalid header")?;
        let name = name.to_ascii_lowercase();
        ensure!(!headers.contains_key(&name), "duplicate header");
        headers.insert(name, value.trim().to_string());
    }
    ensure!(
        !headers.contains_key("transfer-encoding"),
        "chunked requests are unsupported"
    );
    let len: usize = headers
        .get("content-length")
        .map(|s| s.parse())
        .transpose()?
        .unwrap_or(0);
    ensure!(len <= LIMIT, "request body too large");
    while bytes.len() < end + len {
        let mut chunk = [0; 4096];
        let n = stream.read(&mut chunk)?;
        ensure!(n > 0, "incomplete body");
        bytes.extend_from_slice(&chunk[..n]);
    }
    Ok(Request {
        method,
        path,
        headers,
        body: bytes[end..end + len].to_vec(),
    })
}

fn dispatch(
    req: &Request,
    db: &Path,
    port: u16,
    sessions: &mut HashMap<String, Session>,
) -> Result<Response> {
    let host = req
        .headers
        .get("host")
        .map(String::as_str)
        .unwrap_or_default();
    // Binding loopback alone does not prevent DNS rebinding. Accept only the printed
    // local hosts, and require same-origin JSON for commands that can record decisions.
    ensure!(
        host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}"),
        "invalid host"
    );
    ensure!(
        req.headers
            .get("sec-fetch-site")
            .is_none_or(|s| s != "cross-site"),
        "cross-site request refused"
    );
    if let Some(origin) = req.headers.get("origin") {
        ensure!(origin == &format!("http://{host}"), "invalid origin");
    }
    if req.method == "POST" {
        ensure!(req.headers.contains_key("origin"), "origin required");
        ensure!(
            req.headers
                .get("content-type")
                .is_some_and(|s| s.split(';').next() == Some("application/json")),
            "JSON required"
        );
    }
    if req.method == "GET" {
        let asset = match req.path.as_str() {
            "/" => Some((
                "text/html; charset=utf-8",
                include_bytes!("../web/index.html").as_slice(),
            )),
            "/app.js" => Some((
                "text/javascript; charset=utf-8",
                include_bytes!("../web/app.js").as_slice(),
            )),
            "/style.css" => Some((
                "text/css; charset=utf-8",
                include_bytes!("../web/style.css").as_slice(),
            )),
            "/assets/inter.woff2" => Some((
                "font/woff2",
                include_bytes!("../web/assets/inter.woff2").as_slice(),
            )),
            "/assets/inter-license.txt" => Some((
                "text/plain; charset=utf-8",
                include_bytes!("../web/assets/INTER-LICENSE.txt").as_slice(),
            )),
            _ => None,
        };
        if let Some((mime, bytes)) = asset {
            return Ok(Response::bytes(200, mime, bytes.to_vec()));
        }
    }
    if !matches!(
        (req.method.as_str(), req.path.as_str()),
        ("GET", "/api/view" | "/api/raw") | ("POST", "/api/command")
    ) {
        return Ok(Response::json(404, json!({"error":"Not found"})));
    }
    sessions.retain(|_, s| s.touched.elapsed() < Duration::from_secs(3600));
    let existing = req.headers.get("cookie").and_then(|c| {
        c.split(';')
            .find_map(|p| p.trim().strip_prefix(&format!("{COOKIE}=")))
    });
    let mut cookie = None;
    let token = match existing.filter(|t| sessions.contains_key(*t)) {
        Some(t) => t.to_string(),
        None if req.method == "GET" && req.path == "/api/view" => {
            ensure!(sessions.len() < 32, "too many open browser sessions");
            let token = session_id()?;
            let log = SqliteLog::open(db)?;
            // A replay file stands alone, just like `replay` in the terminal. Only
            // the home log includes saved recipes and declared-but-empty projects.
            let app = if db == crate::home::log_path() {
                tui::App::with_recipes(
                    db.display().to_string(),
                    Box::new(log),
                    &catalog::Recipe::all()?,
                    &catalog::declared_projects(),
                )?
            } else {
                tui::App::new(db.display().to_string(), Box::new(log))?
            };
            sessions.insert(
                token.clone(),
                Session {
                    app,
                    touched: Instant::now(),
                },
            );
            cookie = Some(format!(
                "{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/"
            ));
            token
        }
        None => {
            return Ok(Response::json(
                409,
                json!({"error":"Session expired. Reload the page."}),
            ));
        }
    };
    let session = sessions.get_mut(&token).expect("session exists");
    session.touched = Instant::now();
    session.app.tick();
    session.app.browser_sync();
    if req.path == "/api/raw" {
        let raw = session.app.browser_raw().context("no raw event selected")?;
        let mut r = Response::bytes(200, "application/octet-stream", raw);
        r.extra.push((
            "Content-Disposition".into(),
            "attachment; filename=event.bin".into(),
        ));
        return Ok(r);
    }
    if req.method == "POST" {
        let command = serde_json::from_slice(&req.body).context("invalid command")?;
        if let Err(e) = session.app.browser_command(command) {
            return Ok(Response::json(409, json!({"error":e.to_string()})));
        }
    }
    let mut r = Response::json(200, session.app.browser_view());
    if let Some(cookie) = cookie {
        r.extra.push(("Set-Cookie".into(), cookie));
    }
    Ok(r)
}

fn session_id() -> Result<String> {
    let mut bytes = [0; 24];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
struct Response {
    status: u16,
    mime: String,
    body: Vec<u8>,
    extra: Vec<(String, String)>,
}
impl Response {
    fn bytes(status: u16, mime: &str, body: Vec<u8>) -> Self {
        Self {
            status,
            mime: mime.into(),
            body,
            extra: vec![],
        }
    }
    fn json(status: u16, value: Value) -> Self {
        Self::bytes(status, "application/json", value.to_string().into_bytes())
    }
    fn send(self, stream: &mut impl Write) -> Result<()> {
        let status = match self.status {
            200 => "OK",
            404 => "Not Found",
            409 => "Conflict",
            _ => "Bad Request",
        };
        write!(
            stream,
            "HTTP/1.1 {} {status}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self'; font-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n",
            self.status,
            self.mime,
            self.body.len()
        )?;
        for (name, value) in self.extra {
            write!(stream, "{name}: {value}\r\n")?;
        }
        stream.write_all(b"\r\n")?;
        stream.write_all(&self.body)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn req(method: &str, host: &str, origin: Option<&str>) -> Request {
        let mut headers = HashMap::from([
            ("host".into(), host.into()),
            ("content-type".into(), "application/json".into()),
        ]);
        if let Some(o) = origin {
            headers.insert("origin".into(), o.into());
        }
        Request {
            method: method.into(),
            path: "/api/command".into(),
            headers,
            body: vec![],
        }
    }
    #[test]
    fn refuses_cross_origin_and_rebound_hosts_before_opening_log() {
        let mut sessions = HashMap::new();
        let db = Path::new("missing.sqlite");
        assert!(
            dispatch(
                &req("GET", "evil.example:8788", None),
                db,
                8788,
                &mut sessions
            )
            .is_err()
        );
        assert!(
            dispatch(
                &req("POST", "127.0.0.1:8788", None),
                db,
                8788,
                &mut sessions
            )
            .is_err()
        );
        assert!(
            dispatch(
                &req("POST", "127.0.0.1:8788", Some("https://evil.example")),
                db,
                8788,
                &mut sessions
            )
            .is_err()
        );
    }
    #[test]
    fn bounded_http_parser_rejects_ambiguous_lengths() {
        let mut bad=&b"POST /api/command HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\nContent-Length: 10\r\n\r\n"[..];
        assert!(request(&mut bad).is_err());
        let mut huge = &b"POST / HTTP/1.1\r\nContent-Length: 9999999\r\n\r\n"[..];
        assert!(request(&mut huge).is_err());
    }

    #[test]
    fn browser_sessions_have_independent_navigation_and_strict_cookies() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("seed.sqlite");
        let log = SqliteLog::open(&db).unwrap();
        crate::seed::seed(&log).unwrap();
        drop(log);
        let mut sessions = HashMap::new();
        let mut get = req("GET", "127.0.0.1:8788", None);
        get.path = "/api/view".into();
        let first = dispatch(&get, &db, 8788, &mut sessions).unwrap();
        let cookie = first
            .extra
            .iter()
            .find(|(k, _)| k == "Set-Cookie")
            .unwrap()
            .1
            .clone();
        assert!(cookie.contains("HttpOnly; SameSite=Strict"));
        let view: Value = serde_json::from_slice(&first.body).unwrap();
        assert_eq!(view["table"]["total"], 1); // no unrelated home recipes in a replay
        let mut post = req("POST", "127.0.0.1:8788", Some("http://127.0.0.1:8788"));
        post.headers
            .insert("cookie".into(), cookie.split(';').next().unwrap().into());
        post.body = json!({"op":"key","key":"Enter","scope":view["scope"],"guard":view["guard"]})
            .to_string()
            .into_bytes();
        let changed = dispatch(&post, &db, 8788, &mut sessions).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&changed.body).unwrap()["title"],
            "Swarms"
        );
        let second = dispatch(&get, &db, 8788, &mut sessions).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&second.body).unwrap()["title"],
            "Projects"
        );
        assert_eq!(sessions.len(), 2);
    }
}
