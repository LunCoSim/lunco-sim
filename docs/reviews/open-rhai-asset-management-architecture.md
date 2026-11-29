# Authored asset management and generic asynchronous work

> Status: Design review · Scope: application and Twin asset discovery, transfer,
> preparation, publication, readiness, and UI/CLI workflows. This is the proposed
> target, not a claim that the current runtime implements it.

## Decision

The application asset manager should be an application-owned Rhai service.
`Assets.toml` is a declarative input understood by that service, not a Rust
engine format. Rust must not interpret its filename, dataset keys, recommendations,
source alternatives, recipe names, preparation order, or UI workflow. Native
code provides small reusable capabilities with typed inputs and results. A Twin
can author declarations and recipe libraries; it cannot take over the global
scheduler or redirect another Twin's work.

This is a stronger boundary than adding a Rhai scheduling hook to the current
`DatasetRegistry` and `DatasetRuntime`. That hook is a possible transitional
experiment, not the desired permanent second owner. Replace the manifest-aware
Rust manager, rather than wrapping it with an increasingly large policy API.

| Concern | Authoritative owner |
| --- | --- |
| Manifest discovery, syntax/schema interpretation, diagnostics, catalog identity | Application Rhai asset manager; generic TOML parser in Rust |
| Consent, required/optional selection, source alternatives, retry/backoff schedule, priorities, pipeline DAG and packaging | Application Rhai |
| Native asynchronous request, transport protocol, cancellation, representation-safe streaming/resume, bounded byte accounting | Generic Rust transport |
| Scoped handles, immutable content, atomic file/directory transactions, digest and receipt validation, quota/lease enforcement | `lunco-storage` and existing asset identity owners |
| Raster, geospatial, image, archive, shader and Modelica numerical operations | Native registered operators; no manifest or workflow knowledge |
| Logical asset routes and mount lifetime, required runtime asset admission, render and collision readiness | Native asset resolver and domain consumers; Rhai supplies routes/demand plan, not fabricated availability |
| Workflow state, aggregate progress, errors, actions, settings, developer/CLI tools | Application Rhai; existing authored UI and typed command/query mechanisms |

## Existing mechanisms to reuse

- `lunco-assets-core::TwinRoots::replace_asset_routes` already admits explicit
  scoped logical-to-storage routes. Preserve its containment and mount lease
  semantics; remove the dependency on native `DatasetRegistry::read_twin_asset_routes`.
- `lunco-storage::Storage` supplies generic storage handles and atomic writes.
  Extend it with worker-owned staged publication and streaming digest results
  where needed; do not add direct filesystem primitives to Rhai.
- `lunco-core-runtime::AsyncWorkAdmission` supplies bounded asynchronous
  preparation and owner-scoped result admission. Introduce generic transfer
  admission independent of CPU/GPU work. Do not move worker scheduling mechanics
  or large byte buffers into the interpreter.
- `lunco-scripting-rhai-world::http` currently provides a bounded JSON/text
  connection API for configured Twin presentation programs. Reuse its connection
  authorization and lifecycle concepts; route its implementation through the
  shared transport service instead of creating a second HTTP client.
- `lunco-hooks` and the typed `HookValue` ABI, the application lifecycle-policy
  dispatcher, dynamic Rhai tool libraries, and authored exposure/UI surfaces
  are the orchestration and presentation substrate. Extend generic service/event
  hosting only where required by the asset manager. No JSON internal bridge.
- `lunco-assets-processing` already has registered implementations and native
  raster operations. Retain these algorithms; replace the manifest-shaped
  `ProcessConfig` entry point with operation-specific typed input/output handles
  and parameter contracts. A native operator must not recursively execute a
  recipe or choose a cache/URL/output owner.

## Proposed application service

The service owns an immutable catalog revision per application/Twin scope, plus
an incremental dependency graph and operation state. It runs on the application
lifecycle/command clock, never the simulation clock or a per-frame `on_tick`.
Its state is retired with the source mount. Worker completion events re-enter
the service serially with the exact captured owner and revision; no Rhai code
mutates a live World from a worker thread. The service returns checked generic
actions or invokes typed commands at that boundary.

1. The application policy is bootstrapped from the installed engine asset
   library, before a Twin is mounted. A generic source-admitted event supplies
   a read-only scoped root handle, not a guessed native path.
2. The manager reads `Assets.toml` through a generic bounded text read, parses
   TOML to native typed values, and validates/normalizes declarations in Rhai.
   A missing optional manifest produces an explicit empty catalog. Malformed
   declarations produce a terminal location-aware error; no repeated rescans.
