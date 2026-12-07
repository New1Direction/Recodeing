//! Portals: an authenticated reverse proxy from one host port to services
//! inside sandboxed orbs.
//!
//! Routing (first match):
//!   * Host header  `<service>--<orb>.<anything>`  (e.g. web--demo.localhost:7600)
//!   * Path prefix  `/orbs/<orb>/<service>/...`    (prefix stripped; X-Forwarded-Prefix set)
//!
//! Auth: the orb's portal token, given once as `?orb_token=` (answered with a
//! redirect that sets an HttpOnly cookie) or as `Authorization: Bearer`. The
//! token never reaches the service: the cookie and header are stripped.
//!
//! A request to a Suspended or Stopped orb wakes it first, like opening an
//! Amp portal ensures its service.
use crate::host::{Host, OrbRec};
use crate::util::now_ms;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_HEAD: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub orb: String,
    pub service: String,
    /// Path to send upstream.
    pub path: String,
    /// Stripped prefix (path routing only).
    pub prefix: Option<String>,
}

/// Pure routing decision from the Host header and request target.
pub fn route(host_header: &str, target: &str) -> Option<Route> {
    let host = host_header.split(':').next().unwrap_or("");
    let first = host.split('.').next().unwrap_or("");
    if let Some((service, orb)) = first.split_once("--")
        && !service.is_empty()
        && !orb.is_empty()
    {
        return Some(Route {
            orb: orb.into(),
            service: service.into(),
            path: target.into(),
            prefix: None,
        });
    }
    let rest = target.strip_prefix("/orbs/")?;
    let mut it = rest.splitn(3, '/');
    let orb = it.next().filter(|s| !s.is_empty())?;
    let service = it.next().filter(|s| !s.is_empty())?.split('?').next()?;
    let tail = it.next().unwrap_or("");
    let query = target
        .split_once('?')
        .map(|(_, q)| format!("?{q}"))
        .unwrap_or_default();
    let path = if tail.is_empty() {
        if query.is_empty() {
            "/".to_string()
        } else {
            format!("/{query}")
        }
    } else {
        format!("/{tail}")
    };
    Some(Route {
        orb: orb.into(),
        service: service.into(),
        path,
        prefix: Some(format!("/orbs/{orb}/{service}")),
    })
}

fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

struct Head {
    method: String,
    target: String,
    version: String,
    headers: Vec<(String, String)>,
}

impl Head {
    fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn parse_head(buf: &[u8]) -> Option<Head> {
    let text = std::str::from_utf8(buf).ok()?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, target, version) = (
        first.next()?.to_string(),
        first.next()?.to_string(),
        first.next()?.to_string(),
    );
    let mut headers = vec![];
    for l in lines {
        if l.is_empty() {
            break;
        }
        let (k, v) = l.split_once(':')?;
        headers.push((k.trim().to_string(), v.trim().to_string()));
    }
    Some(Head {
        method,
        target,
        version,
        headers,
    })
}

fn respond(s: &mut TcpStream, code: u16, reason: &str, extra: &[(&str, String)], body: &str) {
    let mut out = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    out.push_str(body);
    let _ = s.write_all(out.as_bytes());
}

fn cookie_name(orb: &str) -> String {
    format!("orb_portal_{}", orb.replace('-', "_"))
}

/// Removes `orb_token=` from a request target; returns (clean target, token).
fn take_token(target: &str) -> (String, Option<String>) {
    let Some((path, q)) = target.split_once('?') else {
        return (target.into(), None);
    };
    let mut token = None;
    let kept: Vec<&str> = q
        .split('&')
        .filter(|kv| match kv.strip_prefix("orb_token=") {
            Some(t) => {
                token = Some(t.to_string());
                false
            }
            None => true,
        })
        .collect();
    let clean = if kept.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", kept.join("&"))
    };
    (clean, token)
}

pub struct Portal {
    home: PathBuf,
    ip_cache: Mutex<HashMap<String, (String, i64)>>,
    wake_lock: Mutex<()>,
}

impl Portal {
    pub fn new(home: PathBuf) -> Arc<Self> {
        Arc::new(Portal {
            home,
            ip_cache: Mutex::new(HashMap::new()),
            wake_lock: Mutex::new(()),
        })
    }

    pub fn serve(self: Arc<Self>, bind: &str) -> Result<()> {
        let listener = TcpListener::bind(bind).with_context(|| format!("bind {bind}"))?;
        eprintln!("orbd portal listening on http://{}", listener.local_addr()?);
        crate::util::exit_when_home_gone(&self.home);
        for conn in listener.incoming() {
            let Ok(conn) = conn else { continue };
            let me = self.clone();
            std::thread::spawn(move || {
                if let Err(e) = me.handle(conn) {
                    eprintln!("orbd portal: {e:#}");
                }
            });
        }
        Ok(())
    }

