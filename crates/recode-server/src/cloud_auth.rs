//! Remote Tailscale/HTTPS access policy and persistent 0600 bearer tokens for cloud mode.
//!
//! Local `recode dashboard` remains strictly loopback-only with an ephemeral per-session token.
//! Cloud mode (`recode cloud serve` or explicit `RECODE_ALLOWED_ORIGINS` / `RECODE_TOKEN_FILE`)
//! permits explicitly named HTTPS origins (such as a Tailscale `*.ts.net` MagicDNS hostname) while
//! still enforcing strict Host/Origin matching and constant-time Bearer authentication.

use crate::DashboardError;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

/// Optional cloud binding settings passed by `recode cloud serve`.
#[derive(Clone, Debug, Default)]
pub struct CloudBindOptions {
    /// Override listen IP (defaults to `127.0.0.1`, ideal behind `tailscale serve`).
    pub bind_addr: Option<IpAddr>,
    /// Explicitly permitted remote browser origins (for example `https://box.tail.ts.net`).
    pub allowed_origins: Vec<String>,
    /// Persistent `0600` bearer token file so phone bookmarks / PWAs survive service restarts.
    pub token_file: Option<PathBuf>,
    /// Force `recode-bots` controller on even when `RECODE_BOTS` is unset.
    pub force_bots: bool,
    /// Keep settings, Bots and Walk Away data under this folder, as `RECODE_HOME` does, instead
    /// of the person's own folders. `None` reads the environment.
    pub recode_home: Option<PathBuf>,
    /// The person's home folder. `None` reads the environment. For tests.
    pub home: Option<PathBuf>,
    /// Turn the labs features on or off for this run, whatever choice is saved (`RECODE_LABS`).
    /// `None` uses the saved choice, which starts as off. See `labs.rs`.
    pub labs: Option<bool>,
}

impl CloudBindOptions {
    /// Populate cloud options from environment variables (`RECODE_ALLOWED_ORIGINS`,
    /// `RECODE_TOKEN_FILE`, `RECODE_BIND_ADDR`) when present.
    pub fn from_env() -> Self {
        let allowed_origins = std::env::var("RECODE_ALLOWED_ORIGINS")
            .ok()
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let token_file = std::env::var_os("RECODE_TOKEN_FILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let bind_addr = std::env::var("RECODE_BIND_ADDR")
            .ok()
            .and_then(|s| s.trim().parse::<IpAddr>().ok());
        Self {
            bind_addr,
            allowed_origins,
            token_file,
            force_bots: false,
            recode_home: None,
            home: None,
            labs: labs_asked_for(),
        }
    }
}

/// What `RECODE_LABS` asks for in this process.
pub fn labs_asked_for() -> Option<bool> {
    labs_choice(std::env::var("RECODE_LABS").ok().as_deref())
}

/// What `RECODE_LABS` asks for: `1`, `true` or `on` turns labs on for this run, `0`, `false` or
/// `off` turns it off, and anything else leaves the saved choice in charge.
pub(crate) fn labs_choice(value: Option<&str>) -> Option<bool> {
    match value?.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" => Some(true),
        "0" | "false" | "off" => Some(false),
        _ => None,
    }
}

