//! Generic control-authority transitions.
//!
//! [`SessionRegistry`] is the single owner table. This module provides the
//! reusable transition around it; avatar possession and other controller
//! policies compose the transition with their own producer binding.

use crate::session::{SessionRbac, SessionRegistry};
use bevy::prelude::*;
use lunco_command_contracts::SessionId;
use std::fmt;

/// Optional admission policy for every control claim, including a free target.
/// Unlike the takeover policy this can protect an unattended experiment before
/// any operator owns its endpoint. It can only tighten the existing authority
/// floor; absence preserves normal interactive acquisition.
pub const CONTROL_CLAIM_HOOK: &str = "control.authority.claim";

lunco_hooks::declare_hook! {
    id: CONTROL_CLAIM_HOOK,
    owner: "lunco-core-session",
    description: "Further restrict a control claim before any ownership or camera transaction commits.",
    signature: [ctx: Map],
    output: Bool,
    deterministic: false,
    required: false,
    installable: true,
}

fn claim_policy_allows(
    hooks: &lunco_hooks::HookRegistry,
    registry: &SessionRegistry,
    session: SessionId,
    target: u64,
) -> bool {
    use lunco_hooks::HookValue;
    let facts = HookValue::map([
        ("claimant", HookValue::UInt(session.0)),
        ("target", HookValue::UInt(target)),
        (
            "current_owner",
            registry
                .owner_of(target)
                .map_or(HookValue::Unit, |owner| HookValue::UInt(owner.0)),
        ),
    ]);
    match hooks.invoke_unclassified(CONTROL_CLAIM_HOOK, &[facts]) {
        None => true,
        Some(Ok(HookValue::Bool(allowed))) => allowed,
        Some(Ok(value)) => {
            warn!(
                ?value,
                "control claim policy returned a non-boolean; claim refused"
            );
            false
        }
        Some(Err(error)) => {
            warn!(%error, "control claim policy failed; claim refused");
            false
        }
    }
}

/// The result of a control-authority transition.
///
/// The event carries stable global ids so backend adapters can react without
/// importing avatar policy. `target` is the newly claimed endpoint, or `None`
/// for a release.
#[derive(Event, Clone, Debug, PartialEq, Eq)]
pub struct ControlAuthorityChanged {
    /// Session whose authority changed.
    pub session: SessionId,
    /// Endpoint newly claimed by the session, if this was a claim.
    pub target: Option<u64>,
    /// Endpoints that must stop accepting the previous owner's control.
    pub released: Vec<u64>,
}

/// The host has not heard from the client that controls these endpoints. They
/// must stop acting on its last input; the client keeps its authority over them.
#[derive(Event, Clone, Debug, PartialEq, Eq)]
pub struct ControllerSilent {
    /// Endpoints whose inputs go to rest, as stable global ids.
    pub targets: Vec<u64>,
}

/// Why a session could not claim or release an endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlAuthorityError {
    /// The optional claim-admission policy reserved this endpoint.
    ClaimDenied { target: u64 },
    /// The endpoint is owned by another session and the authored takeover
    /// policy did not approve the transition.
    NotAllowed {
        /// Endpoint being claimed or released.
        target: u64,
        /// Current owner, when the registry has one.
        owner: Option<SessionId>,
    },
}

impl fmt::Display for ControlAuthorityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClaimDenied { target } => write!(
                f,
                "control claim for {target} rejected by {CONTROL_CLAIM_HOOK} policy"
            ),
            Self::NotAllowed { target, owner } => {
                write!(f, "control authority transition for {target} refused")?;
                if let Some(owner) = owner {
                    write!(f, "; current owner is {owner}")?;
                }
                Ok(())
            }
        }
    }
}

