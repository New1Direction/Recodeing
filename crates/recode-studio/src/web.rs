//! Reading the web for research: one page at a time, and searches through the service the person
//! chose.
//!
//! A page address comes from a model that has read untrusted text, so every hop is checked: only
//! http and https, no credentials in the address, no address on this machine or its network
//! unless the person allows it, redirects followed by hand with the same checks, and a cap on
//! size. The connection goes to the exact address that was checked, so a name cannot change its
//! meaning in between.
//!
//! # Limits
//!
//! Pages that need scripts to show their text come back nearly empty, and PDFs are refused with
//! a message; both are said, not hidden. When a proxy is set up the proxy looks names up, so the
//! address check covers only what this machine can look up itself.

mod search;
mod text;

use recode_core::Coded;
use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;
use url::{Host, Url};

pub use search::{Hit, Search, SearchService};
pub use text::{PageText, page_text};

const MAX_HOPS: usize = 5;
const TIMEOUT: Duration = Duration::from_secs(30);
const AGENT: &str = "Mozilla/5.0 (compatible; recode-fetch)";

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum WebError {
    #[error("this address cannot be used: {0}")]
    Address(String),
    #[error("{0} is on this machine or its network, which web reading may not reach")]
    Private(String),
    #[error("{host} answered {status}")]
    Status { host: String, status: u16 },
    #[error("could not read {host}: {message}")]
    Failed { host: String, message: String },
    #[error("{0}")]
    Unreadable(String),
}

impl Coded for WebError {
    fn code(&self) -> &'static str {
        match self {
            Self::Address(_) => "web_address",
            Self::Private(_) => "web_private",
            Self::Status { .. } => "web_status",
            Self::Failed { .. } => "web_failed",
            Self::Unreadable(_) => "web_unreadable",
        }
    }
}

/// Whether an address is on the public internet.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        || a >= 240
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b == 18 || b == 19)))
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let part = ip.segments();
    let embedded = |high: u16, low: u16| {
        let [a, b] = high.to_be_bytes();
        let [c, d] = low.to_be_bytes();
        public_v4(Ipv4Addr::new(a, b, c, d))
    };
    if let Some(v4) = ip.to_ipv4_mapped() {
        return public_v4(v4);
    }
    match part[0] {
        0x64 if part[1] == 0xff9b => embedded(part[6], part[7]),
        0x2002 => embedded(part[1], part[2]),
        // Only 2000::/3 is handed out; documentation and tunnelling ranges inside it are not pages.
        first => {
            (first & 0xe000) == 0x2000
                && !(first == 0x2001 && (part[1] == 0xdb8 || part[1] < 0x200))
        }
    }
}

#[derive(Clone, Debug)]
pub struct Fetcher {
    pub allow_private: bool,
    pub max_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Page {
    /// Where it was finally read from.
    pub url: String,
    pub title: String,
    pub published: String,
    pub text: String,
    /// The body was longer than the cap.
    pub cut: bool,
}

impl Fetcher {
    pub async fn page(&self, address: &str) -> Result<Page, WebError> {
        let mut url = checked(address)?;
        for _ in 0..=MAX_HOPS {
            let host = url.host_str().unwrap_or("").to_string();
            let failed = |message: String| WebError::Failed {
                host: host.clone(),
                message,
            };
            let client = self.client(&url).await?;
            let mut response = client
                .get(url.clone())
                .header(
                    "accept",
                    "text/html,application/xhtml+xml,text/plain,application/json;q=0.9,*/*;q=0.5",
                )
                .send()
                .await
                .map_err(|error| failed(reason(&error)))?;
            let status = response.status();
            if status.is_redirection() {
                let next = response
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok());
                let next = next.ok_or_else(|| failed("a redirect without an address".into()))?;
                url = checked(
                    url.join(next)
                        .map_err(|error| failed(error.to_string()))?
                        .as_str(),
                )?;
                continue;
            }
            if !status.is_success() {
                return Err(WebError::Status {
                    host,
                    status: status.as_u16(),
                });
            }
            let kind = response
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase();
            let readable = kind.is_empty()
                || kind.starts_with("text/")
                || ["json", "xml", "html"]
                    .iter()
                    .any(|word| kind.contains(word));
            if !readable {
                return Err(WebError::Unreadable(format!("{url} is `{kind}`, not text")));
            }
            let mut body: Vec<u8> = Vec::new();
            let mut cut = false;
            while let Some(part) = response
                .chunk()
                .await
                .map_err(|error| failed(reason(&error)))?
            {
                let room = usize::try_from(self.max_bytes)
                    .unwrap_or(usize::MAX)
                    .saturating_sub(body.len());
                body.extend_from_slice(&part[..part.len().min(room)]);
                if part.len() > room {
                    cut = true;
                    break;
                }
            }
            let raw = String::from_utf8_lossy(&body);
            let html =
                kind.contains("html") || (kind.is_empty() && raw.trim_start().starts_with('<'));
            let page = if html {
                page_text(&raw)
            } else {
                PageText {
                    text: raw.into_owned(),
                    ..PageText::default()
                }
            };
            if page.text.trim().len() < 40 && html {
                return Err(WebError::Unreadable(format!(
                    "{url} has almost no text without running its scripts"
                )));
            }
            return Ok(Page {
                url: url.to_string(),
                title: page.title,
                published: page.published,
                text: page.text,
                cut,
            });
        }
        Err(WebError::Failed {
            host: url.host_str().unwrap_or("").into(),
            message: "too many redirects".into(),
        })
    }

