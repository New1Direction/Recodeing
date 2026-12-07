//! Loopback-only workbench. Operator commands require explicit control mode.
#[path = "workbench/control.rs"]
mod control;
#[path = "workbench/install.rs"]
pub(crate) mod install;
#[path = "workbench/setup.rs"]
pub(crate) mod setup;
use crate::inspection::Inspector;
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub fn serve(home: &Path, bind: &str, control: bool) -> Result<()> {
    serve_inner(home, bind, control, false, false)
}

/// Local desktop entry: initialize the host and exchange a short-lived,
/// single-use launch code instead of asking the user to copy an operator token.
pub fn app(home: &Path, bind: &str, open_browser: bool) -> Result<()> {
    let requested: SocketAddr = bind
        .parse()
        .context("bind must be a numeric loopback IP and port")?;
    if !requested.ip().is_loopback() {
        bail!("workbench must bind to loopback");
    }
    if crate::procs::flock_held(&home.join("workbench.lock"))? {
        let address: SocketAddr = std::fs::read_to_string(home.join("workbench.address"))?
            .trim()
            .parse()?;
        if !address.ip().is_loopback() {
            bail!("invalid local workbench address");
        }
        let token = std::fs::read_to_string(home.join("workbench.token"))?;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(3)))
            .build()
            .into();
        let mut response = agent
            .post(format!("http://{address}/api/v1/launch"))
            .header("Origin", format!("http://{address}"))
            .header("Authorization", format!("Bearer {token}"))
            .send_json(json!({}))
            .map_err(|_| {
                anyhow::anyhow!(
                    "Could not reopen the existing workbench; it must have operator access"
                )
            })?;
        let value: serde_json::Value = response.body_mut().read_json()?;
        let code = value["code"].as_str().context("Invalid launch response")?;
        if open_browser {
            open_local_browser(address, code)?;
        }
        return Ok(());
    }
    serve_inner(home, bind, true, true, open_browser)
}