/// Claim one stable endpoint for `session` and release the session's previous
/// endpoint. A takeover also releases every claim belonging to the previous
/// owner, preserving the one-active-control relationship represented by the
/// existing [`SessionRegistry`].
pub fn claim_control(
    hooks: &lunco_hooks::HookRegistry,
    registry: &mut SessionRegistry,
    rbac: &SessionRbac,
    session: SessionId,
    target: u64,
) -> Result<ControlAuthorityChanged, ControlAuthorityError> {
    if !crate::session::may_control(hooks, registry, rbac, session, target) {
        return Err(ControlAuthorityError::NotAllowed {
            target,
            owner: registry.owner_of(target),
        });
    }
    if !claim_policy_allows(hooks, registry, session, target) {
        return Err(ControlAuthorityError::ClaimDenied { target });
    }

    let mut released = registry
        .owner_of(target)
        .filter(|&owner| owner != session)
        .map(|owner| registry.release_session(owner))
        .unwrap_or_default();
    released.extend(registry.release_session_except(session, target));
    if registry.claim(session, target).is_err() {
        return Err(ControlAuthorityError::NotAllowed {
            target,
            owner: registry.owner_of(target),
        });
    }

    Ok(ControlAuthorityChanged {
        session,
        target: Some(target),
        released,
    })
}

/// Release every endpoint currently owned by `session`.
pub fn release_control(
    registry: &mut SessionRegistry,
    session: SessionId,
) -> ControlAuthorityChanged {
    ControlAuthorityChanged {
        session,
        target: None,
        released: registry.release_session(session),
    }
}

/// Release one endpoint when it is currently owned by `session`.
pub fn release_control_target(
    registry: &mut SessionRegistry,
    session: SessionId,
    target: u64,
) -> Result<ControlAuthorityChanged, ControlAuthorityError> {
    if registry.owner_of(target) != Some(session) {
        return Err(ControlAuthorityError::NotAllowed {
            target,
            owner: registry.owner_of(target),
        });
    }
    registry.clear_gid(target);
    Ok(ControlAuthorityChanged {
        session,
        target: None,
        released: vec![target],
    })
}

/// Replace a client's ownership table with the host's. Returns the transition when
/// `session` lost endpoints by it, so their holds are released as after any other
/// authority change.
pub fn adopt_host_authority(
    registry: &mut SessionRegistry,
    session: SessionId,
    entries: impl IntoIterator<Item = (u64, SessionId)>,
) -> Option<ControlAuthorityChanged> {
    let mut released = registry.gids_of(session);
    registry.replace_all(entries);
    released.retain(|&gid| !registry.owns(session, gid));
    (!released.is_empty()).then_some(ControlAuthorityChanged {
        session,
        target: None,
        released,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: SessionId = SessionId(1);
    const B: SessionId = SessionId(2);
    const R1: u64 = 0xA1;
    const R2: u64 = 0xB2;

    #[test]
    fn claim_transition_keeps_one_target_and_reports_released_ids() {
        let hooks = lunco_hooks::HookRegistry::default();
        let mut registry = SessionRegistry::default();
        let rbac = SessionRbac::default();

        let first = claim_control(&hooks, &mut registry, &rbac, A, R1).unwrap();
        assert_eq!(first.target, Some(R1));
        assert!(first.released.is_empty());

        let second = claim_control(&hooks, &mut registry, &rbac, A, R2).unwrap();
        assert_eq!(second.released, vec![R1]);
        assert_eq!(registry.owner_of(R1), None);
        assert_eq!(registry.owner_of(R2), Some(A));
    }

    #[test]
    fn a_host_table_reports_only_what_the_local_session_lost() {
        let mut registry = SessionRegistry::default();
        registry.replace_all([(R1, A), (R2, A), (3, B)]);

        // B takes R1, and B's own endpoint 3 is freed.
        let lost = adopt_host_authority(&mut registry, A, [(R1, B), (R2, A)]).unwrap();
        assert_eq!(lost.released, vec![R1]);
        assert_eq!((lost.session, lost.target), (A, None));
        assert_eq!(registry.owner_of(R1), Some(B));
        assert!(adopt_host_authority(&mut registry, A, [(R1, B), (R2, A)]).is_none());
    }

    #[test]
    fn exclusive_claim_refuses_another_session() {
        let hooks = lunco_hooks::HookRegistry::default();
        let mut registry = SessionRegistry::default();
        let rbac = SessionRbac::default();
        claim_control(&hooks, &mut registry, &rbac, A, R1).unwrap();

        assert_eq!(
            claim_control(&hooks, &mut registry, &rbac, B, R1),
            Err(ControlAuthorityError::NotAllowed {
                target: R1,
                owner: Some(A),
            })
        );
    }
}
