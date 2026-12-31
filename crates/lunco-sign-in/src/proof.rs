//! The host's check that a session's user owns a wallet.

use std::collections::HashMap;
use std::net::IpAddr;

use ed25519_dalek::{Signature, VerifyingKey};
use lunco_command_contracts::SessionId;
use lunco_core_session::{THIS_COMPUTER, sign_in_text};

/// How long a code can be used.
const VALID_S: u64 = 300;
const CODE_BYTES: usize = 16;
/// Codes under way; a session has one.
const MOST: usize = 1024;

struct Challenge {
    address: String,
    server: String,
    code: String,
    expires: u64,
}

#[derive(Default)]
pub(crate) struct Challenges(HashMap<u64, Challenge>);

/// The key behind a wallet address.
fn key(address: &str) -> Result<VerifyingKey, String> {
    let wrong = || "This is not the address of a wallet.".to_owned();
    if address.len() > 64 {
        return Err(wrong());
    }
    let bytes = bs58::decode(address).into_vec().map_err(|_| wrong())?;
    let bytes: [u8; 32] = bytes.try_into().map_err(|_| wrong())?;
    let key = VerifyingKey::from_bytes(&bytes).map_err(|_| wrong())?;
    // Anybody can sign for a weak key. The address of Solana's system program is
    // one, and people send it coins to destroy them.
    if key.is_weak() {
        return Err(wrong());
    }
    Ok(key)
}

