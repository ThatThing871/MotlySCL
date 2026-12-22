// SPDX-FileCopyrightText: Copyright (C) 2026 Motlysuana and MotlySCL contributors
// SPDX-License-Identifier: GPL-3.0-only

//! Strict HTTPS-only URL validation for optional user-configured LyricsPlus mirrors.
//!
//! Blocks non-HTTPS schemes (`http://`, `file://`, etc.), embedded credentials,
//! path traversal (`..` / `%2e`), non-443 ports, query/fragment injection, and
//! loopback / private / link-local / single-label internal hosts to prevent SSRF.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use url::{Host, Url};

pub const DEFAULT_LYRICSPLUS_MIRROR: &str = "https://lyricsplus.binimum.org";

fn is_forbidden_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64; // 100.64.0.0/10
    let is_benchmark = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19); // 198.18.0.0/15
    let is_this_net = octets[0] == 0; // 0.0.0.0/8
    let is_reserved = octets[0] >= 240; // 240.0.0.0/4
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_cgnat
        || is_benchmark
        || is_this_net
        || is_reserved
}

fn is_forbidden_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_forbidden_ipv4(v4);
    }
    let segs = ip.segments();
    let is_ula = (segs[0] & 0xfe00) == 0xfc00; // fc00::/7
    let is_link_local = (segs[0] & 0xffc0) == 0xfe80; // fe80::/10
    let is_site_local = (segs[0] & 0xffc0) == 0xfec0; // fec0::/10 (deprecated)
    let is_doc = segs[0] == 0x2001 && segs[1] == 0x0db8; // 2001:db8::/32
    let is_ipv4_compat = segs[0..6] == [0, 0, 0, 0, 0, 0] && (segs[6] != 0 || segs[7] > 1);
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || is_ula
        || is_link_local
        || is_site_local
        || is_doc
        || is_ipv4_compat
}

fn is_forbidden_domain(raw_host: &str) -> bool {
    let host = raw_host.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || host.len() > 253 {
        return true;
    }
    // Single-label hosts (e.g. `localhost`, `intranet`, `metadata`) are local/internal.
    if !host.contains('.') {
        return true;
    }
    if host.parse::<IpAddr>().is_ok() {
        return true;
    }
    // Reject obvious local/private/cloud-metadata suffixes.
    const BLOCKED_SUFFIXES: &[&str] = &[
        ".localhost",
        ".local",
        ".localdomain",
        ".internal",
        ".home.arpa",
        ".arpa",
        ".lan",
        ".home",
        ".corp",
        ".intranet",
        ".nip.io",
        ".sslip.io",
        ".xip.io",
    ];
    if host == "localhost"
        || host == "metadata.google.internal"
        || host == "instance-data"
        || BLOCKED_SUFFIXES.iter().any(|s| host.ends_with(s))
    {
        return true;
    }
    // Each DNS label must be valid LDH (1..=63 chars, no leading/trailing hyphen).
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return true;
        }
    }
    false
}