    /// A client that can reach only the address that was just checked.
    async fn client(&self, url: &Url) -> Result<reqwest::Client, WebError> {
        let host = url.host_str().unwrap_or("").to_string();
        let failed = |message: String| WebError::Failed {
            host: host.clone(),
            message,
        };
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(TIMEOUT)
            .user_agent(AGENT);
        let allowed = |ip: IpAddr| self.allow_private || is_public(ip);
        match url.host() {
            Some(Host::Ipv4(ip)) if !allowed(ip.into()) => return Err(WebError::Private(host)),
            Some(Host::Ipv6(ip)) if !allowed(ip.into()) => return Err(WebError::Private(host)),
            Some(Host::Domain(name)) => {
                let port = url.port_or_known_default().unwrap_or(443);
                let lower = name.trim_end_matches('.').to_ascii_lowercase();
                let local = lower == "localhost"
                    || [".localhost", ".local", ".internal"]
                        .iter()
                        .any(|end| lower.ends_with(end));
                if local && !self.allow_private {
                    return Err(WebError::Private(host));
                }
                match tokio::net::lookup_host((name, port)).await {
                    Ok(found) => {
                        let found: Vec<SocketAddr> = found.collect();
                        // One private answer among public ones is how a name is made to turn inward.
                        if found.iter().any(|address| !allowed(address.ip())) {
                            return Err(WebError::Private(host));
                        }
                        builder = builder.resolve_to_addrs(name, &found);
                    }
                    Err(_) if proxied(url) => {}
                    Err(error) => return Err(failed(error.to_string())),
                }
            }
            _ => {}
        }
        builder.build().map_err(|error| failed(error.to_string()))
    }
}

fn proxied(url: &Url) -> bool {
    let name = if url.scheme() == "https" {
        ["HTTPS_PROXY", "https_proxy"]
    } else {
        ["HTTP_PROXY", "http_proxy"]
    };
    name.iter()
        .chain(&["ALL_PROXY", "all_proxy"])
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

fn checked(address: &str) -> Result<Url, WebError> {
    let url = Url::parse(address.trim())
        .map_err(|error| WebError::Address(format!("`{address}`: {error}")))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(WebError::Address(format!(
            "`{address}` is not http or https"
        )));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(WebError::Address(
            "an address may not carry a name or password".into(),
        ));
    }
    Ok(url)
}

/// An error without the address in it: search keys can be part of one.
fn reason(error: &reqwest::Error) -> String {
    let mut text = if error.is_timeout() {
        "it took too long".to_string()
    } else {
        String::from("the request failed")
    };
    let mut source = std::error::Error::source(error);
    while let Some(inner) = source {
        text = format!("{text}: {inner}");
        source = inner.source();
    }
    text.chars().take(300).collect()
}
