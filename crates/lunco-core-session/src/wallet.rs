//! Which Solana wallet the user of a session has proved to own.
//!
//! The host asks for a signature under a text that only it can have asked for,
//! and keeps the address of the wallet that signed it. The text is never sent:
//! each side writes it with [`sign_in_text`] from what it knows itself, so a
//! host cannot make a wallet sign other words, and a signature given to one
//! server is worth nothing to another. `lunco-sign-in` does the work; this
//! module is what the session, the network adapter and the queries share.

use std::collections::BTreeMap;

use bevy::prelude::*;
use lunco_command_contracts::SessionId;
use lunco_core::Command;
use lunco_telemetry_core::TelemetryValue;
use serde::{Deserialize, Serialize};

use crate::shared::event;

/// Raised on the host when the wallet of a session, or what is known of its
/// coins, changes: `wallet` (empty after signing out), `holder` when the server
/// checks coins, and `peer` for the user of another computer.
pub const SESSION_WALLET_EVENT: &str = "session.wallet";

/// The name of a server for its own user, who dials no address.
pub const THIS_COMPUTER: &str = "this computer";

/// Prove to the host which wallet this computer's user owns. It opens a page in
/// the user's browser, where the wallet asks for a signature. Nothing is paid
/// and nothing is moved.
#[Command(default, simulation)]
pub struct SignIn {}

/// Forget the wallet of this session.
#[Command(default, simulation)]
pub struct SignOut {}

/// Client → host: this session's user wants to prove that they own `address`.
#[Command(default, simulation)]
pub struct RequestSignIn {
    /// The wallet's public key in base58.
    pub address: String,
    /// The server as this computer dialed it, `host:port`.
    pub server: String,
}

/// Client → host: the signature under the text of the last [`RequestSignIn`].
#[Command(default, simulation)]
pub struct ProveSignIn {
    /// 64 bytes in base58.
    pub signature: String,
}

/// What the host answers to the session that signs in.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SignInReply {
    /// Sign the text with this one-time code. `expires` is in Unix seconds.
    Code {
        code: String,
        expires: u64,
    },
    /// The wallet of the session, or `None` after signing out.
    Wallet(Option<String>),
    Refused(String),
}

/// Host: answer the session of another computer; the network adapter sends it.
#[derive(Event, Clone, Debug)]
pub struct AnswerSignIn {
    pub session: SessionId,
    pub reply: SignInReply,
}

/// The host's answer has reached the user's computer.
#[derive(Event, Clone, Debug)]
pub struct SignInAnswered(pub SignInReply);

/// The words a wallet signs.
pub fn sign_in_text(
    server: &str,
    address: &str,
    session: SessionId,
    code: &str,
    expires: u64,
) -> String {
    format!(
        "LunCoSim sign-in\n\n\
         Server: {server}\n\
         Wallet: {address}\n\
         Session: {}\n\
         Code: {code}\n\
         Valid until: {expires} (Unix time)\n\n\
         Signing shows that this wallet is yours. It costs nothing, moves nothing and allows no payment.",
        session.0
    )
}

/// A wallet that a session's user has proved to own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionWallet {
    pub address: String,
    /// Whether it holds the coins the server asks for. `None` while the server
    /// does not check, or could not yet.
    pub holder: Option<bool>,
}

/// Host: the proved wallets by session. Another computer never gets them.
#[derive(Resource, Debug, Default)]
pub struct SessionWallets(BTreeMap<u64, SessionWallet>);

impl SessionWallets {
    pub fn get(&self, session: SessionId) -> Option<&SessionWallet> {
        self.0.get(&session.0)
    }

    pub fn iter(&self) -> impl Iterator<Item = (SessionId, &SessionWallet)> {
        self.0.iter().map(|(id, wallet)| (SessionId(*id), wallet))
    }

    /// Set or remove the wallet of `session`. `local` is the host's own.
    pub fn set(
        &mut self,
        session: SessionId,
        local: SessionId,
        wallet: Option<SessionWallet>,
        commands: &mut Commands,
    ) {
        if self.0.get(&session.0) == wallet.as_ref() {
            return;
        }
        let mut data = BTreeMap::from([(
            "wallet".to_owned(),
            TelemetryValue::String(wallet.iter().map(|w| w.address.clone()).collect()),
        )]);
        if let Some(holder) = wallet.as_ref().and_then(|w| w.holder) {
            data.insert("holder".to_owned(), TelemetryValue::Bool(holder));
        }
        if session != local {
            data.insert("peer".to_owned(), TelemetryValue::U64(session.0));
        }
        match wallet {
            Some(wallet) => self.0.insert(session.0, wallet),
            None => self.0.remove(&session.0),
        };
        commands.trigger(event(SESSION_WALLET_EVENT, data));
    }

    /// This computer has joined a host, which keeps the wallets from now on.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The session has ended.
    pub fn forget(&mut self, session: SessionId) {
        self.0.remove(&session.0);
    }
}

/// How far this computer's user is with signing in.
#[derive(Resource, Debug, Default, PartialEq)]
pub struct LocalSignIn {
    /// The wallet the host accepted.
    pub wallet: Option<String>,
    /// The page that waits for a signature, for a browser that did not open.
    pub page: Option<String>,
}