fn open_local_browser(address: SocketAddr, code: &str) -> Result<()> {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(not(target_os = "macos"))]
    let cmd = "xdg-open";
    let mut opener = std::process::Command::new(cmd)
        .arg(format!("http://{address}/#connect={code}"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("a desktop browser is required to open ImOrb")?;
    std::thread::spawn(move || {
        let _ = opener.wait();
    });
    Ok(())
}

fn serve_inner(
    home: &Path,
    bind: &str,
    control: bool,
    launch: bool,
    open_browser: bool,
) -> Result<()> {
    let bind: SocketAddr = bind
        .parse()
        .context("bind must be a numeric loopback IP and port")?;
    if !bind.ip().is_loopback() {
        bail!("workbench must bind to loopback; use an SSH tunnel for remote access");
    }
    if launch {
        crate::host::Host::open(home)?;
    }
    Inspector::open(home)?.runs(1)?;
    let _lock = crate::procs::try_flock(&home.join("workbench.lock"))?
        .context("workbench already running for this home")?;
    if control {
        crate::host::Host::open(home)?;
        setup::recover_jobs(home)?;
        install::recover(home)?;
    }
    let listener = TcpListener::bind(bind)?;
    let address = listener.local_addr()?;
    crate::util::atomic_write(
        &home.join("workbench.address"),
        address.to_string().as_bytes(),
    )?;
    let token = format!("{}{}", crate::util::nonce(), crate::util::nonce());
    let token_file = home.join("workbench.token");
    // Private from creation, including before publication and under a loose umask.
    use std::os::unix::fs::OpenOptionsExt;
    let temporary = home.join(format!(".workbench-token-{}", crate::util::nonce()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(token.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&temporary, &token_file)?;
    eprintln!("ImOrb workbench listening on http://{address}");
    eprintln!(
        "{} access token: {} (rotates on restart; do not share)",
        if control { "Operator" } else { "Read-only" },
        token_file.display()
    );
    let launch_code = launch.then(|| (crate::util::nonce(), crate::util::now_ms() + 60_000));
    if let Some((code, _)) = &launch_code {
        let temporary = home.join(format!(".workbench-connect-{}", crate::util::nonce()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(code.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&temporary, home.join("workbench.connect"))?;
        if open_browser {
            open_local_browser(address, code)?;
        }
    }
    let launch_code = Arc::new(Mutex::new(launch_code));
    crate::util::exit_when_home_gone(home);
    let (send, receive) = mpsc::sync_channel::<TcpStream>(16);
    let receive = Arc::new(Mutex::new(receive));
    for _ in 0..4 {
        let (receive, home, token, launch_code) = (
            receive.clone(),
            home.to_path_buf(),
            token.clone(),
            launch_code.clone(),
        );
        std::thread::spawn(move || {
            loop {
                let client = receive.lock().unwrap().recv();
                let Ok(client) = client else { break };
                // Never log request headers, token, artifact contents or SQL errors.
                let _ = handle(client, &home, address, &token, control, &launch_code);
            }
        });
    }
    for client in listener.incoming() {
        let Ok(client) = client else { continue };
        client.set_read_timeout(Some(Duration::from_secs(2)))?;
        client.set_write_timeout(Some(Duration::from_secs(2)))?;
        if let Err(mpsc::TrySendError::Full(mut client)) = send.try_send(client) {
            let _ = reply(
                &mut client,
                503,
                "text/plain",
                b"Workbench busy; reconnect later",
            );
        }
    }
    Ok(())
}

fn reply(client: &mut TcpStream, status: u16, mime: &str, body: &[u8]) -> Result<()> {
    write!(
        client,
        "HTTP/1.1 {status} Response\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'\r\n\r\n",
        body.len()
    )?;
    client.write_all(body)?;
    if status >= 400 {
        // Send the response/FIN before draining a rejected upload. Closing with
        // unread bytes sends RST, which can hide even a fully written HTTP error.
        // Neither a stalled sender nor an unbounded body may monopolize a worker.
        client.shutdown(Shutdown::Write)?;
        let until = Instant::now() + Duration::from_millis(100);
        let mut remaining = 1024 * 1024;
        let mut buffer = [0; 4096];
        while remaining > 0 && Instant::now() < until {
            client.set_read_timeout(Some(
                until
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(1)),
            ))?;
            let limit = remaining.min(buffer.len());
            match client.read(&mut buffer[..limit]) {
                Ok(0) | Err(_) => break,
                Ok(n) => remaining -= n,
            }
        }
    }
    Ok(())
}

fn handle(
    mut client: TcpStream,
    home: &Path,
    address: SocketAddr,
    token: &str,
    control: bool,
    launch_code: &Mutex<Option<(String, i64)>>,
) -> Result<()> {
    let mut head = vec![];
    let mut chunk = [0; 1024];
    let header_end = loop {
        let n = client.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        head.extend_from_slice(&chunk[..n]);
        if let Some(end) = head.windows(4).position(|w| w == b"\r\n\r\n") {
            break end + 4;
        }
        if head.len() > 16 * 1024 {
            return reply(&mut client, 431, "text/plain", b"Header too large");
        }
    };
    if header_end > 16 * 1024 {
        return reply(&mut client, 431, "text/plain", b"Header too large");
    }
    let Ok(header) = std::str::from_utf8(&head[..header_end]) else {
        return reply(&mut client, 400, "text/plain", b"Invalid request");
    };
    let mut lines = header.split("\r\n");
    let request: Vec<_> = lines.next().unwrap_or("").split(' ').collect();
    if request.len() != 3 || !matches!(request[2], "HTTP/1.0" | "HTTP/1.1") {
        return reply(&mut client, 400, "text/plain", b"Invalid request");
    }
    let mut headers = std::collections::HashMap::new();
    for line in lines.take_while(|line| !line.is_empty()) {
        let Some((key, value)) = line.split_once(':') else {
            return reply(&mut client, 400, "text/plain", b"Invalid header");
        };
        if headers
            .insert(key.to_ascii_lowercase(), value.trim())
            .is_some()
        {
            return reply(&mut client, 400, "text/plain", b"Duplicate header");
        }
    }
    let host = headers.get("host").copied().unwrap_or("");
    if host != address.to_string() && host != format!("localhost:{}", address.port()) {
        return reply(&mut client, 403, "text/plain", b"Untrusted Host");
    }
    if headers
        .get("origin")
        .is_some_and(|origin| *origin != format!("http://{host}"))
        || headers
            .get("sec-fetch-site")
            .is_some_and(|site| *site == "cross-site")
    {
        return reply(
            &mut client,
            403,
            "text/plain",
            b"Cross-origin access refused",
        );
    }
    if request[0] != "GET" && !(control && request[0] == "POST") {
        return reply(
            &mut client,
            405,
            "text/plain",
            b"Method not allowed; operator commands require --control",
        );
    }
    let (path, query) = request[1].split_once('?').unwrap_or((request[1], ""));
    let asset = match path {
        "/" => Some((
            "text/html; charset=utf-8",
            include_str!("workbench/index.html"),
        )),
        "/app.js" => Some((
            "text/javascript; charset=utf-8",
            include_str!("workbench/app.js"),
        )),
        "/client.js" => Some((
            "text/javascript; charset=utf-8",
            include_str!("workbench/client.js"),
        )),
        "/style.css" => Some((
            "text/css; charset=utf-8",
            include_str!("workbench/style.css"),
        )),
        _ => None,
    };
    if let Some((mime, body)) = asset {
        return if request[0] == "GET" {
            reply(&mut client, 200, mime, body.as_bytes())
        } else {
            reply(&mut client, 405, "text/plain", b"GET only")
        };
    }
    let connecting = request[0] == "POST" && path == "/api/v1/connect" && query.is_empty();
    let supplied = headers
        .get("authorization")
        .and_then(|s| s.strip_prefix("Bearer "))
        .unwrap_or("");
    let equal = supplied.len() == token.len()
        && supplied
            .bytes()
            .zip(token.bytes())
            .fold(0u8, |a, (x, y)| a | (x ^ y))
            == 0;
    if !equal && !connecting {
        return reply(
            &mut client,
            401,
            "application/json",
            br#"{"error":"Authentication required"}"#,
        );
    }
    if request[0] == "POST" {
        if ![
            "/api/v1/commands",
            "/api/v1/setup/models",
            "/api/v1/setup/provider",
            "/api/v1/connect",
            "/api/v1/launch",
        ]
        .contains(&path)
            || !query.is_empty()
        {
            return reply(
                &mut client,
                404,
                "application/json",
                br#"{"error":"Not found"}"#,
            );
        }
        if headers.get("origin").copied() != Some(format!("http://{host}").as_str()) {
            return reply(
                &mut client,
                403,
                "application/json",
                br#"{"error":"Same-origin operator request required"}"#,
            );
        }
        let length = headers
            .get("content-length")
            .and_then(|s| s.parse::<usize>().ok());
        if headers.contains_key("transfer-encoding")
            || headers.contains_key("expect")
            || headers
                .get("content-type")
                .and_then(|s| s.split(';').next())
                != Some("application/json")
        {
            return reply(
                &mut client,
                400,
                "application/json",
                br#"{"error":"Use length-delimited application/json"}"#,
            );
        }
        let Some(length) = length.filter(|n| (1..=65536).contains(n)) else {
            return reply(
                &mut client,
                413,
                "application/json",
                br#"{"error":"Command must be between 1 and 65536 bytes"}"#,
            );
        };
        let mut body = head[header_end..].to_vec();
        if body.len() > length {
            return reply(
                &mut client,
                400,
                "application/json",
                br#"{"error":"Unexpected request body bytes"}"#,
            );
        }
        let received = body.len();
        body.resize(length, 0);
        client.read_exact(&mut body[received..])?;
        if path == "/api/v1/launch" {
            let code = crate::util::nonce();
            *launch_code.lock().unwrap() = Some((code.clone(), crate::util::now_ms() + 60_000));
            return reply(
                &mut client,
                200,
                "application/json",
                &serde_json::to_vec(&json!({"code":code}))?,
            );
        }
        if connecting {
            let parsed: serde_json::Value =
                serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
            let mut code = launch_code.lock().unwrap();
            let matches = code.as_ref().is_some_and(|(expected, until)| {
                *until >= crate::util::now_ms() && parsed["code"].as_str() == Some(expected)
            });
            if !matches {
                return reply(
                    &mut client,
                    401,
                    "application/json",
                    br#"{"error":"Launch link expired or was already used. Open ImOrb again."}"#,
                );
            }
            *code = None;
            let _ = std::fs::remove_file(home.join("workbench.connect"));
            return reply(
                &mut client,
                200,
                "application/json",
                &serde_json::to_vec(&json!({"token":token}))?,
            );
        }
        if let Some(action) = path.strip_prefix("/api/v1/setup/") {
            let (status, value) = match setup::provider_request(home, action, &body) {
                Ok(value) => (200, value),
                Err(error) => (409, json!({"error":error.to_string()})),
            };
            return reply(
                &mut client,
                status,
                "application/json",
                &serde_json::to_vec(&value)?,
            );
        }
        let id = headers.get("idempotency-key").copied().unwrap_or("");
        let (status, value) = control::submit(home, id, &body).unwrap_or_else(|_| (503, json!({"error":"Command delivery could not be confirmed; check delivery with the same request ID", "retry_same_id":true})));
        return reply(
            &mut client,
            status,
            "application/json",
            &serde_json::to_vec(&value)?,
        );
    }
    let mut after = 0;
    let mut limit = 100;
    let mut keys = std::collections::HashSet::new();
    for pair in query.split('&').filter(|s| !s.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        if !keys.insert(key) {
            return reply(
                &mut client,
                400,
                "application/json",
                br#"{"error":"Duplicate query parameter"}"#,
            );
        }
        match (key, value.parse::<i64>()) {
            ("after", Ok(n)) if n >= 0 => after = n,
            ("limit", Ok(n)) if (1..=200).contains(&n) => limit = n as usize,
            _ => {
                return reply(
                    &mut client,
                    400,
                    "application/json",
                    br#"{"error":"Use after >= 0 and limit between 1 and 200"}"#,
                );
            }
        }
    }
    let reader = Inspector::open(home)?;
    let result = if path == "/api/v1/config" {
        reader.options().map(|mut value| {
            value["control"] = control.into();
            value
        })
    } else if path == "/api/v1/runs" {
        reader
            .runs(limit)
            .map(|runs| json!({ "runs": runs, "limit": limit }))
    } else if path == "/api/v1/goals" {
        reader.goals().map(|goals| json!({ "goals": goals }))
    } else if let Some(id) = path.strip_prefix("/api/v1/goals/") {
        if id.is_empty()
            || id.len() > 80
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return reply(
                &mut client,
                400,
                "application/json",
                br#"{"error":"Invalid goal id"}"#,
            );
        }
        if !reader.contains_goal(id)? {
            return reply(
                &mut client,
                404,
                "application/json",
                br#"{"error":"Goal not found"}"#,
            );
        }
        reader.goal(id)
    } else if let Some(tail) = path.strip_prefix("/api/v1/runs/") {
        let (id, resource) = tail.split_once('/').unwrap_or((tail, ""));
        // Identifiers, not paths: reject encoded traversal as well as raw separators.
        if id.is_empty()
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return reply(
                &mut client,
                400,
                "application/json",
                br#"{"error":"Invalid run id"}"#,
            );
        }
        if !reader.contains(id)? {
            return reply(
                &mut client,
                404,
                "application/json",
                br#"{"error":"Run not found"}"#,
            );
        }
        match resource {
            "" => reader.run(id),
            "events" => reader
                .events(id, after, limit)
                .and_then(|page| Ok(serde_json::to_value(page)?)),
            "messages" => reader.messages(id, after, limit),
            "evidence" => reader.evidence(id),
            _ => {
                return reply(
                    &mut client,
                    404,
                    "application/json",
                    br#"{"error":"Not found"}"#,
                );
            }
        }
    } else {
        return reply(
            &mut client,
            404,
            "application/json",
            br#"{"error":"Not found"}"#,
        );
    };
    match result {
        Ok(value) => reply(
            &mut client,
            200,
            "application/json; charset=utf-8",
            &serde_json::to_vec(&value)?,
        ),
        Err(_) => reply(
            &mut client,
            500,
            "application/json",
            br#"{"error":"Journal unavailable; no actions taken. Reconnect to retry reading."}"#,
        ),
    }
}
