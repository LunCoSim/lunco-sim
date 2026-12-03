//! Scripted-authorization-hook behaviour for [`lunco_core_session::authorize`].
//!
//! Each test uses its own hook registry, so the policies never observe each other.

use std::sync::Arc;

use lunco_command_contracts::SessionId;
use lunco_core_session::{
    AUTHORIZE_HOOK, AuthorityRole, CommandPolicyRegistry, ControlPathRegistry, SessionRbac,
    SessionRegistry, UserSession, authorize,
};
use lunco_hooks::{HookError, HookResult, HookValue, RegisteredHook, ScriptHook};

const A: SessionId = SessionId(1);

fn observer_rbac() -> SessionRbac {
    let mut rbac = SessionRbac::default();
    rbac.sessions.insert(
        A.0,
        UserSession {
            session_id: A,
            username: "Observer".to_string(),
            role: AuthorityRole::Observer,
            authenticated: true,
            token: Some("srv-token-a".to_string()),
        },
    );
    rbac
}

/// The hook only FURTHER restricts a request the built-in gate already allowed.
#[test]
fn scripted_hook_tightens_an_open_command() {
    let hooks = lunco_hooks::HookRegistry::default();
    let reg = SessionRegistry::default();
    let pol = CommandPolicyRegistry::default();
    // No blackout declared: these tests are about the hook, not the control path.
    let paths = ControlPathRegistry::default();
    let rbac = observer_rbac();

    // Baseline (no hook): an OPEN command passes.
    assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, A, "OpenCmd", None).is_ok());

    // A hook that denies exactly "SecretCmd", allows everything else.
    struct DenySecret;
    impl ScriptHook for DenySecret {
        fn invoke(&self, invocation: &lunco_hooks::HookInvocation<'_>) -> HookResult {
            let cap = invocation.args[0]
                .get("capability")
                .and_then(HookValue::as_str)
                .unwrap_or("");
            Ok(HookValue::Bool(cap != "SecretCmd"))
        }
    }
    hooks.register(RegisteredHook {
        id: AUTHORIZE_HOOK.into(),
        backend: "rust".into(),
        deterministic: false,
        hook: Arc::new(DenySecret),
    });

    // Tightened: the OPEN "SecretCmd" is now denied…
    assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, A, "SecretCmd", None).is_err());
    // …other commands the hook allows still pass.
    assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, A, "OpenCmd", None).is_ok());

    // Removing the hook restores the exact pre-hook behaviour.
    hooks.unregister(AUTHORIZE_HOOK);
    assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, A, "SecretCmd", None).is_ok());
}

/// A hook that faults denies (fail **closed**) — a broken security policy must
/// never silently wave requests through.
#[test]
fn faulting_hook_fails_closed() {
    let hooks = lunco_hooks::HookRegistry::default();
    let reg = SessionRegistry::default();
    let pol = CommandPolicyRegistry::default();
    // No blackout declared: these tests are about the hook, not the control path.
    let paths = ControlPathRegistry::default();
    let rbac = observer_rbac();

    struct Boom;
    impl ScriptHook for Boom {
        fn invoke(&self, _invocation: &lunco_hooks::HookInvocation<'_>) -> HookResult {
            Err(HookError("policy crashed".into()))
        }
    }
    hooks.register(RegisteredHook {
        id: AUTHORIZE_HOOK.into(),
        backend: "rust".into(),
        deterministic: false,
        hook: Arc::new(Boom),
    });

    assert!(
        authorize(&hooks, &reg, &rbac, &pol, &paths, A, "OpenCmd", None).is_err(),
        "a faulting authorization hook must fail closed",
    );

    hooks.unregister(AUTHORIZE_HOOK);
    assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, A, "OpenCmd", None).is_ok());
}
