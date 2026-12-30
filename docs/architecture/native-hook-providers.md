# Native hook providers

> Status: Active · Audience: engine, Twin and native-provider authors

A hook has one typed contract, declared with `lunco_hooks::declare_hook!`, and one call path. A Rhai policy normally implements it. A **native provider** is a library that a Twin approves, for
trusted computation that is too heavy for Rhai. See [hook policies](hook-policies.md) for the contract.

| Provider | Installed by | For |
|---|---|---|
| Rhai policy | the policy manifest of the application or Twin | policy, routing, lifecycle, authored behaviour |
| Native provider | `[[native_plugins]]` in `twin.toml` | expensive or platform-specific computation behind an existing hook |

- `lunco-hooks-plugin-api` holds the C ABI and the typed wire helpers.
- `lunco-hooks-native` loads libraries, checks them and unloads them. It is an opt-in feature of the application.
- `lunco-hooks` owns the contracts and does not contain the loader.

## Approval and lifecycle

```toml
[[native_plugins]]
id = "chrono-terrain"
path = "plugins/libchrono_terrain.so"
enabled = true
```

> **A native library runs with the full rights of the program.** The checks below are not a sandbox. Before you accept Twins from untrusted people, add signatures, provenance and isolation by the operating system.

- The path is relative to the Twin and must stay inside it, also through symbolic links and junctions. USD and Rhai cannot load a library.
- Providers load before the Twin's policies start. When the Twin closes, its lifecycle policy runs first, then its providers are removed, then its policies.
- A load is all or nothing. Refused: a malformed descriptor, another ABI version, an unknown or non-installable hook, a determinism mismatch, a duplicate capability, a missing callback and an occupied hook.
- A failure of an optional provider appears in the Twin's diagnostics. The hook's owner decides whether a missing implementation is valid or a fault.
- An old provider cannot remove a newer implementation of the same hook.

## The native boundary

An ABI v2 callback receives one bounded binary invocation and writes one value to a buffer of the host. Decode it with `decode_invocation`; it has `arguments` and `runtime_context`. `f64` bits are preserved.

A provider must not:

- keep the input or output pointers after it returns,
- let a panic or exception cross the C ABI,
- change the ECS or USD. It returns a value; the host checks it and the hook's owner applies it.

## Adding a hook for a heavy domain

Declare the hook at its real owner first, with a real consumer and the smallest typed contract. There is no terrain hook yet. The right place for one is the pure bake step in `lunco-terrain-bake`: a typed request in,
a checked height grid out. `lunco-terrain-core` and `lunco-terrain-surface` do not host plugins.

`list_hooks()` and `DiscoverSchema.hooks` show each hook's owner, parameters, output, determinism, installability and active implementation.