3. Rhai produces logical asset route declarations. The native route owner
   validates identity, conflicts, relative paths and the exact mount lease,
   then atomically publishes routes before `TwinAssetMounted`. This avoids the
   bootstrap cycle of trying to read an asset through its own unresolved route.
4. USD composition and runtime consumers report required logical asset URIs.
   The manager resolves these against the authored catalog and computes a
   dependency closure. Optional recommendations do not hold simulation.
5. A verified prepared artifact is preferred. Otherwise an explicitly declared
   and integrity-pinned prepared bundle can be acquired. If neither is available,
   the policy selects raw source acquisition and an authored preparation graph.
   The submit request is explicit consent for the selected network work; a
   downloaded Twin does not automatically authorize arbitrary network actions.
6. Each completed operation publishes typed facts, wakes dependent nodes, and
   updates the catalog projection. The native runtime loads the artifact via
   its existing logical URI, and the domain owner independently verifies actual
   usability (e.g. DEM decode and resident collision support). Only those facts
   release the corresponding readiness holds.

The only persistent management state is authored declarations, verified receipt
and transfer-checkpoint metadata, and user preferences through the shared settings
owner. Reconstruct transient queues from acknowledged requests/cache facts on
startup; no orphaned worker IDs survive restart. A mount closes by revoking its
leases, cancelling unneeded work, detaching subscribers, and preventing stale
publication. Shared transfers can continue when another live subscriber needs
that exact source. Rebuild activity is distinct from availability of the last
verified artifact.

## Generic native API surface (proposed)

Names below illustrate desired typed semantics, not currently registered commands.
Prefer extending current commands and utilities rather than creating overlapping
ones. `JobId`, `StorageHandle`, `ContentId`, `TransactionId` and `ScopeLease` are
native handles, not strings that Rhai may reinterpret as paths.

| Primitive | Contract |
| --- | --- |
| `storage.resolve(scope, relative, access)` | Contained typed handle, one storage owner |
| `storage.read_text(handle, max_bytes)` | Bounded async read for metadata; explicit I/O error |
| `parse_toml(text)` | Generic typed object and source-position diagnostics, no asset schema |
| `net.request(method, connection, headers, sink, options)` | One admitted HTTP operation; small body or native streaming sink. Native response/status, byte counts, redirect/validator facts and typed errors |
| `net.resume(checkpoint, sink, options)` | Same representation only; verifies durable prefix; no silent use of stale/mixed bytes |
| `storage.hash(handle)` / `storage.stat(handle)` | Async native digest/identity; no large buffers crossing Rhai |
| `storage.stage(scope, expected_outputs)` | Private transaction handles; no partial outputs visible |
| `operator.submit(name, inputs, outputs, params, options)` | Native compute, GPU or archive job; validates operator's typed inputs and declared output handles; progress/completion/cancel |
| `storage.publish(transaction, expected_inventory)` | Verify digests and scope lease, commit atomically; preserve last good artifact or retain recovery evidence |
| `jobs.cancel(id)` / `jobs.subscribe(id)` / `jobs.snapshot()` | Generic ownership, terminal outcomes, bounded/coalesced progress and event delivery |
| `asset_routes.replace(scope, routes)` / `artifact.publish_fact(receipt)` | Register verified generic availability and wake exact consumers. No manifest policy in native resolver |

HTTP supports native GET/HEAD and appropriate explicitly authorized methods for
other consumers; large GET bodies stream to storage without copying through
Rhai. Keep protocol behavior in respective providers. Future FTPS/SFTP can expose
native `stat`, `read`, `list`, and supported resume capabilities behind the same
job/stream contract; do not pretend that all protocols use HTTP verbs. Credentials
are opaque operator-provisioned connection handles; scripts cannot extract
credentials or arbitrary native filesystem access. Retain normal TLS/host-key
verification. Origin changes or alternate mirrors are explicit policy decisions.

Rust validates atomic transfer/resume and failure facts; Rhai chooses which
request to attempt, when to retry, limits/backoff, which approved mirror, and
when to give up. Native I/O has real connect/header/idle deadlines, not a total
body deadline for large downloads. Cancellation interrupts stalled reads and
privately checkpoints a verified prefix, with no partial artifact in the live
route. A valid checkpoint can survive application restart.

## Parallelism and performance

Represent work as a DAG whose nodes are canonical sources, native operator
invocations, and publication transactions. The Rhai service is event-driven;
it schedules all runnable independent nodes, rather than one monolithic worker
per dataset. Rust admits bounded jobs and enforces physical resource limits.

- Network, CPU preparation, and GPU work have separate capacities and ownership.
  A stalled HTTP response cannot consume a CPU preparation or asset-read slot.
- Required scene work precedes optional/background work. Aging/fairness and
  user pause/priority choices are authored policy; maximum concurrency, memory,
  and disk budgets are generic admission limits.
