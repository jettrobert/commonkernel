//! A plain HTTPS GET, for the few things commonkernel itself reads from the web (a workload's
//! live data, a market's resolution). Uses the proxy's own TLS setup, so there is one way
//! connections are made. The caller records what came back.

use std::io::Write;
use std::net::TcpStream;

use anyhow::{Context, Result, bail};

use crate::proxy::{Dechunk, parse_head, read_head, read_some, tls_handshake};

/// GET an `https://` URL, following up to 5 redirects. Returns the final status and body
/// (de-chunked).
pub fn get(url: &str) -> Result<(u16, Vec<u8>)> {
    let mut url = url.to_string();
    for _ in 0..5 {
        let (status, body, location) = get_once(&url)?;
        match location.filter(|_| (300..400).contains(&status)) {
            // Relative locations are resolved against the current host.
            Some(next) if next.starts_with("https://") => url = next,
            Some(next) if next.starts_with('/') => {
                let host = url
                    .strip_prefix("https://")
                    .and_then(|r| r.split('/').next())
                    .unwrap_or_default()
                    .to_string();
                url = format!("https://{host}{next}");
            }
            _ => return Ok((status, body)),
        }
    }
    bail!("{url}: too many redirects")
}

/// One GET: (status, body, the `location` header if any).
fn get_once(url: &str) -> Result<(u16, Vec<u8>, Option<String>)> {
    let rest = url
        .strip_prefix("https://")
        .with_context(|| format!("only https:// URLs: {url}"))?;
    let (host, path) = rest
        .split_once('/')
        .map_or((rest, "/".to_string()), |(h, p)| (h, format!("/{p}")));
    let tcp = TcpStream::connect((host, 443)).with_context(|| format!("connect {host}"))?;
    tcp.set_read_timeout(Some(std::time::Duration::from_secs(60)))?;
    let mut tls = tls_handshake(host, tcp)?;
    // Identity encoding and close, so the body is plain bytes and its end is clear.
    write!(
        tls,
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nuser-agent: commonkernel\r\n\
         accept: application/json\r\naccept-encoding: identity\r\nconnection: close\r\n\r\n"
    )?;
    tls.flush()?;
    let (head_bytes, mut body) = read_head(&mut tls)?;
    let head = parse_head(&head_bytes)?;
    let status: u16 = head
        .first
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = read_some(&mut tls, &mut buf)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&buf[..n]);
    }
    if head
        .get("transfer-encoding")
        .is_some_and(|t| t.eq_ignore_ascii_case("chunked"))
    {
        let mut d = Dechunk::default();
        body = d.feed(&body);
    }
    if head
        .get("content-encoding")
        .is_some_and(|e| e != "identity")
    {
        bail!("{url}: compressed response despite asking for identity");
    }
    Ok((status, body, head.get("location").map(String::from)))
}
