//! Sign-in with a Solana wallet.
//!
//! 1. [`SignIn`] opens [`page`], a page of this computer, in the user's browser.
//! 2. The page asks the wallet for its address. [`RequestSignIn`] takes it to
//!    the host, which answers with a one-time code.
//! 3. The wallet signs [`sign_in_text`]. [`ProveSignIn`] takes the signature to
//!    the host, which checks it ([`proof`]) and keeps the address in
//!    [`SessionWallets`].
//! 4. A server that sets `coin` then reads how many coins the wallet holds
//!    ([`coin`]).
//!
//! LunCoSim never sees a private key, and never asks for a transaction.

mod coin;
mod page;
mod proof;

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId, Reject, SessionId};
use lunco_core::{on_command, register_commands};
use lunco_core_session::{
    AnswerSignIn, LocalSession, LocalSignIn, NetStatus, NetworkRole, ProveSignIn, RequestSignIn,
    SessionWallet, SessionWallets, SignIn, SignInAnswered, SignInReply, SignOut, SyncApplyGuard,
    THIS_COMPUTER, sign_in_text,
};
use lunco_settings::{AppSettingsExt as _, SettingsSection};
use serde::{Deserialize, Serialize};

/// The section `sign_in` of the server's settings.
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SignInSettings {
    /// The addresses at which users reach this server, `host:port`. A signature
    /// is accepted only for one of them. Empty, only a server of this computer
    /// or of a private network accepts one, at its number.
    pub names: Vec<String>,
    /// The coin a user is asked to hold. Without it nothing is read.
    pub coin: Option<coin::Coin>,
}

impl SettingsSection for SignInSettings {
    const KEY: &'static str = "sign_in";

    fn validate_section(&self) -> Result<(), String> {
        self.coin.as_ref().map_or(Ok(()), coin::Coin::validate)
    }
}

/// The host's side: codes under way and coins being read.
#[derive(Resource, Default)]
struct Host {
    asked: proof::Challenges,
    coins: coin::Reader,
}

/// The user's side: the page and the request it waits for.
#[derive(Resource, Default)]
struct User {
    page: Option<page::Page>,
    waiting: Option<Waiting>,
}

struct Waiting {
    address: String,
    server: String,
    answer: page::Answer,
}

pub struct SignInPlugin;

impl Plugin for SignInPlugin {
    fn build(&self, app: &mut App) {
        app.register_settings_section::<SignInSettings>();
        app.init_resource::<Host>()
            .init_resource::<User>()
            .add_observer(answer_page)
            .add_systems(Update, (serve_page, read_coins));
        register_all_commands(app);
    }
}

fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

// ── The host ────────────────────────────────────────────────────────────────

fn reply(session: SessionId, local: SessionId, reply: SignInReply, commands: &mut Commands) {
    if session == local {
        commands.trigger(SignInAnswered(reply));
    } else {
        commands.trigger(AnswerSignIn { session, reply });
    }
}

#[on_command(RequestSignIn)]
fn on_request_sign_in(
    trigger: On<RequestSignIn>,
    role: Res<NetworkRole>,
    guard: Res<SyncApplyGuard>,
    local: Res<LocalSession>,
    settings: Res<SignInSettings>,
    mut host: ResMut<Host>,
    mut commands: Commands,
) -> Result<Ack, Reject> {
    if matches!(*role, NetworkRole::Client) {
        return Ok(Ack::new(OpId::new())); // the host answers
    }
    let session = guard.0.unwrap_or(local.0);
    let asked =
        proof::accepts_name(&settings.names, &cmd.server, guard.0.is_none()).and_then(|()| {
            host.asked
                .ask(session, &cmd.address, &cmd.server, unix_seconds())
        });
    match asked {
        Ok((code, expires)) => {
            let code = SignInReply::Code { code, expires };
            reply(session, local.0, code, &mut commands);
            Ok(Ack::new(OpId::new()))
        }
        Err(why) => {
            reply(
                session,
                local.0,
                SignInReply::Refused(why.clone()),
                &mut commands,
            );
            Err(Reject::InvalidOp(why))
        }
    }
}

#[on_command(ProveSignIn)]
fn on_prove_sign_in(
    trigger: On<ProveSignIn>,
    role: Res<NetworkRole>,
    guard: Res<SyncApplyGuard>,
    local: Res<LocalSession>,
    mut host: ResMut<Host>,
    mut wallets: ResMut<SessionWallets>,
    mut commands: Commands,
) -> Result<Ack, Reject> {
    if matches!(*role, NetworkRole::Client) {
        return Ok(Ack::new(OpId::new()));
    }
    let session = guard.0.unwrap_or(local.0);
    match host.asked.prove(session, &cmd.signature, unix_seconds()) {
        Ok(address) => {
            let known = host.coins.known(&address);
            let wallet = SessionWallet {
                address: address.clone(),
                holder: known,
            };
            wallets.set(session, local.0, Some(wallet), &mut commands);
            let done = SignInReply::Wallet(Some(address));
            reply(session, local.0, done, &mut commands);
            Ok(Ack::new(OpId::new()))
        }
        Err(why) => {
            reply(
                session,
                local.0,
                SignInReply::Refused(why.clone()),
                &mut commands,
            );
            Err(Reject::InvalidOp(why))
        }
    }
}

