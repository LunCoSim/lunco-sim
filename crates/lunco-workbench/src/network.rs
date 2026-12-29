//! The network state in words, the rows of File → Network, and the Network page
//! of the Settings panel. The networking adapter owns the session; the workbench
//! shows [`NetStatus`] and sends commands.

use bevy::clipboard::Clipboard;
use bevy::prelude::*;
use lunco_core_session::commands::{FollowUserView, JoinServer, LeaveServer, SetUserProfile};
use lunco_core_session::{
    FollowedUser, LocalSession, NetStatus, NetworkRole, PUBLIC_SERVER_ADDRESS, SessionProfiles,
};
use lunco_ui::property_panel::{Rows, change};
use lunco_ui::settings_panel::{OpenSettings, register_settings_page};
use lunco_workbench_core::{MenuCtx, MenuRows, PanelCtx};

const PAGE: &str = "network";
const NO_NETWORKING: &str = "This build has no networking";

/// How the network state reads at a glance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NetTone {
    /// No session.
    Idle,
    /// Hosting or joined.
    Live,
    /// Waiting for the host's answer.
    Waiting,
    /// The session could not start, or it ended.
    Failed,
}

/// The network state in words. `None` when this build has no networking.
pub(crate) fn state(status: &NetStatus) -> Option<(NetTone, String)> {
    if !status.available() {
        return None;
    }
    let failed = !status.last_error.is_empty();
    Some(match status.role {
        NetworkRole::Host => {
            let s = if status.peers == 1 { "" } else { "s" };
            let tone = if failed {
                NetTone::Failed
            } else {
                NetTone::Live
            };
            (
                tone,
                format!("Hosting {} · {} peer{s}", status.endpoint, status.peers),
            )
        }
        NetworkRole::Client if status.connected => match status.host_rate_share {
            // The whole session runs at the pace the server reaches.
            Some(share) => (
                NetTone::Waiting,
                format!(
                    "Connected to {} · server at {:.0}% speed",
                    status.endpoint,
                    share * 100.0
                ),
            ),
            None => (NetTone::Live, format!("Connected to {}", status.endpoint)),
        },
        NetworkRole::Client if failed => (
            NetTone::Failed,
            format!("Not connected to {}", status.endpoint),
        ),
        NetworkRole::Client => (
            NetTone::Waiting,
            format!("Connecting to {}…", status.endpoint),
        ),
        NetworkRole::Standalone if failed => (NetTone::Failed, "Not connected".to_owned()),
        NetworkRole::Standalone => (NetTone::Idle, "Not connected".to_owned()),
    })
}

pub(crate) fn user_name(profiles: Option<&SessionProfiles>, session: u64) -> String {
    profiles
        .and_then(|profiles| profiles.profiles.get(&session))
        .filter(|name| !name.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| format!("User {session}"))
}

/// The rows of File → Network.
pub(crate) fn menu(menu: &mut MenuRows, ctx: &MenuCtx) {
    let status = ctx.resource::<NetStatus>().cloned().unwrap_or_default();
    match state(&status) {
        Some((_, state)) => {
            menu.note(state);
            if !status.last_error.is_empty() {
                menu.note(&status.last_error);
            }
            menu.separator();
            follow_rows(menu, ctx);
            menu.separator();
            session_rows(menu, &status);
        }
        None => {
            menu.note(NO_NETWORKING);
        }
    }
    menu.separator();
    menu.item("settings", "Name and servers…", |ctx| {
        ctx.trigger(OpenSettings { page: PAGE.into() });
    })
    .hint("Your name, the address of a server, and links that invite others");
}

/// Everyone else in the session. Choosing one shows this window what that user
/// sees.
fn follow_rows(menu: &mut MenuRows, ctx: &MenuCtx) {
    let profiles = ctx.resource::<SessionProfiles>();
    let own = ctx.resource::<LocalSession>().map(|local| local.0.0);
    let followed = ctx.resource::<FollowedUser>().and_then(|user| user.session);
    let mut users: Vec<u64> = profiles
        .into_iter()
        .flat_map(|profiles| profiles.profiles.keys().copied())
        .filter(|user| Some(*user) != own)
        .collect();
    users.sort_unstable();
    for user in users {
        let name = user_name(profiles, user);
        let follows = followed == Some(user);
        let session = (!follows).then_some(user);
        menu.item(
            &format!("follow_{user}"),
            format!("Follow {name}"),
            move |ctx| {
                ctx.trigger(FollowUserView { session });
            },
        )
        .check(follows)
        .hint(if follows {
            "Stop following. Moving the camera also stops it.".to_owned()
        } else {
            format!("See what {name} sees, until you move")
        });
    }
}

fn session_rows(menu: &mut MenuRows, status: &NetStatus) {
    match status.role {
        NetworkRole::Host => {}
        NetworkRole::Client => {
            if !status.last_error.is_empty() {
                let address = status.endpoint.clone();
                menu.item("retry", "Try again", move |ctx| {
                    ctx.trigger(JoinServer {
                        address: address.clone(),
                        digest: String::new(),
                    });
                });
            }
            menu.item("leave", "Disconnect", |ctx| ctx.trigger(LeaveServer {}));
        }
        NetworkRole::Standalone => {
            menu.item("join_global", "Connect to the global server", |ctx| {
                ctx.trigger(JoinServer {
                    address: PUBLIC_SERVER_ADDRESS.to_owned(),
                    digest: String::new(),
                });
            })
            .hint(format!(
                "Join everyone on {PUBLIC_SERVER_ADDRESS}. Its scene replaces the open one."
            ));
        }
    }
}

