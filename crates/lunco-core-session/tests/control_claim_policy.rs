//! Control-claim policy behaviour of [`claim_control`], on a per-test hook registry.
use std::sync::Arc;

use lunco_command_contracts::SessionId;
use lunco_core_session::{
    CONTROL_CLAIM_HOOK, SessionRbac, SessionRegistry, claim_control, release_control,
};
use lunco_hooks::{HookError, HookResult, HookValue, RegisteredHook, ScriptHook};

struct Decision(HookResult);
impl ScriptHook for Decision {
    fn invoke(&self, invocation: &lunco_hooks::HookInvocation<'_>) -> HookResult {
        assert_eq!(
            invocation.args[0].get("target").and_then(HookValue::as_u64),
            Some(42)
        );
        self.0.clone()
    }
}
fn install(hooks: &lunco_hooks::HookRegistry, result: HookResult) {
    hooks.register(RegisteredHook {
        id: CONTROL_CLAIM_HOOK.into(),
        backend: "rust".into(),
        deterministic: false,
        hook: Arc::new(Decision(result)),
    });
}

#[test]
fn claim_policy_reserves_free_endpoints_without_weakening_ownership() {
    let hooks = lunco_hooks::HookRegistry::default();
    let a = SessionId(1);
    let b = SessionId(2);
    let rbac = SessionRbac::default();
    let mut registry = SessionRegistry::default();
    assert!(claim_control(&hooks, &mut registry, &rbac, a, 42).is_ok());
    release_control(&mut registry, a);

    install(&hooks, Ok(HookValue::Bool(false)));
    assert!(claim_control(&hooks, &mut registry, &rbac, a, 42).is_err());
    assert_eq!(registry.owner_of(42), None);

    install(&hooks, Ok(HookValue::Bool(true)));
    assert!(claim_control(&hooks, &mut registry, &rbac, a, 42).is_ok());
    assert!(claim_control(&hooks, &mut registry, &rbac, b, 42).is_err());
    assert_eq!(registry.owner_of(42), Some(a));

    install(&hooks, Ok(HookValue::Bool(false)));
    assert!(claim_control(&hooks, &mut registry, &rbac, a, 42).is_err());
    assert_eq!(registry.owner_of(42), Some(a));
    assert_eq!(release_control(&mut registry, a).released, vec![42]);

    install(&hooks, Err(HookError("broken policy".into())));
    assert!(claim_control(&hooks, &mut registry, &rbac, a, 42).is_err());
    install(&hooks, Ok(HookValue::str("invalid decision")));
    assert!(claim_control(&hooks, &mut registry, &rbac, a, 42).is_err());
    assert_eq!(registry.owner_of(42), None);

    hooks.unregister(CONTROL_CLAIM_HOOK);
    assert!(claim_control(&hooks, &mut registry, &rbac, a, 42).is_ok());
}
