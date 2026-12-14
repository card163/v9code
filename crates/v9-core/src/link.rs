//! How a V9 client addresses a proxy: `host:port` (or a full `ws://` URL) plus a token
//! and an optional agent name, carried in the query string of the WebSocket URL.

use crate::net::{percent_encode, query_param};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProxyLink {
    pub address: String,
    pub token: String,
    pub agent: Option<String>,
    /// How many proxies deep this connection already is; the proxy stops offering
    /// collaboration tools to agents past its limit.
    pub depth: u32,
}

impl ProxyLink {
    pub fn new(address: impl Into<String>, token: impl Into<String>) -> Self {
        Self { address: address.into(), token: token.into(), agent: None, depth: 0 }
    }

    pub fn agent(mut self, agent: impl Into<String>) -> Self {
        let agent = agent.into();
        self.agent = (!agent.trim().is_empty()).then_some(agent);
        self
    }

    pub fn depth(mut self, depth: u32) -> Self {
        self.depth = depth;
        self
    }

    pub fn url(&self) -> Result<String, String> {
        let base = base_url(&self.address)?;
        let mut url = format!("{base}/?token={}", percent_encode(&self.token));
        if let Some(a) = &self.agent {
            url.push_str(&format!("&agent={}", percent_encode(a)));
        }
        if self.depth > 0 {
            url.push_str(&format!("&depth={}", self.depth));
        }
        Ok(url)
    }

    /// Parses `ws://host:port/?token=..&agent=..` (as stored in a proxy agent entry).
    pub fn parse(url: &str) -> Result<ProxyLink, String> {
        let (head, query) = url.split_once('?').unwrap_or((url, ""));
        let token = query_param(query, "token").ok_or("the URL has no token")?;
        let depth = query_param(query, "depth").and_then(|d| d.parse().ok()).unwrap_or(0);
        Ok(ProxyLink {
            address: head.trim_end_matches('/').to_string(),
            token,
            agent: query_param(query, "agent").filter(|a| !a.is_empty()),
            depth,
        })
    }
}

/// Catches an address that cannot work before a connection is tried: an empty one, or one with a
/// colon but no valid port (`47.84.90.121:`), which would otherwise fail deep in the handshake.
pub fn check_address(address: &str) -> Result<(), String> {
    let a = address.trim().trim_end_matches('/');
    if a.is_empty() {
        return Err("the proxy address is empty".into());
    }
    let rest = a.split_once("://").map_or(a, |(_, r)| r);
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return Err(format!("no host in {a}"));
    }
    // the port is what follows the last colon, unless that colon sits inside an IPv6 bracket
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, port)) if !(authority.starts_with('[') && !h.ends_with(']')) => (h, Some(port)),
        _ => (authority, None),
    };
    if port.is_some_and(|p| p.parse::<u16>().is_err()) {
        return Err(format!("the address needs a port after the colon, like {host}:9765"));
    }
    Ok(())
}

fn base_url(address: &str) -> Result<String, String> {
    check_address(address)?;
    let a = address.trim().trim_end_matches('/');
    if a.starts_with("ws://") || a.starts_with("wss://") {
        return Ok(a.to_string());
    }
    if a.contains("://") {
        return Err(format!("unsupported scheme in {a}"));
    }
    Ok(format!("ws://{a}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_without_a_usable_port_are_refused() {
        for bad in ["47.84.90.121:", "host:abc", "host:99999", "[::1]:", "ws://h:", ""] {
            assert!(ProxyLink::new(bad, "t").url().is_err(), "{bad}");
        }
        for ok in ["47.84.90.121:9765", "host", "ws://host:1/", "wss://host/path", "[::1]:8765", " host:8765 "] {
            assert!(ProxyLink::new(ok, "t").url().is_ok(), "{ok}");
        }
        assert!(check_address("47.84.90.121:").unwrap_err().contains("port"));
    }

    #[test]
    fn builds_and_parses_urls() {
        let link = ProxyLink::new("10.0.0.2:8765", "t o/k").agent("Claude Code").depth(1);
        let url = link.url().unwrap();
        assert_eq!(url, "ws://10.0.0.2:8765/?token=t%20o%2Fk&agent=Claude%20Code&depth=1");
        assert_eq!(ProxyLink::parse(&url).unwrap().token, "t o/k");
        assert_eq!(ProxyLink::parse(&url).unwrap().agent.as_deref(), Some("Claude Code"));
        assert_eq!(ProxyLink::parse(&url).unwrap().depth, 1);
    }

    #[test]
    fn address_forms() {
        assert_eq!(ProxyLink::new("wss://h:1/", "t").url().unwrap(), "wss://h:1/?token=t");
        assert!(ProxyLink::new("", "t").url().is_err());
        assert!(ProxyLink::new("http://h", "t").url().is_err());
        assert!(ProxyLink::parse("ws://h:1/").is_err());
        assert_eq!(ProxyLink::new("h:1", "t").agent("  ").agent, None);
    }
}