- Coalesce identical raw content/representation requests across recipes and
  scopes to one job with subscribers. One DEM download wakes both elevation and
  normal-map bakes. Other sources continue in parallel. Cancel one subscriber
  without cancelling another. Lock/cache identity is native; ordering is Rhai.
- Acquire independent sources of a multi-input recipe concurrently. Prepare a
  node as soon as its inputs are ready; no wait for unrelated datasets or a
  whole-Twin batch. Serialize only dependencies and conflicting output owners.
- Transfer/hash data once on native workers, reuse verified content identity in
  preparation and receipt keys. Immutable files/admitted leases avoid repeated
  full-source rereads; revalidate on changed identity or explicit integrity audit.
  Bound TIFF decoding to relevant chunks. Do not pass raster buffers into Rhai.
- Emit progress facts at a bounded rate (e.g. 4–10 Hz), plus immediate discrete
  state changes. UI view models update only for changed facts, not each byte or
  frame. Keep control responsive even while the simulation is held.
- The School's measured required raw payload is 802.6 MiB; its four final maps
  total 6.93 MiB. A verified portable prepared bundle can eliminate roughly 99%
  of first-launch network bytes without reducing terrain quality. Receipt
  identity must include the pinned inputs, operator versions, recipe settings,
  and exact output inventory; packaged artifacts verify without requiring raw
  scientific assets. Publication of a distributable bundle is a separate
  authorized packaging/hosting step. Keep raw provenance and explicit rebuild
  available when a researcher wants it.

## Authoring and UX

Keep `Assets.toml` concise and portable for conventional declarations. The Rhai
manager validates it and dispatches recipes from a registered library. A recipe
is an authored graph (possibly generated by a Rhai function) with explicit
inputs, operators, parameters and outputs. Adding a new sequence from existing
operators requires no native rebuild. A new numerical operator alone may need
Rust, Modelica or WESL; it registers typed arguments and results through one
operator registry. Provide a validation/preview command resolving source
closures, output collisions, dependency cycles and expected sizes before work.

Illustrative declaration, not a new finalized schema:

```toml
[apollo15]
name = "Apollo 15 terrain"
recipe = "terrain::prepare_site"
required_outputs = ["terrain/apollo15_dem", "terrain/apollo15/materials/textures/albedo.png"]
# The actual sources, checksums, settings and optional prepared bundle are
# declared here or in a referenced Rhai recipe, not compiled into Rust.
```

Illustrative Rhai recipe:

```rhai
fn prepare_site(inputs, params) {
    let height = operator("geo.crop_dem", [inputs.dem], params.crop);
    let albedo = operator("geo.prepare_albedo", [inputs.ortho], params.albedo);
    let normal = operator("geo.normal_map", [height], params.normal);
    let slope = operator("geo.crop_map", [inputs.slope], params.crop);
    return publish_bundle([height, albedo, normal, slope]);
}
```

The recipe returns graph nodes, not blocking calls; worker results and
transaction handles stay native. A developer can dry-run/explain a graph,
inspect its inferred dependencies and cache keys, run one node, rebuild a
specific recipe, export a verified bundle, or simulate a failed node. The CLI
and desktop execute the same Rhai service/library with a minimal headless host;
there must not be a second native manifest parser or CLI orchestration path.

Use the existing authored HTML/CSS and Rhai UI exposure system. One application
asset-manager surface, with an optional scene-required notice and a nonmodal
background transfer queue, projects the same catalog/jobs. Show:

- Real required/optional counts and unique total bytes, not duplicate source
  bytes; indicate unknown size honestly.
- Connection, queue, transfer bytes/s/ETA, retry reason/attempt, checksum,
  preparation progress, publication, and final consumer readiness separately.
- Pause/resume, cancel per subscriber, retry failed stage, view source, inspect
  receipt and destination, force rebuild, export prepared bundle.
- A verified previous artifact remains usable while a rebuild runs and after a
  failed rebuild. Show both facts, not a false unavailable status.
- On errors provide exact source ID, operator, operation path (safe display
  address), retry decision, and a useful copyable diagnostic. Never promise a
  completion time without observed transfer/step facts.

## Migration and acceptance

1. Extract and validate generic streaming transport, checkpoint, digest,
   transaction and job primitives. Consolidate callers of the existing native
   HTTP clients. Retain fixed `ureq` version/timeout regression evidence. No
   `AssetEntry` dependency at this boundary.
2. Add one application-owned Rhai service contract, typed events/commands, and
   generic pre-mount scoped source reading. Move manifest interpretation and
   route planning into Rhai. Verify native identity and lifecycle gates are
   unchanged; remove the native manifest parser and manifest-specific scan
   paths once readers migrate.
