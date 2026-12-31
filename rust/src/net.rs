//! Links from outside, fetched only when they lead outside.
//!
//! Tapes fetches what people and assistants give it: a podcast feed, the images it names, a
//! link to rip. Left alone, a link like http://dashboard:8000/ would have this container call
//! the rest of the home stack or the LAN. So a host is connected to only when every address
//! it resolves to is on the public internet: not loopback, private, link-local or shared
//! (Tailscale's 100.64/10). The check sits in the resolver, so redirects and hosts that
//! answer differently between lookups are refused too. yt-dlp does its own fetching, so it
//! runs with --proxy pointing at this process's forward proxy, which checks the same way.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::OnceCell;

/// A link Tapes won't fetch; the message is fit to show.
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// On the public internet, as Python's `ip_address(...).is_global` has it.
pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(a == 0
                || a == 10
                || a == 127
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..32).contains(&b))
                || (a == 192 && b == 0 && (c == 0 || c == 2))
                || (a == 192 && b == 168)
                || (a == 198 && (b == 18 || b == 19))
                || (a == 198 && b == 51 && c == 100)
                || (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => public(IpAddr::V4(v4)),
            None => {
                let s = v6.segments();
                (s[0] & 0xe000) == 0x2000 && !(s[0] == 0x2001 && (s[1] < 0x200 || s[1] == 0xdb8)) && s[0] != 0x2002
            }
        },
    }
}

/// Every address the host resolves to, if they are all public; else Refused.
pub async fn addresses(host: &str, port: u16) -> Result<Vec<SocketAddr>, Refused> {
    let found: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| Refused(format!("Couldn't find {host}.")))?
        .collect();
    if found.is_empty() || !found.iter().all(|a| public(a.ip())) {
        return Err(Refused(format!(
            "{host} is inside the home network, so Tapes won't fetch it."
        )));
    }
    Ok(found)
}

/// The link, if it's http(s) and its host is on the public internet; else Refused.
pub async fn check(url: &str) -> Result<reqwest::Url, Refused> {
    let refused = || Refused("Paste a full link starting with https://".into());
    let parsed = reqwest::Url::parse(url).map_err(|_| refused())?;
    let host = parsed.host_str().filter(|h| !h.is_empty()).ok_or_else(refused)?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(refused());
    }
    addresses(
        host.trim_matches(['[', ']']),
        parsed.port_or_known_default().unwrap_or(443),
    )
    .await?;
    Ok(parsed)
}

struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found = addresses(name.as_str(), 0).await?;
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// The one client for links from outside.
pub fn client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent("tapes-podcast/1.0 (+https://github.com/ego-alt/tapes)")
            .dns_resolver(Arc::new(PublicOnly))
            .connect_timeout(Duration::from_secs(30))
            .build()
            .expect("the HTTP client")
    })
}

/// Up to `limit` bytes of a link that leads outside, through redirects that do.
pub async fn fetch(url: &str, timeout: Duration, limit: usize) -> anyhow::Result<(Vec<u8>, String)> {
    let mut resp = client()
        .get(check(url).await?)
        .timeout(timeout)
        .send()
        .await?
        .error_for_status()?;
    let kind = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() >= limit {
            body.truncate(limit);
            break;
        }
    }
    Ok((body, kind))
}

const INSIDE: &[u8] = b"HTTP/1.1 403 Inside the home network\r\nConnection: close\r\n\r\n";
const UNREACHABLE: &[u8] = b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\n\r\n";
const BAD: &[u8] = b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n";
const IDLE: Duration = Duration::from_secs(900);

/// This process's forward proxy, started on first use, for yt-dlp's --proxy.
pub async fn proxy_url() -> anyhow::Result<String> {
    static URL: OnceCell<String> = OnceCell::const_new();
    URL.get_or_try_init(|| async {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(IDLE * 8, proxied(client)).await;
                });
            }
        });
        Ok(url)
    })
    .await
    .cloned()
}

/// A connection to one of the host's checked addresses, never looked up again.
async fn open(client: &mut TcpStream, host: &str, port: u16) -> Option<TcpStream> {
    let Ok(found) = addresses(host, port).await else {
        let _ = client.write_all(INSIDE).await;
        return None;
    };
    for addr in found {
        if let Ok(Ok(s)) = tokio::time::timeout(Duration::from_secs(30), TcpStream::connect(addr)).await {
            return Some(s);
        }
    }
    let _ = client.write_all(UNREACHABLE).await;
    None
}

/// One proxied connection: CONNECT tunnels https, an absolute-form request carries http.
async fn proxied(mut client: TcpStream) -> std::io::Result<()> {
    let mut head = Vec::new();
    let mut buf = [0u8; 4096];
    let end = loop {
        let n = client.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        head.extend_from_slice(&buf[..n]);
        if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if head.len() > 65536 {
            return Ok(());
        }
    };
    let rest = head.split_off(end + 4);
    let text = String::from_utf8_lossy(&head).into_owned();
    let (line, headers) = text.split_once("\r\n").unwrap_or((&text, ""));
    let headers = headers.trim_end_matches("\r\n");
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let (method, target) = (parts[0], parts[1]);
    let mut upstream = if method == "CONNECT" {
        let (host, port) = match target.rsplit_once(':') {
            Some((h, p)) => (h.trim_matches(['[', ']']), p.parse().unwrap_or(443)),
            None => (target, 443),
        };
        let Some(mut up) = open(&mut client, host, port).await else {
            return Ok(());
        };
        client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await?;
        up.write_all(&rest).await?;
        up
    } else {
        let Some(url) = reqwest::Url::parse(target)
            .ok()
            .filter(|u| matches!(u.scheme(), "http" | "https"))
        else {
            return client.write_all(BAD).await;
        };
        let Some(host) = url.host_str().map(|h| h.trim_matches(['[', ']']).to_string()) else {
            return client.write_all(BAD).await;
        };
        let Some(mut up) = open(&mut client, &host, url.port_or_known_default().unwrap_or(80)).await else {
            return Ok(());
        };
        let path = match url.query() {
            Some(q) => format!("{}?{q}", url.path()),
            None => url.path().to_string(),
        };
        up.write_all(format!("{method} {path} HTTP/1.1\r\n{headers}\r\n\r\n").as_bytes())
            .await?;
        up.write_all(&rest).await?;
        up
    };
    tokio::io::copy_bidirectional(&mut client, &mut upstream)
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_addresses() {
        for inside in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.8.1",
            "172.20.0.5",
            "100.100.1.1",
            "169.254.1.1",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!public(inside.parse().unwrap()), "{inside}");
        }
        for outside in ["8.8.8.8", "1.1.1.1", "2606:4700::1111", "::ffff:8.8.8.8"] {
            assert!(public(outside.parse().unwrap()), "{outside}");
        }
    }
}