    fn upstream(&self, host: &Host, r: &OrbRec, service: &str) -> Result<(String, u16)> {
        // Dynamic (agent-registered) services live in host.db; fall back to
        // the orb's declared services for its own orb.db services.
        let port: u16 = match crate::orbservices::port_of(host, &r.name, service)? {
            Some(p) => p,
            None => {
                let conn = host.orb_db(r)?;
                let port: Option<i64> = conn
                    .query_row(
                        "SELECT port FROM services WHERE name = ?1",
                        [service],
                        |row| row.get(0),
                    )
                    .ok()
                    .flatten();
                port.with_context(|| format!("orb {} has no service {service}", r.name))? as u16
            }
        };
        let mut cache = self.ip_cache.lock().unwrap();
        if let Some((ip, at)) = cache.get(&r.name)
            && now_ms() - at < 5_000
        {
            return Ok((ip.clone(), port));
        }
        let ip = host.orb_ip(r)?;
        cache.insert(r.name.clone(), (ip.clone(), now_ms()));
        Ok((ip, port))
    }

    fn handle(&self, mut client: TcpStream) -> Result<()> {
        client.set_read_timeout(Some(Duration::from_secs(30)))?;
        let mut buf = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        let head_end = loop {
            let n = client.read(&mut chunk)?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            if buf.len() > MAX_HEAD {
                respond(
                    &mut client,
                    431,
                    "Request Header Fields Too Large",
                    &[],
                    "header too large\n",
                );
                return Ok(());
            }
        };
        let Some(head) = parse_head(&buf[..head_end]) else {
            respond(&mut client, 400, "Bad Request", &[], "bad request\n");
            return Ok(());
        };
        let host_header = head.get("Host").unwrap_or("").to_string();
        let Some(route) = route(&host_header, &head.target) else {
            respond(
                &mut client,
                404,
                "Not Found",
                &[],
                "no orb portal route; use <service>--<orb>.<host> or /orbs/<orb>/<service>/\n",
            );
            return Ok(());
        };
        let host = Host::open(&self.home)?;
        let Some(rec) = host.get(&route.orb)? else {
            respond(
                &mut client,
                404,
                "Not Found",
                &[],
                &format!("no orb named {}\n", route.orb),
            );
            return Ok(());
        };

        // --- authentication
        let (clean_path, query_token) = take_token(&route.path);
        let cname = cookie_name(&rec.name);
        let cookie_token = head.get("Cookie").and_then(|c| {
            c.split(';')
                .map(str::trim)
                .find_map(|kv| kv.strip_prefix(&format!("{cname}=")).map(str::to_string))
        });
        let bearer = head
            .get("Authorization")
            .and_then(|a| a.strip_prefix("Bearer "))
            .map(str::to_string);
        if let Some(t) = &query_token
            && ct_eq(t, &rec.portal_token)
        {
            let (clean_target, _) = take_token(&head.target);
            let cookie_path = route.prefix.clone().unwrap_or_else(|| "/".into());
            respond(
                &mut client,
                302,
                "Found",
                &[
                    ("Location", clean_target),
                    (
                        "Set-Cookie",
                        format!("{cname}={t}; Path={cookie_path}; HttpOnly; SameSite=Lax"),
                    ),
                ],
                "authenticated\n",
            );
            return Ok(());
        }
        let authed = [cookie_token.as_deref(), bearer.as_deref()]
            .iter()
            .flatten()
            .any(|t| ct_eq(t, &rec.portal_token));
        if !authed {
            respond(
                &mut client,
                401,
                "Unauthorized",
                &[("WWW-Authenticate", "Bearer realm=\"orbd portal\"".into())],
                &format!(
                    "portal for orb {} requires its token (orbd host portal-url {} {})\n",
                    rec.name, rec.name, route.service
                ),
            );
            return Ok(());
        }

        // --- wake on access
        let mut woke = false;
        let rec = if rec.state == "Suspended" || rec.state == "Stopped" {
            woke = true;
            let _g = self.wake_lock.lock().unwrap();
            let fresh = host.must(&rec.name)?;
            if fresh.state != "Running" {
                eprintln!(
                    "orbd portal: waking orb {} ({}) for a portal request",
                    fresh.name, fresh.state
                );
                if let Err(e) = host.wake(&fresh.name) {
                    respond(
                        &mut client,
                        503,
                        "Service Unavailable",
                        &[],
                        &format!("orb {} could not wake: {e:#}\n", fresh.name),
                    );
                    return Ok(());
                }
                self.ip_cache.lock().unwrap().remove(&fresh.name);
            }
            host.must(&rec.name)?
        } else {
            rec
        };
        if rec.state != "Running" {
            respond(
                &mut client,
                503,
                "Service Unavailable",
                &[],
                &format!("orb {} is {}\n", rec.name, rec.state),
            );
            return Ok(());
        }
        let (ip, port) = match self.upstream(&host, &rec, &route.service) {
            Ok(u) => u,
            Err(e) => {
                respond(&mut client, 502, "Bad Gateway", &[], &format!("{e:#}\n"));
                return Ok(());
            }
        };
        let addr = format!("{ip}:{port}").parse()?;
        // Right after a wake, services are still being (re)started by
        // reconcile: give them a bounded grace period instead of a 502.
        let grace = Instant::now()
            + if woke {
                Duration::from_secs(30)
            } else {
                Duration::ZERO
            };
        let connected = loop {
            match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
                Err(_) if Instant::now() < grace => std::thread::sleep(Duration::from_millis(250)),
                r => break r,
            }
        };
        let mut up = match connected {
            Ok(s) => s,
            Err(e) => {
                respond(
                    &mut client,
                    502,
                    "Bad Gateway",
                    &[],
                    &format!(
                        "service {} in orb {} is not accepting connections: {e}\n",
                        route.service, rec.name
                    ),
                );
                return Ok(());
            }
        };

