//! Tiny blocking HTTP/1.1 client for talking to the local daemon.
//! (Avoids pulling an HTTP client + TLS stack into the binary.)

use anyhow::{anyhow, bail, Context, Result};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub const DEFAULT_URL: &str = "http://127.0.0.1:17811";

pub fn request(
    base: &str,
    method: &str,
    path: &str,
    body: &[u8],
    timeout: Duration,
) -> Result<(u16, String)> {
    let hostport = base
        .strip_prefix("http://")
        .ok_or_else(|| anyhow!("only http:// URLs are supported: {base}"))?
        .trim_end_matches('/');
    let addr = hostport
        .to_socket_addrs()
        .with_context(|| format!("resolve {hostport}"))?
        .next()
        .ok_or_else(|| anyhow!("no address for {hostport}"))?;
    let mut s =
        TcpStream::connect_timeout(&addr, timeout).with_context(|| format!("connect {base}"))?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(timeout))?;
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: {hostport}\r\n{}: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        crate::daemon::AUTH_HEADER,
        body.len()
    )?;
    s.write_all(body)?;
    let mut resp = String::new();
    s.read_to_string(&mut resp)?;
    let code = resp
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| anyhow!("bad response"))?;
    let body = resp
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_string())
        .unwrap_or_default();
    if !(200..300).contains(&code) {
        bail!("daemon returned {code}: {body}");
    }
    Ok((code, body))
}