pub(crate) fn is_code(code: &str) -> bool {
    code.len() == 2 * CODE_BYTES && code.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Challenges {
    /// A new code for `session`, in place of the one it had.
    pub(crate) fn ask(
        &mut self,
        session: SessionId,
        address: &str,
        server: &str,
        now: u64,
    ) -> Result<(String, u64), String> {
        key(address)?;
        self.0.retain(|_, challenge| challenge.expires > now);
        if self.0.len() >= MOST && !self.0.contains_key(&session.0) {
            return Err("Too many people are signing in. Try again in a minute.".to_owned());
        }
        let mut random = [0u8; CODE_BYTES];
        getrandom::fill(&mut random).map_err(|error| error.to_string())?;
        let code: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let expires = now + VALID_S;
        self.0.insert(
            session.0,
            Challenge {
                address: address.to_owned(),
                server: server.to_owned(),
                code: code.clone(),
                expires,
            },
        );
        Ok((code, expires))
    }

    /// The address `session` has proved. A code is used up by the first try.
    pub(crate) fn prove(
        &mut self,
        session: SessionId,
        signature: &str,
        now: u64,
    ) -> Result<String, String> {
        let Some(asked) = self.0.remove(&session.0) else {
            return Err("This code was used already, or none was asked for.".to_owned());
        };
        if asked.expires <= now {
            return Err("The code is too old. Sign in again.".to_owned());
        }
        let wrong = || "The signature does not belong to this wallet and this sign-in.".to_owned();
        if signature.len() > 128 {
            return Err(wrong());
        }
        let bytes = bs58::decode(signature).into_vec().map_err(|_| wrong())?;
        let signature = Signature::from_slice(&bytes).map_err(|_| wrong())?;
        let text = sign_in_text(
            &asked.server,
            &asked.address,
            session,
            &asked.code,
            asked.expires,
        );
        key(&asked.address)?
            .verify_strict(text.as_bytes(), &signature)
            .map_err(|_| wrong())?;
        Ok(asked.address)
    }
}

/// Whether this server goes by the name a user dialed. Else another server could
/// pass its user's signature on to this one.
pub(crate) fn accepts_name(names: &[String], dialed: &str, local: bool) -> Result<(), String> {
    if local {
        return if dialed == THIS_COMPUTER {
            Ok(())
        } else {
            Err(format!(
                "The user of the host signs in to `{THIS_COMPUTER}`."
            ))
        };
    }
    if names.iter().any(|name| name.eq_ignore_ascii_case(dialed)) {
        return Ok(());
    }
    if !names.is_empty() {
        return Err("This server does not go by the address you dialed.".to_owned());
    }
    let host = dialed.rsplit_once(':').map_or(dialed, |(host, _)| host);
    let near = host
        .trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .is_ok_and(|ip| match ip {
            IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
            IpAddr::V6(ip) => {
                ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local()
            }
        });
    if near || host == "localhost" {
        Ok(())
    } else {
        Err(
            "This server does not take wallets yet: its setting `sign_in.names` is empty."
                .to_owned(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer as _, SigningKey};

    const SERVER: &str = "moon.example:5888";
    const ANN: SessionId = SessionId(7);

    /// A key that exists only in this test.
    fn wallet() -> (SigningKey, String) {
        let key = SigningKey::from_bytes(&[42; 32]);
        let address = bs58::encode(key.verifying_key().as_bytes()).into_string();
        (key, address)
    }

    fn sign(key: &SigningKey, text: &str) -> String {
        bs58::encode(key.sign(text.as_bytes()).to_bytes()).into_string()
    }

    #[test]
    fn a_signature_counts_once_for_its_session_server_and_time() {
        let (key, address) = wallet();
        let mut asked = Challenges::default();
        let ask = |asked: &mut Challenges| {
            let (code, expires) = asked.ask(ANN, &address, SERVER, 1000).unwrap();
            assert!(is_code(&code));
            (code, expires)
        };

        let (code, expires) = ask(&mut asked);
        let good = sign(&key, &sign_in_text(SERVER, &address, ANN, &code, expires));
        assert!(
            asked.prove(SessionId(8), &good, 1001).is_err(),
            "another session"
        );
        assert_eq!(asked.prove(ANN, &good, 1001).as_ref(), Ok(&address));
        assert!(asked.prove(ANN, &good, 1001).is_err(), "used twice");
        let (next, _) = ask(&mut asked);
        assert_ne!(next, code);
        assert!(asked.prove(ANN, &good, 1001).is_err(), "an old signature");

        let (code, expires) = ask(&mut asked);
        let good = sign(&key, &sign_in_text(SERVER, &address, ANN, &code, expires));
        assert!(asked.prove(ANN, &good, expires).is_err(), "too late");

        for (server, session, wrong_key) in [
            ("evil.example:5888", ANN, false),
            (SERVER, SessionId(8), false),
            (SERVER, ANN, true),
        ] {
            let (code, expires) = ask(&mut asked);
            let key = if wrong_key {
                SigningKey::from_bytes(&[43; 32])
            } else {
                key.clone()
            };
            let text = sign_in_text(server, &address, session, &code, expires);
            assert!(asked.prove(ANN, &sign(&key, &text), 1001).is_err());
        }
        ask(&mut asked);
        assert!(asked.prove(ANN, "no signature", 1001).is_err());
    }

    #[test]
    fn addresses_that_nobody_owns_are_refused() {
        let mut asked = Challenges::default();
        for address in ["", "0OIl", "abc", &"1".repeat(32), &"1".repeat(4000)] {
            assert!(asked.ask(ANN, address, SERVER, 0).is_err(), "{address}");
        }
    }

    #[test]
    fn a_server_takes_only_signatures_for_its_own_names() {
        let names = [SERVER.to_owned()];
        assert!(accepts_name(&names, "MOON.example:5888", false).is_ok());
        assert!(accepts_name(&names, "evil.example:5888", false).is_err());
        assert!(accepts_name(&names, "192.168.1.5:5888", false).is_err());
        for near in [
            "127.0.0.1:5888",
            "192.168.1.5:5888",
            "[::1]:5888",
            "localhost:5888",
        ] {
            assert!(accepts_name(&[], near, false).is_ok(), "{near}");
        }
        for far in [
            "moon.example:5888",
            "8.8.8.8:5888",
            THIS_COMPUTER,
            "[2001:db8::1]:1",
        ] {
            assert!(accepts_name(&[], far, false).is_err(), "{far}");
        }
        assert!(accepts_name(&names, THIS_COMPUTER, true).is_ok());
    }
}