3. Move the DAG and consent/request/priority/retry/cache-selection policy into
   the service. Expose native operators independent of `ProcessConfig`; remove
   the native pipeline interpreter and job-per-dataset manager after cutover.
4. Move catalog read surface and UI/CLI actions to the same Rhai owner. Make
   prepared-bundle acquisition first-class and support independent receipt
   verification. Update all callers and canonical docs/skills together, not a
   long-lived compatibility fallback.
5. Acceptance: use the current production binary in an owned session and
   explicit port. Controlled HTTP fixture must show multiple independent
   requests in flight before release, one request for a shared source, correct
   reuse of a cancelled prefix, changed validator rejection, and correct
   retry/timeout/cancel diagnostic. Test wrong digest, corrupt receipt/payload,
   failed replacement/rollback, close/reopen during work, same source in
   multiple Twins, and malformed manifest. Run School cold raw, prepared-only,
   and warm cache; verify time to first usable terrain, actual terrain cover,
   resident collision support, `GetReadiness`, advancing simulation, and
   manual pause preservation. Compare bytes, phase durations and peak memory
   on the same inputs. Desktop UI and CLI must produce the same result; native
   Windows/macOS and browser capabilities need their own qualification.

The interim plan hook prototype should not be expanded into a second permanent
manifest/recipe broker. Retain only reusable generic improvements that fit the
new boundary, then migrate consumers to the Rhai-owned service in a clean cutover.

## Implementation checklist (working plan; not for commit)

- [x] Generic format parsing and application bootstrap: a pure Rhai catalog
  policy discovers the configured documents, parses TOML through a generic
  typed primitive, normalizes numeric schema values and lowers preparation
  dependencies. The dataset contract no longer parses or discovers the format.
- [x] Generic transfer and storage jobs: updated HTTP implementation; dedicated
  bounded source admission, durable strong-validator resume, checksum streaming,
  application-owned retry/replace decisions, cancellation and atomic publication.
  Bounded HTTP methods are shared with the existing script HTTP connection API.
- [x] Generic preparation operations: Rhai compiles explicit operator arguments
  and stable dependency order; native math and publication retain strong typed
  validation. A custom recipe planner can specialize the admitted plan.
- [x] Shared catalogue and CLI/runtime decisions: both use the same shipped
  catalogue and provisioning policies. Native jobs reserve their work budgets;
  identical representations share verified input facts, and CLI admission
  coalesces shared source jobs before network access.
- [x] Prepared-only admission: leaf and recipe integrity receipts prove actual
  output bytes and source/code identities; pinned source data need not be
  present. Availability is independent of optional active rebuild state.
- [x] Replace manifest-specific core path APIs, remove downloader's CLI/recipe
  traversal, update the owning architecture documentation and authoring skills.
- [ ] Finish the broader reusable stateful Rhai service and generic script-job
  handles (including cross-subscriber cancellation, source alternatives and
  future protocol providers) if extending the current typed native execution
  boundary. Native registry and worker handles still own lifecycle/mechanism.
- [ ] Windowed production acceptance: run the authored download policy and
  School runtime/terrain gate with the rebuilt application, including scope
  retirement and actual UI progress. The GUI build was interrupted at 6.2 GiB
  free to avoid filling the drive. No claim of rendered/physics acceptance.

## Observed validation (2026-11-29)

- Focused native storage/transport/catalog/preparation suites passed.
- CLI and UI dependency-closure `cargo check --locked --offline` passed after
  integrating the five newer remote-main commits. The production asset CLI
  built from this checkout.
- Actual Apollo 15 DEM: 146,373,579 bytes, SHA-256 matches the pinned School
  source declaration. The first slow transfer was interrupted. The new CLI
  resumed at byte 25,174,514 and installed the remaining 121,199,065 bytes in
  152.87 seconds. Early full-response curl comparison was 16,002 B/s;
  subsequent resumed transfer delivered approximately 650–1,000 KiB/s.
- Warm download: 0.11 s. Actual DEM, albedo, normal, and slope preparation:
  0.25 s, 1.34 s, 0.18 s, 0.92 s respectively (2.69 s total, sequential CLI).
- All four pinned artifacts verified with raw files absent (7 MiB prepared
  tree; 0.01 s verification). Changing one generated output byte caused
  verification to fail; restoring it recovered successfully.
- Production CLI with a local paced server: three declarations, two unique
  sources, exactly two requests, peak concurrency two at limit two. A conflicting
  physical destination was rejected before another request was sent.

Keep this working design and follow-up list uncommitted. The canonical docs
describe the implementation rather than the complete proposed service target.