        // --- rewrite request head
        let upgrade = head.get("Upgrade").is_some();
        let mut out = format!("{} {} {}\r\n", head.method, clean_path, head.version);
        for (k, v) in &head.headers {
            let lk = k.to_ascii_lowercase();
            if lk == "authorization"
                && bearer
                    .as_deref()
                    .is_some_and(|b| ct_eq(b, &rec.portal_token))
            {
                continue;
            }
            if lk == "cookie" {
                let rest: Vec<&str> = v
                    .split(';')
                    .map(str::trim)
                    .filter(|kv| !kv.starts_with(&format!("{cname}=")))
                    .collect();
                if !rest.is_empty() {
                    out.push_str(&format!("Cookie: {}\r\n", rest.join("; ")));
                }
                continue;
            }
            if lk == "connection" && !upgrade {
                continue;
            }
            if lk == "host" {
                out.push_str(&format!("Host: {ip}:{port}\r\n"));
                continue;
            }
            out.push_str(&format!("{k}: {v}\r\n"));
        }
        if !upgrade {
            // One request per upstream connection: every request is routed and
            // authenticated on its own.
            out.push_str("Connection: close\r\n");
        }
        let peer = client
            .peer_addr()
            .map(|a| a.ip().to_string())
            .unwrap_or_default();
        out.push_str(&format!("X-Forwarded-For: {peer}\r\nX-Forwarded-Host: {host_header}\r\nX-Forwarded-Proto: http\r\n"));
        if let Some(p) = &route.prefix {
            out.push_str(&format!("X-Forwarded-Prefix: {p}\r\n"));
        }
        out.push_str("\r\n");
        up.write_all(out.as_bytes())?;
        up.write_all(&buf[head_end..])?;

        // --- pipe both ways
        client.set_read_timeout(None)?;
        let mut c2 = client.try_clone()?;
        let mut u2 = up.try_clone()?;
        let t = std::thread::spawn(move || {
            let _ = std::io::copy(&mut c2, &mut u2);
            let _ = u2.shutdown(Shutdown::Write);
        });
        let _ = std::io::copy(&mut up, &mut client);
        let _ = client.shutdown(Shutdown::Write);
        let _ = client.shutdown(Shutdown::Both);
        let _ = t.join();
        Ok(())
    }
}

pub fn portal_urls(rec: &OrbRec, service: &str, base: &str) -> Result<(String, String)> {
    let base = base.trim_end_matches('/');
    let Some((scheme, hostport)) = base.split_once("://") else {
        bail!("base must be like http://localhost:7600")
    };
    let (h, port) = match hostport.split_once(':') {
        Some((h, p)) => (h, format!(":{p}")),
        None => (hostport, String::new()),
    };
    let host_style = format!(
        "{scheme}://{service}--{}.{h}{port}/?orb_token={}",
        rec.name, rec.portal_token
    );
    let path_style = format!(
        "{base}/orbs/{}/{service}/?orb_token={}",
        rec.name, rec.portal_token
    );
    Ok((host_style, path_style))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_by_host_then_path() {
        let r = route("web--demo.localhost:7600", "/a/b?x=1").unwrap();
        assert_eq!(
            (
                r.orb.as_str(),
                r.service.as_str(),
                r.path.as_str(),
                r.prefix
            ),
            ("demo", "web", "/a/b?x=1", None)
        );
        let r = route("127.0.0.1:7600", "/orbs/demo/web/a/b?x=1").unwrap();
        assert_eq!(
            (r.orb.as_str(), r.service.as_str(), r.path.as_str()),
            ("demo", "web", "/a/b?x=1")
        );
        assert_eq!(r.prefix.as_deref(), Some("/orbs/demo/web"));
        let r = route("x", "/orbs/demo/web?orb_token=t").unwrap();
        assert_eq!(
            (r.service.as_str(), r.path.as_str()),
            ("web", "/?orb_token=t")
        );
        assert_eq!(route("x", "/orbs/demo/web").unwrap().path, "/");
        assert!(route("localhost:7600", "/").is_none());
        assert!(route("localhost", "/orbs/demo").is_none());
        assert!(route("--demo.localhost", "/").is_none());
    }

    #[test]
    fn token_is_removed_from_target() {
        assert_eq!(
            take_token("/a?orb_token=s3&x=1"),
            ("/a?x=1".into(), Some("s3".into()))
        );
        assert_eq!(
            take_token("/a?orb_token=s3"),
            ("/a".into(), Some("s3".into()))
        );
        assert_eq!(take_token("/a?x=1"), ("/a?x=1".into(), None));
        assert!(ct_eq("abc", "abc") && !ct_eq("abc", "abd") && !ct_eq("abc", "ab"));
    }
}