/// Compare two secrets without stopping at the first different byte.
pub(crate) fn secret_eq(candidate: &str, secret: &str) -> bool {
    let (a, b) = (candidate.as_bytes(), secret.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0_u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// Validated Host and Origin allowlist held in `Shared`, and the labs choice for this run.
#[derive(Clone, Debug, Default)]
pub(crate) struct CloudAccess {
    pub(crate) allowed_origins: Vec<String>,
    pub(crate) allowed_hosts: Vec<String>,
    /// `Some` when labs was set on or off for this run; `None` uses the saved choice.
    pub(crate) labs_for_this_run: Option<bool>,
}

impl CloudAccess {
    /// The access the in-crate tests run with: no remote origins, labs on, so the tests of the
    /// labs features run. Tests of the switch itself set the field.
    #[cfg(test)]
    pub(crate) fn for_tests_with_labs_on() -> Self {
        Self {
            labs_for_this_run: Some(true),
            ..Self::default()
        }
    }

    pub(crate) fn from_origins(origins: &[String]) -> Result<Self, String> {
        let mut allowed_origins = Vec::with_capacity(origins.len());
        let mut allowed_hosts = Vec::with_capacity(origins.len());
        for raw in origins {
            let (origin, host) = validate_allowed_origin(raw)?;
            if !allowed_origins.contains(&origin) {
                allowed_origins.push(origin);
            }
            if !allowed_hosts.contains(&host) {
                allowed_hosts.push(host);
            }
        }
        Ok(Self {
            allowed_origins,
            allowed_hosts,
            labs_for_this_run: None,
        })
    }

    pub(crate) fn host_allowed(&self, default_host: &str, candidate: &str) -> bool {
        candidate == default_host
            || self
                .allowed_hosts
                .iter()
                .any(|h| h.eq_ignore_ascii_case(candidate))
    }

    pub(crate) fn origin_allowed(&self, default_origin: &str, candidate: &str) -> bool {
        candidate == default_origin
            || self
                .allowed_origins
                .iter()
                .any(|o| o.eq_ignore_ascii_case(candidate))
    }

    /// WebSocket `connect-src` tokens for CSP: always permits local `ws://{default_host}`, plus
    /// `wss://` (or `ws://` for explicit loopback `http://`) for every configured remote origin.
    pub(crate) fn connect_src_tokens(&self, default_host: &str) -> String {
        let mut tokens = vec![format!("ws://{default_host}")];
        for origin in &self.allowed_origins {
            let ws_origin = if let Some(rest) = origin.strip_prefix("https://") {
                format!("wss://{rest}")
            } else if let Some(rest) = origin.strip_prefix("http://") {
                format!("ws://{rest}")
            } else {
                continue;
            };
            if !tokens.contains(&ws_origin) {
                tokens.push(ws_origin);
            }
        }
        tokens.join(" ")
    }

    /// Primary public/Tailscale origin if configured, otherwise the local loopback origin.
    pub(crate) fn primary_origin<'a>(&'a self, default_origin: &'a str) -> &'a str {
        self.allowed_origins
            .first()
            .map(String::as_str)
            .unwrap_or(default_origin)
    }
}

/// Validate one allowed browser origin and return `(normalized_origin, host_header)`.
///
/// Requires `https://` for any non-loopback host and refuses wildcards, credentials, paths, or
/// query strings.
pub fn validate_allowed_origin(raw: &str) -> Result<(String, String), String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.len() > 256 || trimmed.chars().any(char::is_whitespace) {
        return Err(format!("invalid allowed origin `{raw}`"));
    }
    let (scheme, rest) = trimmed
        .split_once("://")
        .ok_or_else(|| format!("allowed origin `{raw}` must include scheme (https://...)"))?;
    let scheme_lc = scheme.to_ascii_lowercase();
    if rest.is_empty()
        || rest.contains('/')
        || rest.contains('?')
        || rest.contains('#')
        || rest.contains('@')
        || rest.contains('*')
    {
        return Err(format!(
            "allowed origin `{raw}` must be scheme://host[:port] with no path, credentials, or wildcards"
        ));
    }
    let host_only = rest.split(':').next().unwrap_or("");
    let is_loopback = host_only.eq_ignore_ascii_case("localhost") || host_only == "127.0.0.1";
    match scheme_lc.as_str() {
        "https" => {}
        "http" if is_loopback => {}
        _ => {
            return Err(format!(
                "allowed origin `{raw}` must use https:// (http:// is allowed only for loopback)"
            ));
        }
    }
    let host_lc = rest.to_ascii_lowercase();
    Ok((format!("{scheme_lc}://{host_lc}"), host_lc))
}

/// Load a persistent 256-bit hex bearer token from `path`, creating it (`0600`) on first boot.
pub fn load_or_create_token(path: &Path) -> Result<String, DashboardError> {
    if path.is_file() {
        let existing = std::fs::read_to_string(path).map_err(DashboardError::Listener)?;
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".recode-relaunch-token"))
        {
            let _ = std::fs::remove_file(path);
        }
        let token = existing.trim();
        if token.len() >= 32 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(token.to_owned());
        }
        return Err(DashboardError::Bots(format!(
            "token file `{}` does not contain a valid hex token",
            path.display()
        )));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(DashboardError::Listener)?;
    }
    let mut secret = [0_u8; 32];
    getrandom::fill(&mut secret).map_err(|_| DashboardError::Random)?;
    let token = hex::encode(secret);
    write_private_file(path, &format!("{token}\n")).map_err(DashboardError::Listener)?;
    Ok(token)
}

