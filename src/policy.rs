//! Source policy: which URLs CineVault will fetch.
//!
//! * A download must come from a built-in open-media host, or a host the user
//!   has added while confirming they have the right to download from it.
//! * Known infringing sites are refused and cannot be added.
//! * Private / loopback addresses are refused (at DNS resolution time too), so a
//!   web page cannot use the engine to reach the user's local network.

use anyhow::{bail, Context, Result};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use url::{Host, Url};

/// Hosts (and their subdomains) that publish open or public-domain media.
pub const BUILTIN_HOSTS: &[&str] = &["archive.org", "wikimedia.org", "blender.org", "nasa.gov", "loc.gov"];

/// Name fragments of sites that distribute films without permission. They change
/// TLD constantly, so the registrable name is matched rather than the domain.
const BLOCKED_NAMES: &[&str] = &["fmovies", "bingebang", "cinebay", "moviebox"];
const BLOCKED_HOSTS: &[&str] = &["ext.to"];

fn within(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|p| p.ends_with('.'))
}

pub fn is_blocked(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    BLOCKED_HOSTS.iter().any(|d| within(&host, d)) || host.split('.').any(|label| BLOCKED_NAMES.iter().any(|n| label.contains(n)))
}

pub fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            v.is_loopback()
                || v.is_private()
                || v.is_link_local()
                || v.is_broadcast()
                || v.is_multicast()
                || o[0] == 0
                || (o[0] == 100 && (64..128).contains(&o[1]))
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && matches!(o[1], 18 | 19))
                || o[0] >= 240
        }
        IpAddr::V6(v) => {
            if let Some(v4) = v.to_ipv4() {
                return is_private(IpAddr::V4(v4));
            }
            // NAT64 and 6to4 addresses carry an IPv4 address inside them.
            let s = v.segments();
            let inner = match s {
                [0x64, 0xff9b, 0, 0, 0, 0, a, b] | [0x2002, a, b, ..] => Some(((a as u32) << 16 | b as u32).into()),
                _ => None,
            };
            if inner.is_some_and(|v4| is_private(IpAddr::V4(v4))) {
                return true;
            }
            v.is_loopback() || v.is_unspecified() || v.is_multicast() || v.is_unique_local() || v.is_unicast_link_local()
        }
    }
}

/// Checks that apply to every request, including redirects and HLS segments.
pub fn check_fetch(url: &Url, allow_private: bool) -> Result<()> {
    if !matches!(url.scheme(), "http" | "https") {
        bail!("Only http and https links can be downloaded");
    }
    if !url.username().is_empty() || url.password().is_some() {
        bail!("Links containing a username or password are not accepted");
    }
    match url.host().context("The link has no host")? {
        Host::Domain(d) => {
            if is_blocked(d) {
                bail!("{d} is known to distribute films without permission, so CineVault does not download from it");
            }
            let local = d == "localhost" || d.ends_with(".localhost");
            if local && !allow_private {
                bail!("Links to this computer are not accepted");
            }
        }
        Host::Ipv4(ip) if !allow_private && is_private(ip.into()) => bail!("Links to private networks are not accepted"),
        Host::Ipv6(ip) if !allow_private && is_private(ip.into()) => bail!("Links to private networks are not accepted"),
        _ => {}
    }
    Ok(())
}

pub fn is_trusted(host: &str, trusted: &[String]) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    BUILTIN_HOSTS.iter().any(|d| within(&host, d)) || trusted.iter().any(|d| within(&host, d))
}

/// Full check for a download the user asked for.
pub fn check_source(raw: &str, page: Option<&str>, trusted: &[String], allow_private: bool) -> Result<Url> {
    let url = Url::parse(raw).context("That is not a valid link")?;
    check_fetch(&url, allow_private)?;
    if let Some(host) = page.and_then(|p| Url::parse(p).ok()).and_then(|u| u.host_str().map(str::to_owned)) {
        if is_blocked(&host) {
            bail!("{host} is known to distribute films without permission, so CineVault does not download from it");
        }
    }
    let host = url.host_str().unwrap_or_default();
    if !is_trusted(host, trusted) {
        bail!("{host} is not on your authorized sources list. If you have the right to download from it, add it in Settings");
    }
    Ok(url)
}

/// Normalizes a host the user wants to authorize.
pub fn normalize_host(input: &str) -> Result<String> {
    let s = input.trim().to_ascii_lowercase();
    let parsed = Url::parse(&if s.contains("://") { s } else { format!("https://{s}") }).context("That is not a valid site")?;
    let host = parsed.host_str().context("That is not a valid site")?.trim_end_matches('.').to_owned();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_owned();
    if is_blocked(&host) {
        bail!("{host} is known to distribute films without permission and cannot be authorized");
    }
    if !host.contains('.') {
        bail!("Enter a full domain, such as example.org");
    }
    Ok(host)
}

struct PublicOnly {
    allow_private: bool,
}

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let allow = self.allow_private;
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.filter(|a| allow || !is_private(a.ip())).collect();
            if found.is_empty() {
                return Err(format!("{} has no public address", name.as_str()).into());
            }
            Ok(Box::new(found.into_iter()) as Addrs)
        })
    }
}

/// HTTP client used for everything the engine fetches.
pub fn http_client(allow_private: bool) -> Result<reqwest::Client> {
    let mut b = reqwest::Client::builder()
        .user_agent(concat!("CineVault/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .dns_resolver(Arc::new(PublicOnly { allow_private }))
        .redirect(reqwest::redirect::Policy::custom(move |a| {
            if a.previous().len() > 10 {
                return a.error("too many redirects");
            }
            match check_fetch(a.url(), allow_private) {
                Ok(()) => a.follow(),
                Err(e) => a.error(e.to_string()),
            }
        }));
    if allow_private {
        b = b.no_proxy();
    }
    Ok(b.build()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_infringing_sites_on_any_tld() {
        for h in ["fmovies.to", "www.fmovies24.xyz", "bingebang.sx", "ext.to", "a.ext.to", "moviebox.ph", "cinebay.net"] {
            assert!(is_blocked(h), "{h}");
            assert!(normalize_host(h).is_err(), "{h}");
        }
        for h in ["text.to", "next.top", "archive.org", "example.com"] {
            assert!(!is_blocked(h), "{h}");
        }
    }

    #[test]
    fn requires_an_authorized_host() {
        let none: Vec<String> = vec![];
        assert!(check_source("https://archive.org/a.mp4", None, &none, false).is_ok());
        assert!(check_source("https://ia800.us.archive.org/a.mp4", None, &none, false).is_ok());
        assert!(check_source("https://notarchive.org/a.mp4", None, &none, false).is_err());
        let mine = vec!["example.com".to_string()];
        assert!(check_source("https://cdn.example.com/a.mp4", None, &mine, false).is_ok());
        assert!(check_source("https://cdn.example.com/a.mp4", Some("https://fmovies.to/x"), &mine, false).is_err());
    }

    #[test]
    fn rejects_local_and_odd_urls() {
        for u in [
            "file:///etc/passwd",
            "http://127.0.0.1/a.mp4",
            "http://[::1]/a",
            "http://192.168.1.1/a",
            "http://localhost/a",
            "http://169.254.169.254/x",
            "http://[::ffff:10.0.0.1]/a",
            "https://u:p@archive.org/a",
            "http://[64:ff9b::7f00:1]/a",
            "http://[2002:c0a8:101::]/a",
            "http://198.18.0.1/a",
            "http://2130706433/a",
        ] {
            assert!(check_fetch(&Url::parse(u).unwrap(), false).is_err(), "{u}");
        }
    }
}