/// Validates and normalizes an optional custom LyricsPlus mirror base URL.
///
/// Rules enforced:
/// - Rejects control chars, whitespace, raw `..`, and encoded `%2e` BEFORE `Url::parse`.
/// - Requires `https://` scheme only.
/// - Forbids embedded username/password, query parameters, fragments, and non-443 ports.
/// - Forbids loopback, RFC1918 private, link-local, CGNAT, ULA, IPv4-mapped IPv6,
///   single-label hostnames, and `.local` / `.localhost` / `.internal` / `.lan` domains.
/// - Returns normalized base URL with trailing `/` stripped.
pub fn validate_lyricsplus_mirror_url(raw: &str) -> Result<String, String> {
    if raw.chars().any(char::is_control) {
        return Err("Mirror URL must not contain control characters".to_string());
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Mirror URL cannot be empty".to_string());
    }
    if trimmed.len() > 256 {
        return Err("Mirror URL is too long".to_string());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("Mirror URL must not contain whitespace".to_string());
    }
    // Reject `..` and encoded dot-segment tricks on raw input BEFORE `Url::parse`.
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("..") || lower.contains("%2e") || lower.contains('\\') {
        return Err("Mirror URL must not contain path traversal segments".to_string());
    }

    let parsed = Url::parse(trimmed).map_err(|_| "Invalid LyricsPlus mirror URL".to_string())?;
    if parsed.scheme() != "https" {
        return Err("LyricsPlus mirror URL must use https://".to_string());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("LyricsPlus mirror URL must not contain credentials".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("LyricsPlus mirror URL must not contain query or fragment".to_string());
    }
    if parsed.port().is_some_and(|p| p != 443) {
        return Err("LyricsPlus mirror URL must use standard HTTPS port 443".to_string());
    }

    match parsed.host() {
        Some(Host::Domain(dom)) => {
            if is_forbidden_domain(dom) {
                return Err("LyricsPlus mirror URL must point to a public HTTPS domain".to_string());
            }
        }
        Some(Host::Ipv4(ip)) => {
            if is_forbidden_ipv4(ip) {
                return Err(
                    "LyricsPlus mirror URL cannot target local or private IP addresses".to_string(),
                );
            }
        }
        Some(Host::Ipv6(ip)) => {
            if is_forbidden_ipv6(ip) {
                return Err(
                    "LyricsPlus mirror URL cannot target local or private IP addresses".to_string(),
                );
            }
        }
        None => {
            return Err("LyricsPlus mirror URL is missing a host".to_string());
        }
    }

    // Reconstruct clean normalized base URL (strip trailing slashes).
    let path = parsed.path().trim_end_matches('/');
    let host_str = parsed
        .host_str()
        .ok_or_else(|| "LyricsPlus mirror URL is missing a host".to_string())?;
    if path.is_empty() {
        Ok(format!("https://{host_str}"))
    } else {
        Ok(format!("https://{host_str}{path}"))
    }
}

/// Resolves a custom LyricsPlus mirror host once, verifies every returned IP is globally
/// routable (blocking loopback, RFC1918, link-local, CGNAT, and ULA), and builds a transient
/// zero-idle-pool HTTPS-only no-redirect client pinned directly to those validated addresses
/// via `resolve_to_addrs` (eliminating DNS-rebinding TOCTOU while reusing the singleton TLS config).
///
/// Handles literal public IPv4/IPv6 hosts directly (avoiding bracketed IPv6 `lookup_host`
/// failures) without issuing redundant DNS queries.
pub(crate) async fn resolve_and_pin_custom_mirror(
    base_url: &str,
) -> Result<reqwest::Client, String> {
    let parsed = Url::parse(base_url).map_err(|_| "Invalid mirror URL".to_string())?;
    let port = parsed.port().unwrap_or(443);

    let builder = reqwest::Client::builder()
        .https_only(true)
        .use_preconfigured_tls(crate::api::shared_rustls_client_config().clone())
        .redirect(reqwest::redirect::Policy::none())
        .pool_max_idle_per_host(0);

    match parsed.host() {
        Some(Host::Ipv4(ip)) => {
            if is_forbidden_ipv4(ip) {
                return Err("Mirror IP is local or private".to_string());
            }
            builder
                .build()
                .map_err(|_| "Failed to build mirror client".to_string())
        }
        Some(Host::Ipv6(ip)) => {
            if is_forbidden_ipv6(ip) {
                return Err("Mirror IP is local or private".to_string());
            }
            builder
                .build()
                .map_err(|_| "Failed to build mirror client".to_string())
        }
        Some(Host::Domain(domain)) => {
            if is_forbidden_domain(domain) {
                return Err("Mirror host is not a public domain".to_string());
            }
            let lookup_key = domain.trim_matches(['[', ']']);
            let resolved = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                tokio::net::lookup_host((lookup_key, port)),
            )
            .await
            .map_err(|_| "Mirror DNS lookup timed out".to_string())?
            .map_err(|_| "Mirror DNS lookup failed".to_string())?;

            let mut addrs: Vec<SocketAddr> = Vec::with_capacity(8);
            for addr in resolved {
                let forbidden = match addr.ip() {
                    IpAddr::V4(ip) => is_forbidden_ipv4(ip),
                    IpAddr::V6(ip) => is_forbidden_ipv6(ip),
                };
                if forbidden {
                    return Err("Mirror host resolved to a local or private IP address".to_string());
                }
                if addrs.len() < 8 {
                    addrs.push(addr);
                }
            }
            if addrs.is_empty() {
                return Err("Mirror host did not resolve to any address".to_string());
            }
            builder
                .resolve_to_addrs(domain, &addrs)
                .build()
                .map_err(|_| "Failed to build pinned mirror client".to_string())
        }
        None => Err("Mirror URL missing host".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_public_https_mirrors_and_strips_trailing_slash() {
        assert_eq!(
            validate_lyricsplus_mirror_url("https://lyricsplus.binimum.org/").unwrap(),
            "https://lyricsplus.binimum.org"
        );
        assert_eq!(
            validate_lyricsplus_mirror_url("  https://example.org/kpoe/  ").unwrap(),
            "https://example.org/kpoe"
        );
        assert_eq!(
            validate_lyricsplus_mirror_url("https://lyricsplus.binimum.org:443").unwrap(),
            "https://lyricsplus.binimum.org"
        );
    }

    #[test]
    fn rejects_non_https_local_private_traversal_and_credentials() {
        for bad in [
            "",
            "http://lyricsplus.binimum.org",
            "file:///etc/passwd",
            "ftp://example.com",
            "https://localhost",
            "https://foo.localhost",
            "https://printer.local",
            "https://service.internal",
            "https://router.lan",
            "https://intranet",
            "https://127.0.0.1",
            "https://10.0.0.1",
            "https://172.16.0.1",
            "https://192.168.1.1",
            "https://169.254.169.254",
            "https://100.64.0.1",
            "https://0.0.0.0",
            "https://[::1]",
            "https://[fe80::1]",
            "https://[fc00::1]",
            "https://[::ffff:127.0.0.1]",
            "https://[::ffff:192.168.1.1]",
            "https://user:pass@lyricsplus.binimum.org",
            "https://lyricsplus.binimum.org:8443",
            "https://lyricsplus.binimum.org/../secret",
            "https://lyricsplus.binimum.org/%2e%2e/secret",
            "https://lyricsplus.binimum.org/?q=1",
            "https://lyricsplus.binimum.org/#frag",
            "https://lyricsplus.binimum.org/\n",
        ] {
            assert!(
                validate_lyricsplus_mirror_url(bad).is_err(),
                "expected rejection for: {bad}"
            );
        }
    }

    #[tokio::test]
    async fn resolve_and_pin_handles_public_ipv6_literal_and_blocks_private_ipv6() {
        assert!(
            resolve_and_pin_custom_mirror("https://[2606:4700:4700::1111]")
                .await
                .is_ok()
        );
        assert!(resolve_and_pin_custom_mirror("https://[::1]")
            .await
            .is_err());
        assert!(resolve_and_pin_custom_mirror("https://127.0.0.1")
            .await
            .is_err());
    }
}