/// Prepared listener, bearer token, host/origin strings, and remote allowlist.
pub(crate) struct BoundEndpoint {
    pub(crate) listener: tokio::net::TcpListener,
    pub(crate) token: String,
    pub(crate) host: String,
    pub(crate) origin: String,
    pub(crate) access: CloudAccess,
}

/// Bind TCP listener (loopback unless explicitly overridden), load/create bearer token, and
/// validate explicit remote HTTPS origins.
pub(crate) async fn bind_endpoint(
    port: u16,
    opts: &CloudBindOptions,
) -> Result<BoundEndpoint, DashboardError> {
    let ip = opts
        .bind_addr
        .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    let listener = tokio::net::TcpListener::bind((ip, port))
        .await
        .map_err(DashboardError::Listener)?;
    let address = listener.local_addr().map_err(DashboardError::Listener)?;
    let token = match &opts.token_file {
        Some(path) => load_or_create_token(path)?,
        None => {
            let mut secret = [0_u8; 32];
            getrandom::fill(&mut secret).map_err(|_| DashboardError::Random)?;
            hex::encode(secret)
        }
    };
    let mut access =
        CloudAccess::from_origins(&opts.allowed_origins).map_err(DashboardError::Bots)?;
    access.labs_for_this_run = opts.labs;
    let host = format!("127.0.0.1:{}", address.port());
    let origin = format!("http://{host}");
    Ok(BoundEndpoint {
        listener,
        token,
        host,
        origin,
        access,
    })
}

fn write_private_file(path: &Path, content: &str) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(content.as_bytes())?;
        f.sync_all()
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_tailscale_https_and_rejects_unsafe_origins() {
        let (origin, host) = validate_allowed_origin("https://CloudBox.tail123.ts.net/").unwrap();
        assert_eq!(origin, "https://cloudbox.tail123.ts.net");
        assert_eq!(host, "cloudbox.tail123.ts.net");

        assert!(validate_allowed_origin("http://cloudbox.tail123.ts.net").is_err());
        assert!(validate_allowed_origin("https://*.ts.net").is_err());
        assert!(validate_allowed_origin("https://box.ts.net/path").is_err());
        assert!(validate_allowed_origin("http://127.0.0.1:7842").is_ok());
    }

    #[test]
    fn access_list_matches_explicit_origins_only() {
        let access = CloudAccess::from_origins(&["https://box.tail123.ts.net".into()]).unwrap();
        assert!(access.host_allowed("127.0.0.1:7842", "127.0.0.1:7842"));
        assert!(access.host_allowed("127.0.0.1:7842", "box.tail123.ts.net"));
        assert!(!access.host_allowed("127.0.0.1:7842", "evil.example.com"));
        assert!(access.origin_allowed("http://127.0.0.1:7842", "https://box.tail123.ts.net"));
        assert!(!access.origin_allowed("http://127.0.0.1:7842", "https://evil.example.com"));
    }

    #[test]
    fn persistent_token_reuses_same_secret_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cloud.token");
        let a = load_or_create_token(&path).unwrap();
        let b = load_or_create_token(&path).unwrap();
        assert_eq!(a.len(), 64);
        assert_eq!(a, b);
    }

    #[test]
    fn connect_src_tokens_add_wss_for_https_origins_only() {
        let local = CloudAccess::default();
        assert_eq!(
            local.connect_src_tokens("127.0.0.1:7842"),
            "ws://127.0.0.1:7842"
        );

        let cloud = CloudAccess::from_origins(&["https://box.tail123.ts.net".into()]).unwrap();
        assert_eq!(
            cloud.connect_src_tokens("127.0.0.1:7842"),
            "ws://127.0.0.1:7842 wss://box.tail123.ts.net"
        );
    }
}