/// What the user typed on the page, until a button uses it. An address that was
/// not changed follows the networking adapter's proposal.
#[derive(Resource, Clone, Default)]
struct NetworkDraft {
    server: Option<String>,
    digest: String,
    invite: Option<String>,
}

/// Put text on the clipboard.
#[derive(Event, Clone)]
struct CopyLink(String);

pub(crate) fn install(app: &mut App) {
    app.init_resource::<NetworkDraft>().add_observer(copy_link);
    register_settings_page(app, PAGE, "Network", page);
}

fn copy_link(link: On<CopyLink>, mut clipboard: ResMut<Clipboard>, mut commands: Commands) {
    let copied = clipboard.set_text(link.event().0.clone());
    let (text, kind) = match copied {
        Ok(()) => ("The link is on the clipboard.".to_owned(), "success"),
        Err(error) => (format!("The link was not copied: {error:?}"), "error"),
    };
    commands.trigger(lunco_notifications_core::ShowNotification {
        text,
        kind: kind.to_owned(),
        secs: 0.0,
    });
}

fn page(rows: &mut Rows, ctx: &mut PanelCtx) {
    // The host that owns the user's profile edits it.
    if let Some(profile) = ctx.resource::<lunco_settings::ProfileSettings>() {
        rows.hint("The name others in the session see").text(
            "name",
            "Your name",
            &profile.username,
            |ctx, name| {
                ctx.trigger(SetUserProfile {
                    username: name.to_owned(),
                });
            },
        );
    }
    let status = ctx.resource::<NetStatus>().cloned().unwrap_or_default();
    let Some((_, state)) = state(&status) else {
        rows.note(NO_NETWORKING);
        return;
    };
    rows.value("state", "Session", state);
    if !status.last_error.is_empty() {
        rows.problem(&status.last_error);
    }
    let draft = ctx.resource::<NetworkDraft>().cloned().unwrap_or_default();
    match status.role {
        NetworkRole::Host => invite_rows(rows, &status, draft),
        NetworkRole::Client => {
            rows.action("leave", "Disconnect", |ctx| ctx.trigger(LeaveServer {}));
        }
        NetworkRole::Standalone => join_rows(rows, &status, draft),
    }
}

fn edit_draft(
    edit: impl Fn(&mut NetworkDraft, &str) + Send + Sync + 'static,
) -> impl Fn(&mut PanelCtx, &str) + Send + Sync + 'static {
    let edit = change(move |draft: &mut NetworkDraft, text: String| edit(draft, text.trim()));
    move |ctx, text| edit(ctx, text.to_owned())
}

fn join_rows(rows: &mut Rows, status: &NetStatus, draft: NetworkDraft) {
    let address = draft.server.unwrap_or_else(|| status.connect_hint.clone());
    rows.heading("Join a server");
    rows.text(
        "server",
        "Server",
        &address,
        edit_draft(|draft, text| draft.server = Some(text.to_owned())),
    );
    rows.hint("The code the host of a private server shows (“WebTransport cert digest”). Leave it empty for any other server.")
        .text(
            "digest",
            "Certificate digest",
            &draft.digest,
            edit_draft(|draft, text| draft.digest = text.to_owned()),
        );
    let digest = draft.digest;
    if address.is_empty() {
        rows.note("Enter the address of a server to connect.");
        return;
    }
    rows.hint("The scene of the server replaces the open one")
        .action("connect", "Connect", move |ctx| {
            ctx.trigger(JoinServer {
                address: address.clone(),
                digest: digest.clone(),
            });
        });
}

/// The links a guest opens. The host cannot know which of its addresses the
/// guest reaches, so the user may change the proposed one.
fn invite_rows(rows: &mut Rows, status: &NetStatus, draft: NetworkDraft) {
    let address = draft.invite.unwrap_or_else(|| status.invite_hint.clone());
    rows.heading("Invite others");
    rows.text(
        "invite",
        "Guests connect to",
        &address,
        edit_draft(|draft, text| draft.invite = Some(text.to_owned())),
    );
    if address.is_empty() {
        rows.note("Enter the address guests should connect to.");
        return;
    }
    let (web, app) = invite_links(&address, status.invite_digest.trim());
    rows.hint("Opens in a browser")
        .action("copy_web_link", "Copy web link", move |ctx| {
            ctx.trigger(CopyLink(web.clone()));
        });
    rows.hint("Opens the desktop app")
        .action("copy_app_link", "Copy app link", move |ctx| {
            ctx.trigger(CopyLink(app.clone()));
        });
}

/// The web and app links to a host. They carry the digest of a self-signed
/// certificate; `lunco_networking::connect_link` reads this format.
fn invite_links(address: &str, digest: &str) -> (String, String) {
    // The host of the public server also serves the browser application.
    let site = PUBLIC_SERVER_ADDRESS
        .rsplit_once(':')
        .map_or(PUBLIC_SERVER_ADDRESS, |(host, _)| host);
    let mut web = format!("https://{site}/?connect={address}");
    let mut app = format!("luncosim://connect?address={address}");
    if !digest.is_empty() {
        web.push_str(&format!("#{digest}"));
        app.push_str(&format!("&digest={digest}"));
    }
    (web, app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_invite_link_carries_the_digest_of_a_private_host() {
        let (web, app) = invite_links("10.0.0.2:5888", "abc");
        assert!(web.ends_with("/?connect=10.0.0.2:5888#abc"));
        assert_eq!(app, "luncosim://connect?address=10.0.0.2:5888&digest=abc");
        let (web, app) = invite_links("10.0.0.2:5888", "");
        assert!(web.ends_with("/?connect=10.0.0.2:5888"));
        assert_eq!(app, "luncosim://connect?address=10.0.0.2:5888");
    }
}
