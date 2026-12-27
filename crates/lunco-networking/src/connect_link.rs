//! The native connect link `luncosim://connect?address=HOST:PORT&digest=HEX`:
//! what the OS hands a registered handler when such a link is clicked (Telegram,
//! a browser, a file manager). `digest` pins a self-signed certificate.
//!
//! [`parse_native`] decodes it to a [`ConnectLink`] at startup and over the
//! single-instance IPC. The window asks the user before it sends
//! [`JoinServer`](lunco_core_session::commands::JoinServer), since an unsolicited
//! link must not silently redirect a session. A web page takes the same facts as
//! `?connect=HOST:PORT#HEX` ([`crate::NetworkMode::from_url`]).

/// Custom URL scheme registered with the OS for native deep-links.
pub const SCHEME: &str = "luncosim";

/// A decoded connect request: where to dial and (optionally) which self-signed
/// cert digest to pin. Mirrors the fields of [`lunco_core_session::commands::JoinServer`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ConnectLink {
    /// `host:port` — a hostname or `ip:port`.
    pub address: String,
    /// Self-signed cert SHA-256 digest (bare/colon hex), or empty for CA.
    pub digest: String,
}

/// Parse a native `luncosim://connect?address=…&digest=…` link. Returns `None`
/// for a non-`luncosim` scheme, the wrong action, a missing address, or a
/// digest that isn't bare/colon hex (see [`is_hex_digest`]). Tolerant
/// of an absent digest and of `luncosim:connect?…` (no `//`, as some launchers
/// hand it over).
pub fn parse_native(url: &str) -> Option<ConnectLink> {
    let rest = url
        .strip_prefix(&format!("{SCHEME}://"))
        .or_else(|| url.strip_prefix(&format!("{SCHEME}:")))?;
    // `connect?address=…&digest=…` (a trailing `/` after the action is fine).
    let (action, query) = match rest.split_once('?') {
        Some((a, q)) => (a, q),
        None => (rest, ""),
    };
    if action.trim_end_matches('/') != "connect" {
        return None;
    }
    let mut link = ConnectLink::default();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match k {
            "address" => link.address = decode_component(v),
            "digest" => link.digest = decode_component(v),
            _ => {}
        }
    }
    if link.address.trim().is_empty() {
        return None;
    }
    // The digest is only ever a SHA-256 cert fingerprint (bare or colon-separated
    // hex) or absent — reject anything else so a hostile link can't smuggle an
    // arbitrary string into the cert-pinning path.
    if !is_hex_digest(&link.digest) {
        return None;
    }
    Some(link)
}

/// True for the digest forms a connect link may carry: empty (CA cert) or
/// bare/colon-separated hex (a SHA-256 cert fingerprint).
fn is_hex_digest(s: &str) -> bool {
    !s.contains("::") && s.chars().all(|c| c.is_ascii_hexdigit() || c == ':')
}

/// Decode `%XX` escapes, leave everything else.
fn decode_component(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_reads_the_address_and_the_digest() {
        let link =
            parse_native("luncosim://connect?address=192.168.10.91%3A5888&digest=ab12cd").unwrap();
        assert_eq!(link.address, "192.168.10.91:5888");
        assert_eq!(link.digest, "ab12cd");
    }

    #[test]
    fn parse_accepts_a_link_without_a_digest() {
        let link = parse_native("luncosim://connect?address=host.example:5888").unwrap();
        assert_eq!(link.address, "host.example:5888");
        assert!(link.digest.is_empty());
    }

    #[test]
    fn parse_tolerates_no_slashes_and_trailing_slash() {
        let link = parse_native("luncosim:connect/?address=10.0.0.5:5888").unwrap();
        assert_eq!(link.address, "10.0.0.5:5888");
    }

    #[test]
    fn parse_rejects_non_hex_digest() {
        assert!(parse_native("luncosim://connect?address=h:1&digest=nothexz").is_none());
        assert!(parse_native("luncosim://connect?address=h:1&digest=ab%20cd").is_none());
        // Colon-separated fingerprint form stays accepted.
        let link = parse_native("luncosim://connect?address=h:1&digest=AB:CD:12").unwrap();
        assert_eq!(link.digest, "AB:CD:12");
    }

    #[test]
    fn parse_rejects_foreign_scheme_action_or_empty_address() {
        assert!(parse_native("https://lunica.lunco.space/?connect=x").is_none());
        assert!(parse_native("luncosim://host?address=x").is_none()); // wrong action
        assert!(parse_native("luncosim://connect?digest=ab").is_none()); // no address
    }
}
