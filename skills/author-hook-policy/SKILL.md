---
name: author-hook-policy
description: Declare, write, install, inspect or test a Rhai hook policy - a decision that a Twin or the application can change without recompiling. Use for "let the Twin decide", "make this rule configurable", "declare_hook!", "bind_policy", "policy_status reports a failure", "add a policy to index.toml", or for policies such as twin.lifecycle, camera.follow, physics.initialization and workbench.perspectives.twin. Not for reusable functions that a script calls by name (use author-rhai-tool), mission sequences (use author-scenario) or control equations (use Modelica).
---

# Author a hook policy

A hook is a function-shaped decision seam. The Rust owner supplies typed facts and consumes the answer; a Rhai
policy decides. The contract (layers, failure rules, manifest flags, the shipped seams) is
[hook-policies.md](../../docs/architecture/hook-policies.md). Read it first.

Read when needed:

- [references/owner-seams.md](references/owner-seams.md): you work on Twin lifecycle, asset menus, physics or
  scene admission, scene cameras, perspectives or recipe planning.
- [native-hook-providers.md](../../docs/architecture/native-hook-providers.md): the decision needs an expensive
  or platform-specific native implementation.
- [`rust-rhai-modelica-boundary`](../rust-rhai-modelica-boundary/SKILL.md): you are not sure that it is a hook.

## 1. Check that it is a hook

Use a hook for a choice that can differ by application, Twin, scene, deployment or user: lifecycle, selection,
routing, presentation, permission. Look in `list_hooks()` first; the seam may exist.

Do not use one for continuous math, kinematics, dynamics, invariants or hot loops. Those stay in Rust or
Modelica.

**Every hook review records these seven items.** Write them down before you add a Rust branch, and put them in
the handoff:

1. **Owner**: the crate that declares the hook and acts on the answer.
2. **Inputs**: each fact, its type and unit. No process-local ECS id in a deterministic policy.
3. **Output**: the type, and the code that validates and consumes it. An answer that nobody reads is a defect. A
   pure notification returns `Unit`.
4. **Installation scope**: application, Twin or scene.
5. **Lifecycle**: when it is called, in which cycle and phase, and what retires it.
6. **Failure**: `required` or optional, and what the owner does on a missing, faulting or malformed policy.
7. **Production Rhai test**: a scene or script test with a valid answer and a rejected one.

## 2. Declare the seam at its owner

Put one `declare_hook!` beside the decision function. It is collected at link time; there is no list to edit.

```rust
lunco_hooks::declare_hook! {
    id: MY_HOOK,
    owner: "my-owner",
    description: "Choose a generic engine action from authored facts.",
    signature: [ctx: Map],
    output: String,
    deterministic: false,
    required: false,
    installable: true,
}
```

- `deterministic: true` only when the same inputs must give the same answer on every peer.
- `required: true` only when the mechanism cannot work safely without a policy.
- An answer may be a rich action plan (`Map`, `Array`, nested `Array<Map>`). The owner validates the whole plan
  before it applies any of it.
- Scheduled or asynchronous work captures `runtime_context` before dispatch, keeps it to completion, and
  drops a stale answer before publication.

## 3. Write and install the policy

Put the function in `assets/scripting/policy/<name>.rhai` and add an entry to
`assets/scripting/policy/index.toml`:

```toml
[[policies]]
hook = "my.hook"
source = "my_policy.rhai"
entry = "decide"
deterministic = false
required = false
```

- For one Twin, add a manifest with `kind = "lunco.policy.v1"` and `scope = "twin"` inside the Twin root. It
  lists only what it replaces. A Twin manifest with records needs its own `[startup]` source and entry.
- The manifest is found in the Twin's indexed file list. After adding a file, open the Twin again; activation
  does not rescan the folder.
- `skip_when_hook_unavailable = true` only covers a hook whose owner is not in this build. It does not hide a
  source, compile or activation error, and a required policy cannot use it.
- Pass each helper only the fields it reads. Passing the whole fact map again and again copies it.
- A policy that is valid in one cycle reads `runtime_context` and rejects the others.

For a quick experiment use `bind_policy(id, entry, source)`, and `unbind_policy` to remove it. It changes only
the caller's own layer and cannot claim determinism. It does not bring back the authored policy: reload the
manifest for that. To replace a Twin policy, call from the Twin (`RunRhaiToolHook` with a Twin-scoped tool); an
application REPL cannot. A policy written in USD is changed in USD.

## 4. Inspect and test

| Call | Tells you |
|---|---|
| `list_hooks()` | parameters, output, owner, binding, `deterministic`, `required` |
| `policy_status()` | load failures, `unavailable` policies, the last Twin lifecycle result |
| `invoke_hook(id, [args])` | the answer; it separates an unavailable hook from one that faults |

Test in an authored production scene or script test ([`author-rhai-tests`](../author-rhai-tests/SKILL.md)):

- the declared signature, a successful binding and call;
- a missing policy, a malformed answer, and a refused deterministic inline binding;
- exact unbinding, and Twin close or replacement;
- the real owner path, not only `invoke_hook`, and one call from a wrong cycle.

[`test_hook_policies.rhai`](../../assets/scripting/tests/test_hook_policies.rhai) is the model to copy. Rust tests
cover only `HookValue` conversion and the registry.

## Traps

- A failed replacement does not leave the older policy active. Read `policy_status()` after every reload.
- A policy reload must not reload the scene, reset a visited layout or advance held physics.
- Do not add a policy list, a second startup path or a `std::fs` read in Rust. The asset layer resolves policy
  files.
- Do not build hook ids from data. Put the selector in the facts, as `physics.initialization` does with
  `facts.policy`.

## Handoff

Report the seven items above, the manifest and source files, the reflected signature from `list_hooks()`, and
the test with its verdict.