#[on_command(SignOut)]
fn on_sign_out(
    _trigger: On<SignOut>,
    role: Res<NetworkRole>,
    guard: Res<SyncApplyGuard>,
    local: Res<LocalSession>,
    mut wallets: ResMut<SessionWallets>,
    mut commands: Commands,
) -> Result<Ack, Reject> {
    if matches!(*role, NetworkRole::Client) {
        return Ok(Ack::new(OpId::new()));
    }
    let session = guard.0.unwrap_or(local.0);
    wallets.set(session, local.0, None, &mut commands);
    reply(session, local.0, SignInReply::Wallet(None), &mut commands);
    Ok(Ack::new(OpId::new()))
}

/// Read the coins of signed-in wallets: at once, and again now and then.
fn read_coins(
    mut host: ResMut<Host>,
    settings: Res<SignInSettings>,
    local: Res<LocalSession>,
    mut wallets: ResMut<SessionWallets>,
    mut commands: Commands,
) {
    if !settings.is_changed() && wallets.iter().next().is_none() {
        return;
    }
    if settings.is_changed() {
        host.coins.set(settings.coin.clone());
    }
    for (session, wallet) in wallets
        .iter()
        .map(|(session, wallet)| (session, wallet.clone()))
        .collect::<Vec<_>>()
    {
        host.coins.want(&wallet.address, Instant::now());
        let holder = host.coins.known(&wallet.address);
        if holder != wallet.holder {
            let wallet = SessionWallet { holder, ..wallet };
            wallets.set(session, local.0, Some(wallet), &mut commands);
        }
    }
}

// ── The user ────────────────────────────────────────────────────────────────

#[on_command(SignIn)]
fn on_sign_in(
    _trigger: On<SignIn>,
    mut user: ResMut<User>,
    mut state: ResMut<LocalSignIn>,
) -> Result<Ack, Reject> {
    let page = page::Page::open().map_err(|error| {
        Reject::InvalidOp(format!("The sign-in page could not be served: {error}"))
    })?;
    let url = page.url().to_owned();
    state.page = Some(url.clone());
    user.page = Some(page); // closes the one before
    user.waiting = None;
    // A browser may take a while to start.
    std::thread::spawn(move || {
        if let Err(error) = webbrowser::open(&url) {
            warn!(
                "[sign-in] no browser opened ({error}); the page is in NetworkStatus.sign_in_page"
            );
        }
    });
    Ok(Ack::new(OpId::new()))
}

fn serve_page(
    mut user: ResMut<User>,
    mut state: ResMut<LocalSignIn>,
    role: Res<NetworkRole>,
    net: Res<NetStatus>,
    local: Res<LocalSession>,
    mut wallets: ResMut<SessionWallets>,
    mut session: Local<(bool, SessionId)>,
    mut commands: Commands,
) {
    // A wallet belongs to one session with one host.
    let client = matches!(*role, NetworkRole::Client);
    if *session != (client, local.0) {
        *session = (client, local.0);
        if client {
            wallets.clear();
        }
        state.wallet = wallets.get(local.0).map(|w| w.address.clone());
        user.page = None;
        user.waiting = None;
        state.page = None;
    }
    let Some(page) = &user.page else { return };
    if page.closed() {
        user.page = None;
        user.waiting = None;
        state.page = None;
        return;
    }
    while let Some(asked) = user.page.as_ref().and_then(page::Page::next) {
        match asked {
            page::Asked::Address { address, answer } => {
                let server = if client {
                    net.endpoint.clone()
                } else {
                    THIS_COMPUTER.to_owned()
                };
                user.waiting = Some(Waiting {
                    address: address.clone(),
                    server: server.clone(),
                    answer,
                });
                commands.trigger(RequestSignIn { address, server });
            }
            page::Asked::Signature {
                signature,
                mut answer,
            } => match &mut user.waiting {
                Some(waiting) => {
                    waiting.answer = answer;
                    commands.trigger(ProveSignIn { signature });
                }
                None => answer.send(Err("Choose the wallet first.".to_owned())),
            },
        }
    }
}

fn answer_page(
    trigger: On<SignInAnswered>,
    mut user: ResMut<User>,
    mut state: ResMut<LocalSignIn>,
    local: Res<LocalSession>,
) {
    match &trigger.event().0 {
        SignInReply::Code { code, expires } => {
            let Some(waiting) = &mut user.waiting else {
                return;
            };
            let text = if proof::is_code(code) {
                Ok(sign_in_text(
                    &waiting.server,
                    &waiting.address,
                    local.0,
                    code,
                    *expires,
                ))
            } else {
                Err("The server's code is not one of LunCoSim.".to_owned())
            };
            waiting.answer.send(text);
        }
        SignInReply::Wallet(wallet) => {
            state.wallet.clone_from(wallet);
            if let (Some(address), Some(mut waiting)) = (wallet, user.waiting.take()) {
                waiting.answer.send(Ok(address.clone()));
                if let Some(page) = &user.page {
                    page.close_after(Duration::from_secs(5));
                }
            }
        }
        SignInReply::Refused(why) => {
            if let Some(waiting) = &mut user.waiting {
                waiting.answer.send(Err(why.clone()));
            }
        }
    }
}

register_commands!(
    on_request_sign_in,
    on_prove_sign_in,
    on_sign_out,
    on_sign_in
);
