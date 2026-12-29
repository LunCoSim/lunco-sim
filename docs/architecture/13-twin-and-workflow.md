# 13 — Twin and Workflow

> Status: Active · Audience: contributors working on Twins, persistence, and workflow (§3a is flagged aspirational inline)
>
> **Twin** is LunCoSim's top-level persistent artifact: a folder of related
> domain-standard files plus a tool-specific manifest. This doc defines
> what's in a Twin, how it loads/saves, how users work inside and outside
> a Twin, and how cross-document references survive edits.

## Contents

- [1. What a Twin is](#1-what-a-twin-is)
- [1a. Three modes: File, Folder, Twin](#1a-three-modes-file-folder-twin)
- [1b. What's in a Twin — Documents, file references, endpoints](#1b-whats-in-a-twin--documents-file-references-endpoints)
- [2. Structure inside a Twin — flexible](#2-structure-inside-a-twin--flexible)
- [3. The `twin.toml` manifest](#3-the-twintoml-manifest)
- [3a. Twin is the simulation control surface — ASPIRATIONAL (not yet built)](#3a-twin-is-the-simulation-control-surface--aspirational-not-yet-built)
- [4. Orphan documents — working outside a Twin](#4-orphan-documents--working-outside-a-twin)
- [5. Session state — separate from Twin content](#5-session-state--separate-from-twin-content)
- [5a. Journal — `lunco-twin-journal` subsystem](#5a-journal--lunco-twin-journal-subsystem)
- [6. Startup flow](#6-startup-flow)
- [7. Creating a new Document — unified across types](#7-creating-a-new-document--unified-across-types)
- [8. Save, load, move, rename](#8-save-load-move-rename)
- [9. Reference strategies — the "hybrid" default](#9-reference-strategies--the-hybrid-default)
- [10. External libraries](#10-external-libraries)
- [11. Git and collaboration edge cases](#11-git-and-collaboration-edge-cases)
- [12. App composition and startup](#12-app-composition-and-startup)
- [13. Future: live-collab Twins](#13-future-live-collab-twins)
- [14. See also](#14-see-also)

## 1. What a Twin is

A **Twin** is a directory containing the full persistent state of one
simulated system — a lunar base, a rover test rig, a satellite
constellation, an electrical subsystem study. On disk:

```
my_lunar_base/              ← a Twin
├── twin.toml               ← tool manifest (the only file required to BE a Twin)
├── ... (domain-standard files — structure is flexible)
└── .lunco/                 ← local settings + workspace.json (gitignored)
```

### The two-file strategy

A Twin separates **tool configuration** from **system modeling** into
different file formats. Each format does what it's best at:

| File kind | Format | Owns | Interop |
|-----------|--------|------|---------|
| Tool manifest | TOML (`twin.toml`) | Paths, UI preferences, reference strategy, environment selection | None expected — tool-specific |
| System structure | SysML v2 (`.sysml`) | Parts, ports, connections, requirements, verifications | Full — any SysML v2 tool (Cameo, OpenMBEE, etc.) |
| Behavior | Modelica (`.mo`) | Equations, dynamics, parameters | Full — Dymola, OMEdit, OpenModelica |
| Geometry | USD (`.usda` / `.usdc`) | Scenes, meshes, materials, transforms | Full — Omniverse, Blender, USDView |
| Missions | RON/YAML (`.mission.ron`) | Timeline, events, maneuvers | Custom for now |

**Interop principle:** Each domain-standard file MUST contain only that
domain's standard syntax. No LunCoSim-specific annotations inside `.sysml`,
`.mo`, or `.usda` files. Tool-specific configuration lives in `twin.toml`
(or per-user state under `.lunco/`). This guarantees lossless round-trips
with external domain tools — a `system.sysml` opens cleanly in Cameo
because it's pure SysML v2, not SysML-with-LunCoSim-dialect.

The Twin manifest (`twin.toml`) is like `.vscode/settings.json`,
`Cargo.toml`, `.unity` project files, or `.git/config` — tool-specific
by design, not expected to round-trip through external tools. This is
the standard separation used by every mature engineering / creative
software stack.

Conceptually: a Twin is to LunCoSim what a project is to an IDE, a scene
is to a game engine, a stage is to Omniverse. It's the **unit of
saving, versioning, sharing, and opening**.

The word *Twin* reflects the "digital twin" ethos in `principles.md`: a
Twin is the best LunCoSim can reconstruct of a real (or designed) system.

### Twins use other Twins

`[[dependencies]]` names another Twin whose files this Twin uses, as a Cargo
crate names another crate:

```toml
[[dependencies]]
name = "griffin"
uuid = "2f6c1c0e-6d0e-4a53-9f0a-7f3f4c1e9b21"  # optional; checked when given
path = "../griffin"                             # may lead outside this Twin
```

A Twin kept in a folder of this one, such as an engine of a rover, is used in the
same way: `path = "./engine"`.

Every USD layer, Rhai import and script command of this Twin then addresses
the other one by that name:

```usda
def Xform "Lander" (prepend references = @twin://griffin/lander.usda@) {}
```

```rhai
import "twin://griffin/tools/masses" as masses;
```

- **A name belongs to the Twin that declares it.** Griffin uses its own names
  for its own dependencies, so two Twins may call different Twins `engine`. A
  dependency of a dependency is not reachable by name until this Twin declares
  it too.
- **A dependency brings files only.** Its settings, UI, tools, native plugins
  and default scene do not start with the Twin that uses it. The datasets in
  its `Assets.toml` are listed and downloaded into its own folder, as when it
  is open.
- **It is read-only here.** `SaveDocument`, Save-As and `WriteUsdLayer` refuse
  its files; open the Twin itself to edit them. A dependency stored inside
  this Twin's folder is part of it and stays editable.
- **Problems are visible.** A missing folder, a folder without `twin.toml`,
  another UUID than declared, a repeated or invalid name, two folders holding
  the same Twin, and Twins that depend on each other are errors in Recent
  Events (`TWIN_DEPENDENCY_UNUSABLE`), in `GetDiagnostics` under
  `twin-dependencies`, and in `ValidateTwin`. The Twin opens and the other
  dependencies work; a scene that uses the name reports the missing layer and
  where to declare it.
- **The command fills in the entry.** In the Twin's folder,
  `luncosim twin add ../griffin` writes name, UUID and path, and refuses an
  entry that would not work. `luncosim twin status` lists every Twin in use, its
  folder and its problem; `--json` and the `ReadTwinDependencies` query give the
  same to programs.
- **Not carried yet:** a host refuses a Twin with dependencies, because clients
  receive the files of its folder only, and `ExportTwin` packs only that folder.
  The browser build does not read them.

#### Twins from a Git repository or a zip archive

An entry takes `git` in place of `path`, with one of `rev`, `version` and
`branch`:

```toml
[[dependencies]]
name = "griffin"
uuid = "2f6c1c0e-6d0e-4a53-9f0a-7f3f4c1e9b21"
git = "https://github.com/LunCoSim/griffin"
version = "1.2.0"
```

| Key | Meaning |
|---|---|
| `rev` | A tag, or a full commit of 40 characters |
| `version` | The lowest version tag (`v1.2.0` or `1.2.0`) that is at least this one and compatible with it, as in Cargo. Twins that ask one repository for compatible versions share the lowest that satisfies all of them |
| `branch` | The commit the branch has when it is locked |
| `subdir` | Folder of the Twin in the repository or archive. Without it the Twin is found by `uuid`, or is the whole of it |

`zip` takes a published archive instead, and needs no `git` on the computer:

```toml
[[dependencies]]
name = "griffin"
zip = "https://example.org/griffin-1.2.0.zip"
```

The address is `https://` or `file://` and names one version, for example
`https://github.com/OWNER/REPOSITORY/archive/refs/tags/v1.2.0.zip`. When
everything in the archive lies in one folder, as GitHub packs it, that folder is
left out of the paths. An archive that needs a login, a password-protected one and
one with unsafe file names are refused.

```sh
luncosim twin add https://github.com/LunCoSim/griffin --version 1.2.0
luncosim twin add https://example.org/griffin-1.2.0.zip
luncosim twin fetch              # download what twin.lock names
luncosim twin fetch --yes        # also accept addresses that are new here
luncosim twin update --dry-run   # what is newer; without the flag, take it
luncosim twin update griffin     # only this one
```

- **`twin.lock` fixes the files.** `fetch` writes it next to `twin.toml`: for
  every request in the whole chain, the full commit or the SHA-256 of the archive,
  and a hash of its files. Keep it in version control. A commit in it stays, also
  for a branch, and other files than the recorded ones are refused. An archive that
  was packed again with the same files is accepted. Only the lock file of the opened
  Twin counts.
- **Opening never downloads.** It reads `twin.lock` and the cache, so it works
  without a network. What is missing is a problem that names `twin fetch`.
- **Only `twin update` takes something newer:** the newest commit of a branch, the
  newest compatible version, and what is at the address of an archive now. A `rev`
  stays; change it in `twin.toml`. An update that would leave an unusable
  dependency writes nothing.
- **A new address is confirmed once.** `fetch` lists the ones that
  `twin.lock` does not name and stops; `--yes` accepts them, and what they use in
  turn.
- **Downloads are shared and never change.** The files lie in
  `<cache>/twins/source/<commit or SHA-256>`, read-only, for every Twin on this
  computer. Datasets of a downloaded Twin go to `<cache>/twins/data/…`; `fetch`
  downloads them too, except with `--no-data`.
- **A `path` in a downloaded Twin stays in its repository or archive.** One that
  leads out of it is an error.
- **One Twin has one version.** Two entries that need different downloads of it
  are an error that names both; `twin override` can settle it on this computer.
- **The installed `git` reads repositories**, so private repositories use the access
  it already has, and it never asks for a password. Addresses are `https://`,
  `ssh://`, `git@host:…` or `file://`, without a password in them. Nothing from
  the repository is run. Links and submodules are left out, and a repository
  that keeps files in Git LFS is refused.

#### A local folder instead

To work on Griffin and this Twin together, use another folder for it on this
computer, for this project:

```sh
luncosim twin override griffin ~/dev/griffin   # until it is removed
luncosim twin override griffin --remove
luncosim --twin . --twin-override griffin=/work/griffin   # one run
luncosim --twin . --no-twin-overrides                     # as everybody else
```

The override is a line in `.lunco/settings.json`; `twin.toml` does not change.
LunCoSim puts a `.gitignore` in `.lunco/` so that it is not committed. There is
no override for the whole computer.

When the work is committed and pushed, `luncosim twin pin griffin` writes the
commit of that folder into `twin.toml` as `git` and `rev`, locks it and removes the
override. It refuses changes that are not committed or not pushed. It does the
same for a dependency declared with `path`.

- It replaces the Twin everywhere in the graph, also where another dependency
  uses it. A Twin that only a dependency uses has the name that `twin status`
  prints, such as `griffin+engine`; its UUID works too.
- Only the overrides of the opened Twin count, never those of a Twin it uses.
- A missing folder, another UUID or a name that nothing uses is an error. The
  declared folder is not used in its place.
- Each override in use is in Recent Events (`TWIN_OVERRIDE_ACTIVE`), in
  `twin status`, and in the output of `luncosim test` and `test-twin`.

`lunco_twin::TwinDependencies` reads the graph when the Twin opens,
`lunco_workspace::dependency_fetch` downloads, and
[`TwinRoots`](55-scene-addressing-and-roots.md) mounts it. The gate is
`assets/scenes/tests/twin_dependencies/site/runner.usda`.

A Workspace (the editor-session layer — see
[`01-ontology.md`](01-ontology.md) § 4e) can have multiple unrelated
root Twins open at once, each with its own recursive tree. That's how
users compose views across projects that live in different folders on
disk.

`OpenTwin`, `OpenFolder`, and `CreateTwin` replace the workspace only after
the candidate scan succeeds. Replacement drains each outgoing `TwinClosed`
handler and closes every open document through `CloseDocument` before
registering the new Twin or publishing `TwinAdded`. This includes loose files,
library editor documents, and untitled drafts; replicated documents follow
their replication session. Reopening the same Twin follows
the same teardown and fresh admission; it does not reuse resident documents.
`AddTwin` and `AddFolderToWorkspace` remain explicitly additive. A rejected
replacement leaves the current Twin and its documents intact.

The active Twin's status lifetime includes discrete history, progress handles,
and terminal outcomes. `lunco-status-core` retires all three on active
`TwinClosed`, so the replacement's status strip and popup cannot fall back to
outgoing information. Monotonic publication counters are retained, and late
outgoing handle completions cannot retire replacement work. Closing a
non-active Twin leaves the active status intact.

`TwinRoots` keeps the exact mount authority inside Rust asset ownership. Twin
lifecycle facts and Twin policy actions contain neither that authority nor the
workspace `TwinId`; the typed runtime keeps the owner privately and the Rust
command bridge binds it to reflected identity fields. Application-level scene
selection may use the workspace `TwinId` to address a Twin. Twin source queries use the stable
`twin://<source-identity>/<relative-path>` address, and `twin_source_identity()`
returns only its source component. A manifest UUID supplies the durable form,
`uuid-<simple-uuid>`; older manifests and plain folders without a UUID use the
encoded display component. That fallback remains stable only while the display
name stays the same. A remount receives a fresh internal mount authority so
late Bevy asset reads cannot bind to another source; for an unchanged source
identity, the canonical URI remains stable. Two live roots cannot claim one
source identity: the second admission fails with a typed duplicate-identity
error. See
[source URI ownership](55-scene-addressing-and-roots.md#3-stable-source-uris-and-internal-mount-leases).
Twin-scoped reflection reads, typed results, and diagnostics omit workspace
Twin selectors and translate mount-local authorities to stable source
identities. App-scoped scripts may use workspace Twin IDs; no script scope
receives the internal mount authority.
Catalog preflight also carries the discovered asset's admitted Twin root into
the existing composition validator. Its filesystem path alone cannot resolve
authored `twin://` reference arcs. Retired scan generations cannot publish
into the replacement catalog.
Document views also retire from inactive perspective snapshots. Each document's
close owner emits `CloseTab`; the layout owner removes that instance from both
the live dock and cached docks, preventing old source/Modelica placeholders
from returning on a later perspective switch.

A newer replacement request discards superseded folder scans. Once its valid
candidate is admitted, outgoing `TwinClosed` handlers also retire any loading
scene owner, cancel queued preparation and fence running results before the
new scene mounts. Replacement does not wait for the outgoing scene to finish.
Deferred collision-hook installation discards colliders already retired by
scene teardown; it cannot mutate an outgoing collider after its removal.
Preview admission validates the pinned document owner before allocating a
stage or asset authority. Local previews retain the exact Twin's document
lease, so closing a preview cannot unregister that Twin's shared authority.
Twin scene, SysML, and Modelica loading validate the exact requested asset
authority against the admitted Twin root. Another preview mount for that
folder does not change the identity of the replacement Twin's authority.
The windowed `scripts/api/test_twin_loading_replacement.py` gate chooses a
recent Twin through the File menu during a pending scene load; its Rhai verdict
checks document retirement, replacement projection, and invalid-candidate
preservation. The driver requires that loading still be pending at the menu
gesture and captures both the open menu and the settled replacement.

Individual Twin closure retires the documents whose admitted runtime owner is
that Twin, with other open Twins left intact. Domain owners cancel or fence pending
work at `TwinClosed`; a late result cannot reopen a retired editor session.
Shared source libraries, immutable asset caches, user settings, and application
registrations retain their application lifetime. Documents restored from a
Twin's `.lunco/workspace.json` are admitted under that Twin, so they are saved
back to it and retired with it. Scene restart refreshes scene
execution without closing the Twin's editable documents.

## 1a. Three modes: File, Folder, Twin

LunCoSim mirrors VS Code's tri-modal model. Users opt into progressively
more structured experiences without ceremony:

| Mode | What you open | What you get | What you don't |
|------|---------------|--------------|----------------|
| **Single File** (orphan) | `balloon.mo`, `scene.usda`, ... | Editor for that one file. Save in place. | No library / file tree. No cross-document tooling. |
| **Folder** | `my_models/` (no `twin.toml`) | Temporary workspace indexing files directly in the folder; open other files explicitly in tabs. | No authored Twin or project settings. No registered external libraries. No automatic cross-reference rewriting. |
| **Twin** (full project) | `my_base/` with `twin.toml` | Library browser with categorization, cross-reference tracking, app-aware rename with preview, explicit-save workflow, external library linking, workspace presets, environment config, reference-repair flow. | *(the full experience)* |

| VS Code analog | LunCoSim mode |
|----------------|---------------|
| Open File | Single File (orphan) |
| Open Folder | Folder (no `twin.toml`) |
| Open Workspace (`.code-workspace`) | Open Twin (`twin.toml`) |

**Promotion is always one click.** File → **Save as Twin...** upgrades
the current orphan or folder into a full Twin by writing a `twin.toml`
manifest and registering content. No migration required — the files
don't move.

## 1b. What's in a Twin — Documents, file references, endpoints

Following Unix convention, **every file in a Twin is just a file**.
We classify them by *how they're edited*, not by where they live:

| Kind | Editable inside LunCoSim? | How user edits | Examples |
|------|---------------------------|----------------|----------|
| **Document** | Yes — typed ops, undo/redo | LunCoSim panels (CodeEditor, Diagram, ParameterInspector, ...) or external domain tool | `*.mo`, `*.usda`, `*.sysml`, `*.mission.ron` |
| **Text source** | Yes — source buffer with Save / Save & Update | Source Editor; Twin-relative file identity | `*.rhai`, `*.wesl` |
| **File reference** | No — opaque container | External tool only (Photoshop, Blender, a text editor) | `*.png`, `*.glb`, `*.wav`, `*.pdf`, `*.md` |
| **Endpoint** *(future)* | N/A — remote, live | Connection config in `twin.toml`; not stored in Twin | FMI slave URL, telemetry stream, Nucleus server |

`OpenTwinSource { twin_root, relative_path, pinned, focus, line }` opens an editable
Twin-relative source buffer, at `line` when it is given. `SaveSourceText { twin_root, relative_path, text,
update }` saves that buffer; the command accepts only a registered Twin and a
file already open in its Source Editor. `update = true` reopens the saved asset
through the normal file owner so its Rhai or shader source is reloaded. Domain
documents such as Modelica and USD continue to use their own editors
and document journals for normal authoring. A Twin `.usda` layer can also be
opened explicitly in the Source Editor for precise authored-text changes; that
path saves the selected layer text instead of serializing the composed USD
document.

Most files the user creates during normal engineering work (models,
scenes, missions, requirements) are Documents. Assets referenced by
those Documents (textures on a material, mesh for a prim, PDF in
requirements) are file references — the Twin tracks them for
dependency listing and broken-reference detection, but LunCoSim does
not expose ops for editing them. Open a PNG in your image editor of
choice; save it; the Twin picks up the change.

Endpoints — live resources the Twin *references* but doesn't contain
— are an explicit future concern (see `10-document-system.md` § 2a).
We name the category now so we know not to stretch "Document" to
cover it; the abstraction is deferred until FMI and Nucleus land and
we can ground it in two concrete examples.

### `DocumentKindRegistry` — plugin-driven kind classification

The set of registered Document kinds is **open**, not a closed enum.
Each domain crate registers its own kind on plugin `build()` —
matches the same plugin-driven pattern used by `UriRegistry` (URIs)
and `BackendRegistry` (cosim backends). The registry lives in
`lunco-twin` behind an optional `bevy` feature so headless callers
(CLI tools, batch pipelines) keep zero-Bevy footprint.

```rust
// In a domain plugin's build()
let mut registry = app
    .world_mut()
    .resource_mut::<DocumentKindRegistry>();
registry.register(
    DocumentKindId::new("modelica"),
    DocumentKindMeta {
        display_name: "Modelica Model".into(),
        extensions: vec!["mo"],
        can_create_new: true,
        default_filename: Some("NewModel.mo"),
        uri_scheme: Some("modelica"),
        manifest_section: Some("modelica"),
    },
);
```

Consumers iterate the registry (File → New menu, `OpenFile`
classification, Twin panel's per-domain `BrowserSection`s,
`twin.toml` section dispatch) rather than matching a fixed enum. Adding a new
domain (USD, SysML, Julia, ...) is one new crate registering itself
— **no central edits** to `lunco-twin`, `lunco-workbench`, or any
other domain crate. Matches AGENTS.md §4 "Hotswappable Plugins"
mandate.

The registry is also the creation inventory. `DocumentKindRegistry::creatable`
filters `can_create_new` kinds and orders them by display name, so File → New
and the default `Ctrl+N` command share one source of truth. In the current
production composition, USD Stage and Modelica Model are the registered
authorable document kinds. Rhai, BTXML, and WESL remain source assets handled
by the shared source editor; they do not have a standalone document-creation
owner or lifecycle, so they are not fabricated as New entries. Generated
libraries and composed outputs are likewise read-only/non-creatable until an
owning domain registers a complete creation and save contract.

## 2. Structure inside a Twin — flexible

There is **no required folder structure** inside a Twin. Documents can
live wherever the user wants:

```
my_lunar_base/
├── twin.toml                       ← tool config (LunCoSim-specific)
├── system.sysml                    ← SysML system structure + requirements (standard)
├── requirements.sysml              ← more SysML (user's choice to split files)
├── balloon.mo                      ← Modelica at top level, fine
├── electrical/
│   ├── package.mo                  ← Modelica package (user's choice)
│   ├── battery.mo
│   └── solar_array.mo
├── thermal/
│   └── radiator.mo
├── main_scene.usda                 ← USD scene at top level, fine
├── scenes/
│   └── habitat_interior.usda
├── missions/
│   └── day1.mission.ron
├── connections/
│   └── power_grid.ron
└── assets/
    └── textures/
```

The app scans for Documents dynamically based on domain manifest paths when
declared, and on each domain's authoritative Twin index when no domain section
is present.
Users organize their Twin however matches their mental model: by system
(`electrical/`, `thermal/`), by lifecycle phase (`concept/`, `detail/`),
by vendor (`rover_supplier/`), or flat.

This matches how Dymola, Unity, Unreal, IntelliJ, and Omniverse treat
project content. Rigid folder layouts fight user intuition.

## 3. The `twin.toml` manifest

The required Rhai `application.scenarios.menu` policy builds the Scenarios
tree from the admitted scene inventory. It lists engine scenes under
**Library**, scenes directly under each open Twin's name, and that Twin's test
scenes in a **Test Scenes** submenu. Current-scene selection, restart, section
dividers, and the **Show library test scenes** checkbox are policy decisions.
The checkbox lives under **Settings → Sim Core** and does not hide Twin tests.
The existing `AssetVisibilitySettings` stores that preference. `[usd].scenes`
globs curate each Twin's loadable scene list. Keep
verification fixtures in `scenes/tests/` with Rhai observers in
`scenarios/tests/`, and include the fixture directory in the Twin globs when
those tests need to be discoverable. Multiple open Twins use stable workspace
identity for ownership. Rhai chooses the display label from the authored Twin
name, directory-name fact, or stable ID, never a transient asset mount
authority.

The minimum Twin manifest declares its top-level `name` and `version`. The
following example shows the current manifest fields:

```toml
name = "Lunar Base Alpha"
version = "0.1.0"
description = "South pole colony with ISRU plant"

[sysml]
# Entry-point SysML file for system structure + requirements.
# The Twin loading policy selects indexed `.sysml`/`.kerml` files in `paths`.
root = "system.sysml"
paths = ["."]

[modelica]
# The Twin loading policy selects Modelica source roots from these paths.
paths = ["."]

# External libraries (optional).
externals = [
    { name = "BundledModelicaLibraries", path = "@bundled:source-bundle" },
    { name = "MyPkg", path = "../shared_library/" },  # sibling folder
    { name = "Partners", path = "/opt/partner-lib/" }, # absolute
]

[usd]
# Entry-point USD stage and the Twin's loadable scene inventory.
default_scene = "main_scene.usda"
scenes = ["scenes/*.usda", "scenes/tests/*.usda"]

[settings]
# Generic project-owned scalar settings.
"ui.camera_status" = true
```

Unknown TOML fields are ignored and reported as a Warning in Recent Events
(`TWIN_MANIFEST_UNKNOWN_FIELDS`) when the Twin opens. Their values are not
applied and are not retained if the manifest is saved. Invalid TOML and invalid
values for known fields still prevent the Twin from opening. A `[documents]`
declaration that cannot be read does not block the open either; it is reported
as described under [declared documents](#declared-documents).

Opening a scene explicitly selects it for the current Twin session. The
selection is delivered to the lifecycle policy as `scene_override`; it does
not change the authored `default_scene`. Closing the Twin retires the override.

For a componentized Twin, add explicit ownership records. Each component owns
one requirement source and one qualified verification case; the case owns its
USD fixture and Rhai observer. The loader rejects shared or missing acceptance
artifacts.

```toml
[[components]]
name = "rover.wheels"
requirements = "requirements/rover_wheels.sysml"
verification = "RoverWheelRequirements::Verify"
usd_path = "/World/Rover/Wheels"
```

Minimal Twin = top-level `name` and `version`. Add only supported sections for
the domains the Twin uses.

`[settings]` is the extensibility seam for project policy. Keys are dotted,
namespaced scalars (`bool`, integer, number, or string), and are stored in the
manifest without a Rust field for each setting. Rhai reads them with
`get_twin_setting("namespace.key")` and writes them with
`set_twin_setting("namespace.key", value)`, which persists through the
workspace's generic `SetTwinSetting` command. A missing key is not the same as
an explicit `false`: each consuming authored surface declares its own default
with `setting_default`; the shipped camera-status surface declares `true`.
Twin settings are authored in `twin.toml`; user-global preferences are stored
in `<OS config dir>/lunco/settings.json` (or `LUNCOSIM_CONFIG/settings.json`).

#### Starters

`CreateTwin { starter }` copies a folder under `assets/starters/` into the new
Twin instead of writing a bare manifest. The copy refuses, before writing
anything, when the target already has any of the starter's files. It then
rewrites the copied `twin.toml`: this Twin's name, a new uuid, and the
`[requires]` versions below. Everything else (scenes, verification cases,
dashboard) is the starter's own content; the engine lists starter folders for
**File → New** and never names their files. A starter's `twin.toml` must
declare `[verification]` cases that pass under `luncosim test-twin`, including
a negative case. `assets/starters/tank/` is the shipped starter.

#### Sharing a Twin

**File ▸ Export Twin…** (API: `ExportTwin { path, replace }`) packs the active
Twin into one `.zip`. The archive holds the Twin folder under its own name, so
unpacking it gives a folder that **File ▸ Open Twin** opens. Two things stay
out: dot entries (`.lunco` local state, `.git`, `.env`, …) and every path the
Twin's `.gitignore` lists. Keep credentials and private data in one of those.
The archived `twin.toml` is the author's text with any missing `[requires]`
versions of the running engine added. An existing file is overwritten only
with `replace` (the save picker sets it after confirming). Packing runs on
the I/O pool. A finished export raises `twin.exported` (`twin`, `path`,
`included`, `excluded`, `notice`) and shows in Recent Events; a failure is a
`TWIN_EXPORT_FAILED` warning.

**File ▸ Export Scene for USD Tools…** (API: `ExportScene`) writes one scene
with every file it names and relative paths, for programs without LunCoSim's
asset resolver; see [usd-external-tools.md](../usd-external-tools.md).

#### Required component versions

`[requires]` names the lowest version of each component the Twin needs, as
SemVer: `engine` for the LunCoSim build, `modelica.<Library>` for a bundled
Modelica library.

```toml
[requires]
engine = "0.6.0"
"modelica.LunCo" = "1.0.0"
```

Owners publish what this build provides in
`lunco_workspace::requirements_check::ComponentVersions`: the application
publishes `engine` from its stamped product version, and the Modelica source
roots publish `modelica.<Package>` from the `version` annotation of each
bundled package's `package.mo`, read off the main thread at startup. Once all
owners have published, `lunco_workspace::requirements_check` checks every
open Twin (rules in `lunco_twin::check_twin_requirements`):

- an older version is `twin-requirement-unmet` ("needs X or newer; this build
  has Y");
- a newer version with another major version is also
  `twin-requirement-unmet` (its interface may differ);
- a component this build does not provide is `twin-requirement-unknown`, and a
  value that is not SemVer is `twin-requirement-invalid`.

The Twin still opens; findings are warnings in Recent Events
(`TWIN_REQUIREMENT_UNMET`) and in `GetDiagnostics` under the
`twin-requirements` producer. A Twin without `[requires]` is not checked.
`CreateTwin` writes the versions of every published component. The gate is
`assets/scenarios/tests/twin_requirements_check.rhai`.

Both this check and the settings check below report through
`lunco_workspace::twin_findings::TwinFindings`, which raises a finding once in
Recent Events, raises it again after a scene change clears that history, and
keeps it in `GetDiagnostics` while it stands.

#### UUID

`uuid` is the Twin's identity for network clients: they store its files under it
and recognize the Twin after a rename or a move. `CreateTwin` writes one. A Twin
without one opens and runs, but cannot be hosted, and no identity is made up from
its name or path:

- a headless process with `--host` and `--twin` refuses to start;
- a running host that opens such a Twin raises the error `TWIN_UUID_MISSING` in
  Recent Events, keeps `twin-uuid-missing` in `GetDiagnostics`, and publishes no
  scene. The window adds a Recent Events entry that adds the UUID when it is
  clicked.

`AddTwinUuid`, or `--add-twin-uuid` with `--twin` at launch, adds the line to
`twin.toml` and changes nothing else in the file. The command then opens the Twin
again, because a mounted source keeps the identity it was opened with, and it is
refused while a document has unsaved changes. The file is never changed without
that request: it may be shared, and two people must not mint different UUIDs for
one Twin.

#### Network hosts

`[network]` lists the hosts the Twin's scripts may reach, as bare lower-case
host names:

```toml
[network]
fetch_hosts = ["api.open-meteo.com"]     # WatchJson
page_hosts = ["www.openstreetmap.org"]   # OpenWebPage
```

`lunco_twin::TwinManifest::allow_network_url` is the one rule: a URL is
allowed only when it is `https` and its host equals a declared host exactly;
redirects are not followed. `lunco-hardware` applies it to `WatchJson` and
`OpenWebPage`. Rhai `http_request` is not limited to these hosts: a Twin
script may call any http or https URL (see the scripting guide). A Twin script is held to its own Twin's list; any other caller (the
API, an application script) to the active Twin's; with no open Twin nothing is
reachable. A rejection names the host and the list it is missing from. When a
Twin opens, Recent Events lists its declared hosts (source `Twin network`),
again after a scene change clears that history. An entry that is not a host
name is ignored and reported as `twin-network-host-invalid`. There is no
engine default and no environment override. A bearer token for
`http_request` never comes from the Twin: the user's `http_credentials`
settings section maps a host to the environment variable holding its token.
The gate is
`assets/scenarios/tests/twin_network_hosts.rhai`.

#### Known keys and the settings check

An engine owner declares each `[settings]` key it reads with
`lunco_twin::declare_twin_setting!` (key, type, owner, description); the
registry is `lunco_twin::declared_twin_settings()`. Keys whose names come from
Twin data are published by the owner that reads the data: the runtime UI
publishes each manifest's surface and page `setting` (boolean) and workspace
`selection_setting` (text) keys in
`lunco_workspace::settings_check::TwinSettingDeclarations`.

`lunco_workspace::settings_check` checks every open Twin once those owners
have published for it, and again when the manifest changes:

- a known key with a value of another type is reported as
  `twin-setting-wrong-type`, naming the key and the expected type;
- a namespace (the text before the first `.`) belongs to the engine when an
  owner declares a key in it and no Twin data names a key in it. An undeclared
  key there is reported as `twin-setting-unknown`, with the closest declared
  key when one is within two edits. Namespaces no owner declares, and `ui`,
  which runtime UI manifests share, belong to the Twin: its scripts read keys
  there by names no check can enumerate, so undeclared keys there are not
  reported. The headless runtime has no runtime UI, so it reports wrong types
  only.

Findings are raised in Recent Events (`TWIN_SETTINGS_INVALID`) and kept in
`GetDiagnostics` under the `twin-settings` producer while the entry stays
wrong. Nothing is held: the owner of the key ignores a wrong value as before.
`SetTwinSetting` rejects a value of the wrong type for a declared key. The
gate is `assets/scenarios/tests/twin_settings_check.rhai`.

| Key | Type | Owner |
|---|---|---|
| `scene.load_default` | boolean | `lunco-workspace` |
| `telemetry.max_channels` | integer | `lunco-workspace` |
| `physics.finite_world_escape_guard` | boolean | `lunco-workspace` |
| `avatar.allow_through_soil` | boolean | `lunco-avatar-policy` |
| `usd.runtime_persistence` | boolean | `lunco-usd-core` |
| `usd.editor_autosave` | boolean | `editor_workflow.rhai` (declared in `lunco-usd-core`) |
| `assets.texture_decode_max_bytes` | integer | `lunco-assets` |
| `celestial.globe_lod.max_resident_mesh_bytes` | integer | `lunco-luncosim-runtime` |
| `render.backend` | text | `lunco-luncosim-ui` |
| `render.samples_per_pixel` | integer | `lunco-luncosim-ui` |
| `ui.lunar_map` | boolean | `lunco-luncosim-exposures` |
| `ui.hide_app_tabs` | boolean | `lunco-workbench` |
| `ui.status_bar` | boolean | `lunco-workbench` |

A new engine key needs its declaration at the owner and a row here.

#### Scoped settings

A scoped setting has a system value in the user's `lunco/settings.json`, an
optional project value in `<project>/.lunco/settings.json` under the same
section and field, and an optional Twin value under its dotted key in
`[settings]`. Precedence is Twin, project, then system; a missing value
inherits, and an explicit value always wins over the scopes below it. Every
scoped setting resolves through `lunco_settings::scoped::resolve`, which
reports the effective value and its `SettingScope` (`system`, `project`,
`twin`, or `cli` for a process flag). The workspace reads and validates the
project and Twin values on the open worker; a malformed value rejects the
candidate open and keeps the current workspace. `SetTwinSetting` rejects a Twin
value of the wrong type, and each setting's `SetProject…` command writes or
removes its project value.

#### Default scene loading

The global `scene.load_default` preference defaults to `true`. A project can
override it in `<project>/.lunco/settings.json`, while the Twin's shared
`[settings]` may override that with `"scene.load_default" = false`. The
process flags `--load-default-scene` and `--no-load-default-scene` override
all persisted scopes. An omitted project or Twin value means inherit; the
project JSON also accepts `null` as inherit. `false` is an explicit value.
The global checkbox is under **Settings → General**. **Settings → Project**
edits the local choice and reports a shared Twin or CLI override
when one takes precedence. Its **Edit Twin setting…** action opens the shared
Twin settings. A plain folder has neither project nor shared Twin settings. Changes apply on the
next Twin open.

```json
{ "scene": { "load_default": false } }
```

The project file uses the same section format as global settings, is local to
the project, and is excluded from Twin distribution. The settings owner reads
it on the open worker and persists changes through atomic storage. A malformed
file or non-boolean Twin override rejects the candidate open and preserves the
current workspace. `SetProjectSceneLoading` writes or removes the project
override; `GetSceneLoadingSettings` reports the scopes, the next-open decision,
the admitted decision, and the runtime scene override.

#### View layout

`ui.restore_view_state` is the project-local setting for saving and restoring
the View layout. It defaults to `true`; **Settings → Project → Save and restore
View layout** can turn it off or return it to the default. It controls the View dock,
camera feeds, selected graph channels, draggable Twin-surface positions, and
window sizes/positions. The complete per-Twin session is stored in
`.lunco/workspace.json`, while the setting remains in `.lunco/settings.json`.
Each scene has its own camera and graph snapshot. Scene switching retains
unmatched snapshots; capture runs after the scene transition commits so teardown
cannot save an empty layout under the outgoing scene path. The **Reset saved
View layout** action restores the authored View dock and clears saved camera,
graph, and draggable-surface placements.

```json
{ "ui": { "restore_view_state": false } }
```

A malformed `ui` preference is logged and uses the default without blocking
the authored scene from opening.

#### Finite-world physics escape containment

Finite-world escape containment defaults to `false`, so dynamic objects can
fly beyond bounds inferred from resident static colliders. Non-finite physics
state remains contained regardless of this preference. The system setting is
stored under `physics.finite_world_escape_guard` in the user's
`lunco/settings.json`; project settings use the same key in
`<project>/.lunco/settings.json`; a shared Twin can set
`"physics.finite_world_escape_guard" = true` under `[settings]` in `twin.toml`.

Precedence is Twin, project, then system. Missing project or Twin values
inherit; explicit `false` disables containment even when a lower scope enables
it. **Settings -> General** controls the system default, **Settings -> Project**
controls the local project override, and **Twin settings** controls the shared
value. Project selection reports when the Twin value takes precedence.
`SetProjectPhysicsEscapeGuard` writes or removes the project value, and
`GetPhysicsEscapeGuardSettings` reports all scopes and the effective source.
Opening a Twin with a malformed project value or a non-boolean Twin value is
rejected with a visible error.

```json
{ "physics": { "finite_world_escape_guard": true } }
```

```toml
[settings]
"physics.finite_world_escape_guard" = true
```

#### Telemetry channel limit

`telemetry.max_channels` bounds the live telemetry channels retained by the
physics, Modelica and declared-channel producers. The system default is 24,576;
a project or Twin may set any positive integer. **Settings → General**,
**Settings → Project** and **Twin settings** edit the three scopes.
`SetProjectTelemetryChannelLimit` writes or removes the project value, and
`GetTelemetryChannelLimitSettings` reports all scopes, the effective source,
and the limit the producers apply.

```json
{ "telemetry": { "max_channels": 16384 } }
```

```toml
[settings]
"telemetry.max_channels" = 16384
```

An explicit scene selected while opening a Twin, including `--scene PATH`,
overrides automatic selection even when default loading is disabled. It is
scoped to that Twin session; it does not modify `[usd].default_scene` or
fabricate a manifest for a plain folder. Opening a USD document inside an
already-open Twin remains a document operation; it does not automatically
replace the running stage. The Editor perspective remains available with an
empty live scene: open a USD file from the Twin browser, or use **File → New
→ USD Stage**, then edit and save the document in its preview.

A folder without its own manifest is an ephemeral workspace, not an authored
Twin. It does not load Twin policies, tools, timelines, project settings, or
domain source sets. Explicit file and scene opens remain available. The empty
viewport offers USD files directly in the opened folder. If none are present,
it says the folder has no scenes to load. Its index does not traverse child
folders; files within them can still be opened explicitly.
`ReadActiveWorkspace` distinguishes `ephemeral` from `twin` scopes;
`ReadActiveTwinContract` reports no open Twin for the ephemeral case.

With a Twin open and no mounted scene, the viewport lists its declared default
when admitted and every other regular scene selected by its `[usd].scenes`
globs. Test scenes stay in the Twin's **Scenarios → Test Scenes** submenu and
do not appear in this list. Scene buttons dispatch the ordinary Twin scene
command with the active workspace Twin ID and a relative path; the Rust
command owner resolves the current private mount lease. Application welcome actions
appear only when no Twin is active.

To set the project override through the HTTP API, obtain the active `twin_id`
from `ReadActiveTwinContract`, then send this request to `/api/commands`,
substituting that ID:

```json
{"type":"ExecuteCommand","command":"SetProjectSceneLoading","params":{"twin":42,"value":false}}
```

Use `true` to load the default, or `null` to remove the local override. The
response reports the completed write or its error. Use `SetTwinSetting` with
`{"key":"scene.load_default","value":false}` to write the Twin override and
`ResetTwinSetting` with `{"key":"scene.load_default"}` to remove it. The
`GetSceneLoadingSettings` query reports the current scopes, next-open value,
admitted value and runtime scene override. For the global preference, Rhai
can call `set_setting("SceneLoadingSettings.load_default", false)`.

### Declared documents

The JSON documents that configure the application or a Twin are declared by
role, never found by scanning files. The engine library declares its documents
in `assets/documents.toml`; a Twin declares its own in the `[documents]` table
of `twin.toml`:

```toml
[documents]
input_bindings = "config/input-bindings.json"
runtime_ui = "ui/runtime_surfaces.json"
tutorial_catalog = "tutorials/catalog.json"
```

| Role | Owner | `kind` (format version) | Scope |
|---|---|---|---|
| `input_bindings` | `lunco-luncosim-simulation` input profiles | `lunco.input-bindings.v1` | engine, Twin |
| `runtime_ui` | `lunco-ui` | `lunco.runtime-ui-manifest.v1` | engine, Twin |
| `tutorial_catalog` | `application_asset_lifecycle.rhai` | `lunco.tutorial-catalog.v1` | engine, Twin |
| `program_contracts` | `lunco-luncosim-ui` models palette | `lunco.program-contracts.v1` | engine |
| `modelica_example_paths` | `lunco-modelica-ui` welcome panel | `lunco.modelica-example-paths.v1` | engine |

`lunco-twin` owns the roles (`DocumentRole`) and admits a declaration only if
its role is known and allowed in that scope, its path is relative, stays inside
the folder and names an existing `.json` file. `lunco-assets-runtime` loads
only admitted documents and publishes each scope's snapshot through
`JsonAssetScopeChanged`, one record per role with the declaration it came from.
Each owner selects its role and checks the document's `kind` as its format
version; a wrong kind or unreadable file is an error naming the declaration,
for example `twin.toml [documents] runtime_ui = "ui/bindings.json": the file's
kind is …`. Another JSON file of the same kind, such as a draft or test copy,
is never read. The engine scope must declare `input_bindings` and
`runtime_ui`; a Twin declares only what it overrides or adds.

A `runtime_ui` document may name `"parts"`: further `.json` files of the same
kind, by a path relative to its folder (`DocumentRole::has_parts`,
`document_part_paths`). The parts are loaded with the document and delivered
in its record as `JsonAssetRecord::parts`, each with its text or the reason it
could not be read; the role's owner merges them
([manifest parts](runtime-authored-ui.md#manifest-parts)). A part is reached
only through the declared document and names no parts of its own.

A rejected declaration is reported where it is authored: opening the Twin emits
one `TWIN_MANIFEST_DOCUMENTS_INVALID` warning listing every problem, and
`ValidateTwin` reports each one as an error. The production gate is
`scenes/tests/twin_document_declarations/runner.usda`.

A Twin that holds a document but does not declare its role gets no HUD or key
bindings from it. `ValidateTwin` and `RunLint { scope: "twin" }` report that as
the `twin-document-undeclared` warning, naming the files and the line to add.
Opening a Twin does not, because it never reads undeclared JSON. The production
gate is `scenes/tests/twin_documents_undeclared/runner.usda`.

### Twin input and runtime UI

A Twin may declare an `input_bindings` and a `runtime_ui` document
([declared documents](#declared-documents)). The shared asset-scope lifecycle
reads them on ordinary `OpenTwin`, without a launcher or user-settings copy.
Bindings/chords override matching application/user intents only while that Twin
is active; omitted entries inherit and explicit empty lists unbind. The
`ActiveInputBindings` snapshot is the common reader for controllers, input
injection, help labels and Rhai. Persisted `InputBindingsSettings` stays unchanged.
Closing a Twin retires its contribution; paused scene replacement republishes
the effective settings before input processing. Invalid or ambiguous typed
profiles, including a declared document of the wrong kind, report an owner
fault and stop simulation admission without crashing.

A Twin runtime UI manifest adds or replaces workspace surfaces. The application
manifest reserves IDs and namespaces for application-owned surfaces that stay
available across Twin changes.
[Runtime UI ownership and scoped asset paths](runtime-authored-ui.md#application-and-workspace-surface-ownership)

## 3a. Twin is the simulation control surface — ASPIRATIONAL (not yet built)

> **Status: design / not implemented.** Today the Twin is a plain filesystem
> container (a folder + `twin.toml` manifest, owned through `lunco-twin` /
> `lunco-workspace`). The live-`Resource` control plane and the `TwinCommand`
> queue described below **do not exist in code** — there is no `TwinCommand`
> type. Control actions currently flow through the existing command/API fabric
> (Typed Commands, the HTTP `/api/commands` endpoint, cosim/run systems), not
> through a Twin-owned queue. This section is the target design.

Twin is not only an on-disk manifest — at runtime it would be a **live Bevy
`Resource`** that owns the simulation control plane for its slice of
the world. Full design in
[`14-simulation-layers.md`](14-simulation-layers.md). Key points that
would affect Twin authoring:

- `twin.toml` grows a `[scenarios.*]` section declaring named
  simulation graphs; scenario files live under `<twin>/scenarios/`.
- Past simulation sessions archive under `<twin>/runs/<id>/` with
  `run.toml` + `trace.mcap` + `checkpoints/` + `verdict.toml`.
- Every control action (start / pause / reset / step / warp /
  switch-fidelity / set-input / tunable-param edit) is a
  `TwinCommand` the Twin resource dispatches. Local UI, HTTP / gRPC
  remote, scripts, and replay all push to the same command queue.
- Headless = the same Twin resource in a Bevy app without rendering,
  driven by the HTTP adapter. Server-authoritative cosim per spec 022
  uses exactly this — clients attach replica backends and mirror state
  via network replication.

The Twin on disk is the source of truth; the runtime Twin resource is
the controller that mounts that truth into live simulation state.

## 4. Orphan documents — working outside a Twin

Users can open any Document without creating a Twin:

```sh
$ lunica balloon.mo
$ luncosim --scene scene.usda
```

The Document opens in a single-document workspace. Same editing, same
save, same tabs. What's different:

| Aspect | Twin-hosted | Orphan |
|--------|-------------|--------|
| Library / file tree shows | All docs in Twin | Just this one (and optionally its folder) |
| Cross-document references | Resolved via Twin paths | Must be absolute or relative to the file |
| Save | Autosaves to known location | Prompts for location first time |
| Title bar | `LunCoSim — MyBase (Twin)` | `LunCoSim — balloon.mo` |
| Recent menu | Under "Recent Twins" | Under "Recent Files" |

**Promotion path:** File → **Save as Twin...** creates a `twin.toml` in
a chosen location, moves the current orphan into a sensible default
location (or asks), and reopens the document as part of the new Twin.

No automatic promotion prompts. Power users want orphan mode to stay
quiet; the "Save as Twin" action is always one menu click away.

## 5. Session state — separate from Twin content

The per-app working state lives in `<twin>/.lunco/session.toml`
(gitignored by default) when a Twin is open, or in the user's config
when working with orphans:

- Which Documents are open in tabs
- Panel visibility + dock positions per workspace
- Active workspace
- Cursor / scroll / zoom / view states
- Recent view-camera poses

Session state is **not** Twin content — two users collaborating on the
same Twin can have wildly different session state. Teams who *want* to
share layouts (e.g., "everyone gets the same default panel layout")
can commit `.lunco/` or author layout defaults in `twin.toml`.

Closing and reopening the app restores the session exactly.

## 5a. Journal — `lunco-twin-journal` subsystem

The Twin's journal is a **dedicated subsystem**, not an in-memory side
effect of the UI. It lives in its own crate, `lunco-twin-journal`, and
captures *every observable event* in the Twin's lifecycle: structured
edits, compiles, simulation runs, parameter scans, bookmarks, agent
queries, comments, screenshots, file imports — anything a future
reviewer might want to replay or audit.

The journal is not "edit history" in disguise. It's the engineering
record of the Twin — closer in spirit to a flight recorder or a
laboratory notebook than to git. Documents are *what* the Twin
contains; the journal is *what happened to it*.

### Why a separate crate

| Responsibility | Crate |
|----------------|-------|
| `twin.toml`, document set, file references, paths | `lunco-twin` |
| Append-only event log: storage, schema, query, replay | `lunco-twin-journal` |
| Per-domain ops (`ModelicaOp`, `UsdOp`, …) | domain crates |
| UI panel that *displays* the journal | `lunco-modelica-ui` (and per-domain UI) |

Splitting the journal out keeps `lunco-twin` focused on file-set
management and lets headless tooling (CLI exporters, CI pipelines,
audit scripts) depend on the journal without pulling in the Bevy /
egui surface area. Domain crates **never write directly to journal
files** — they emit `JournalEvent`s through a Bevy observer chain;
`lunco-twin-journal` owns the only writer.

### Storage

```
my_twin/
├─ twin.toml
├─ models/Engine.mo
└─ .lunco/
   └─ journal/
      ├─ index.toml          # active segment, schema version, retention
      ├─ 00000-2026-04-29.ndjson   # append-only segments
      ├─ 00001-2026-04-30.ndjson
      └─ blobs/                    # large payloads (screenshots, sim
          └─ d3a7c…/                # results, plot exports) keyed by hash;
              └─ 00.png             # entry references via "blob": "d3a7c…"
```

- **Append-only NDJSON segments**, one event per line. Segments rotate
  by date or by size cap (default ~1 MB) to stay git-friendly. Old
  segments are never rewritten.
- **Blob sidecar** holds anything too big or too binary for NDJSON —
  screenshots, FMU result CSVs, exported plots. Entries reference
  blobs by content hash; deduplication is automatic.
- **VCS by default**: `journal/index.toml` and `journal/*.ndjson` are
  committed; `journal/blobs/` is opt-in via
  `twin.toml [journal] commit_blobs = true` (most teams want LFS or
  out-of-tree storage for binary payloads).
- Retention defaults to "keep all"; explicit prune via
  `twin.toml [journal] retain_days = N`.

### Schema — one event

```rust
pub struct JournalEvent {
    pub ts: DateTime<Utc>,            // monotonic in segment order
    pub session: SessionId,           // opaque per-app-launch id
    pub actor: ActorId,               // git user.name | env | "agent:<name>"
    pub source: EventSource,          // canvas | editor | api | undo | redo
                                      //  | compile | sim | import | comment
    pub kind: EventKind,              // (typed enum, see below)
    pub payload: serde_json::Value,   // domain-specific, schema'd per kind
    pub blob: Option<BlobRef>,        // optional content-hash reference
    pub note: Option<String>,         // optional human-authored reason
}

pub enum EventKind {
    // Document mutations (covers all `ModelicaChange` etc.)
    DocumentEdited { doc: TwinPath, gen: u64, op: String },
    // Compile / simulate lifecycle
    CompileStarted { doc: TwinPath, class: String },
    CompileSucceeded { doc: TwinPath, class: String, duration_ms: u64 },
    CompileFailed   { doc: TwinPath, class: String, error: String },
    SimRunStarted   { doc: TwinPath, class: String, params: BTreeMap<String, f64> },
    SimRunFinished  { doc: TwinPath, blob: BlobRef /* result CSV */ },
    // Curation
    Bookmark        { label: String, target: TwinTarget },
    Comment         { target: TwinTarget, body: String },
    Screenshot      { blob: BlobRef, target: TwinTarget },
    // External
    FileImported    { doc: TwinPath, source_uri: String },
    AgentQueried    { agent: String, query: String, response: String },
}
```

`EventKind` is a typed Rust enum with `serde` (un)tagged JSON
representation. New variants are additive — older readers fall
through to a `JournalEvent::Unknown` branch and preserve the row
on rewrite, so a Twin opened in an old client can still be saved.

`TwinPath` is the Twin-relative path. `TwinTarget` carries enough
context to re-open exactly the same view (`{doc, class, component?,
range?}`).

### What the journal is **not**

- **Not the AST history.** The current AST lives in the Document file.
  The journal records the deltas; replay reconstructs them.
- **Not the undo stack.** The open Document owns bounded local history groups.
  The journal receives the forward/inverse pair for every resulting state
  transition; compound commands and their undo/redo replays retain their
  change-set boundaries so the journal can audit and replicate the same unit.
- **Not session state.** Tab switches, panel resizes, scroll
  positions belong in `session.toml`.
- **Not telemetry to a vendor.** All journal data stays in the Twin.
  Anonymous telemetry, if it ever exists, is a separate opt-in
  channel.

### Crate surface (`lunco-twin-journal`)

```rust
// Storage
pub trait JournalStore {
    fn append(&mut self, event: JournalEvent) -> Result<()>;
    fn query(&self, q: &JournalQuery) -> Result<Vec<JournalEvent>>;
    fn store_blob(&mut self, bytes: &[u8]) -> Result<BlobRef>;
    fn read_blob(&self, blob: &BlobRef) -> Result<Vec<u8>>;
}
pub struct FsJournalStore { /* default impl over `<twin>/.lunco/journal/` */ }

// Bevy integration (behind a `bevy` feature flag)
pub struct JournalPlugin;          // wires the writer + observer fan-in
pub struct JournalAppend(pub JournalEvent);   // event/observer trigger
pub struct JournalQuery { /* doc? actor? kind? since? limit? */ }

// Replay / revert
pub trait JournalReplay {
    fn replay_to(&self, store: &dyn JournalStore, target: &JournalCursor)
        -> Result<TwinSnapshot>;
}
```

Domain crates fire `JournalAppend` events; the `JournalPlugin`
observer drains them through `JournalStore::append`. The store is
swappable — `FsJournalStore` for normal use, an in-memory store for
tests, an HTTP store for hosted Twins down the road.

### UI surface

The bottom-dock Journal panel is a *view* over `JournalStore::query`.
It filters by doc / actor / kind / source / time window, clicks an
entry to open the corresponding Twin target, and exposes
"Revert to here" (replay inverse edits onto a scratch copy) and
"Compare with file" (diff journal-implied state against the current
Document source — catches out-of-band edits).

### API surface

External agents (MCP, HTTP API) read the journal to ground their
work in prior context. They cannot append directly — only the Bevy
observer chain may write, ensuring journal ↔ document consistency.

```
journal.query     { doc?, kind?, actor?, since?, limit? } → Vec<JournalEvent>
journal.snapshot  { at: JournalCursor }                   → TwinSnapshot
journal.blob      { ref: BlobRef }                        → bytes
```

### Why this design

- **Reproducibility.** A reviewer six months later replays the
  journal to see exactly how the rocket model came to be: which
  parameters were swept, which compile errors were hit and how they
  were resolved, which simulation runs informed which design
  decisions.
- **AI-assisted workflows.** Agents read the journal to understand
  intent before mutating; their own actions are tagged
  `actor = "agent:<name>"` so humans can audit agent contributions
  separately.
- **Twin handoff.** Cloning a Twin clones its history. Merging two
  Twin branches merges NDJSON segments as plain text — monotonic
  timestamps make conflicts rare and resolvable.
- **Hardware-in-the-loop / ops integration.** Sim runs, telemetry
  snapshots, and live-feed events all land in the journal as first-
  class entries — the same surface that records "user added a wire"
  records "FMU run completed at t=45.2s with thrust=12.4kN".

The journal is conceptually a flight recorder for a digital twin —
flat, append-only, content-addressed, queryable. LunCoSim doesn't
reconstruct documents from the journal; the journal records what
happened so anyone (human or agent, today or later) can answer
*why is this Twin in the state it's in?*

### Forward path: SysML v2 REST API backbone

`lunco-twin-journal` is also the substrate on which we'll mount a
**SysML v2 REST API** (OMG SysML v2 / KerML services spec). The
v2 spec is built around commits, branches, projects, elements, and
queries — exactly the abstractions the journal already supplies, just
under different names:

| SysML v2 concept | LunCoSim mapping |
|------------------|------------------|
| `Project` | a Twin |
| `Branch` | a git branch over the Twin (or a journal cursor range) |
| `Commit` | a `JournalCursor` — append-only, content-hashed range of events terminated at a logical boundary (compile success, save-all, explicit "Tag commit") |
| `Element` (`Part`, `Connection`, `Action`, …) | a Twin target (`TwinPath` + class + component path) |
| `RecordedRelationship` / `RelationshipUsage` | `EventKind::DocumentEdited { op: AddConnection }` and friends |
| `Query` over commit / element | `JournalStore::query` + `JournalReplay::replay_to` |
| Element-level provenance (`createdBy`, `modifiedBy`) | `JournalEvent.{actor, ts, source}` |

Concretely:

- The trait `JournalStore` is shaped to satisfy SysML v2's `commits`
  / `elements` endpoint contracts: an immutable, content-addressed
  store with key-by-hash retrieval, append-only writes, range queries.
- `JournalReplay::replay_to(JournalCursor)` is the engine behind
  SysML v2 `GET /projects/{id}/commits/{commit}/elements` — it
  produces the element graph at the named commit by replaying events.
- `BlobRef` is content-addressed exactly like SysML v2's element
  identifiers (`@id` is hash-derivable from canonical event sequence).
- `EventKind` variants slot into the v2 metamodel:
  `DocumentEdited` → `RecordedChange`, `Comment` → `Comment`,
  `SimRunFinished` → `AnalysisCaseUsage` result attachment, etc.

This isn't a v1 deliverable — the SysML v2 REST spec is still
stabilising, and we're not chasing OMG conformance until it does.
But the journal's data model is **deliberately a strict superset**
of what SysML v2 requires. When we bolt on the REST adapter
(`lunco-twin-journal-sysml-v2` crate, target ~M3), it becomes a
translator from SysML v2 paths/verbs onto `JournalStore` + replay —
no new persistence layer, no schema migration, no forked domain
model.

The pragmatic order:

1. **Now** — `lunco-twin-journal` lands with `FsJournalStore`,
   `JournalPlugin`, the existing UI panel.
2. **Next** — domain crates fan their existing `*Change` events into
   `JournalAppend`; `JournalReplay` lands so "Revert to here" works.
3. **Later** — `lunco-twin-journal-sysml-v2` adds the OMG REST
   surface: `/projects`, `/commits`, `/branches`, `/elements`,
   `/queries`. Multi-Twin backends (cloud, hosted) plug in here as
   alternate `JournalStore` impls (S3, Postgres, KerML server).

The journal stops being a "nice audit log" and becomes the protocol
boundary — every external integration (a v2-conformant tool, a
Modelica master, an external sim runner, a downstream PLM/MBSE
system) reads and writes through it.

## 6. Startup flow

Opening a folder or Twin first runs the Rust bootstrap that parses the manifest,
indexes files, establishes the workspace Twin and stable source identity, and emits
the mounted event. The `twin.lifecycle` Rhai policy then receives the typed
manifest, indexed relative paths and the admitted scene-selection inputs, then
returns an ordered command plan. That policy selects an explicit scene or the
enabled default USD scene, tool libraries, timelines, SysML/KerML
sources, and Modelica roots. Typed Rust commands validate active-Twin identity,
path ownership, and the current private mount lease, then use the domain's asynchronous loader.
Rust owns the filesystem and lifecycle mechanisms; Rhai owns content selection
and load order.

Native Twin roots are canonicalized before indexing and retained in that form
for ownership checks. Documents and Twins therefore share the same filesystem
identity, including Windows verbatim paths and roots reached through links;
opening a document inside an open Twin does not replace that Twin.

An absent optional content set is valid. For example, a Twin with no indexed
SysML/KerML sources produces an informational lifecycle message and loads no
SysML documents. An invalid path or rejected command remains visible at the
owning boundary.

The two workbench apps (`luncosim` and `lunica`) share the same document and
Twin startup logic. `luncosim-server` reuses the simulation lifecycle without
the windowed workbench:

```
App launches
    │
    ├── CLI arg given?
    │      │
    │      ├── Path is a Twin folder (has twin.toml) → Open Twin
    │      ├── Path is a known document type → Open as orphan
    │      ├── Path is a folder without twin.toml → Show "no Twin here"
    │      │   dialog: "Create a Twin here, or open a file inside?"
    │      └── Unknown type → error dialog, then Welcome Screen
    │
    └── No CLI arg?
           │
           ├── Setting "restore previous session" = on (default):
           │     Reopen last Twin OR last orphans
           │
           └── Otherwise: Welcome Screen
```

### Welcome Screen

Shown when nothing else is loaded. The central viewport area becomes a
styled panel — the rest of the workbench chrome (menu bar,
status bar) remains visible so the user sees the *app*, not a splash.

```
┌───────────────────────────────────────────────────────────────┐
│                          LunCoSim                             │
│                  Digital Twin of the Solar System             │
│                                                               │
│  Start                                                        │
│    🆕  New Twin                                               │
│    📁  Open Twin                                              │
│    📄  Open File                                              │
│                                                               │
│  Recent                                                       │
│    🔭  my_lunar_base            (Twin, 2 hours ago)           │
│    🔭  mars_outpost             (Twin, yesterday)             │
│    📄  balloon.mo               (standalone, 3 days ago)      │
│                                                               │
│  Examples                                                     │
│    ⚡  Electrical Circuit (RLC)                               │
│    🏗️  Mechanical Spring-Mass                                 │
│    🚀  Simple Rover on Moon                                   │
│                                                               │
│  Learn                                                        │
│    📘  Documentation   💬  Community   🎓  Tutorials          │
└───────────────────────────────────────────────────────────────┘
```

The Examples list is **filtered per app** to what it knows how to open:

| App | Examples shown |
|-----|----------------|
| `lunica` | Modelica-only models |
| `luncosim` | USD scenes, ground-physics scenarios, and embedded Modelica |
| `luncosim-server` | Headless USD scenarios and automation |

## 7. Creating a new Document — unified across types

Single entry: File → New → <type>. Or Ctrl+Shift+N (keybind).

Dialog shape (Modelica shown, other domains analogous):

```
┌────────────────────────────────────────────┐
│ New Modelica Model                         │
├────────────────────────────────────────────┤
│ Name:     [NewBalloon          ]           │
│ Kind:     (●) model (○) block (○) connector
│                                            │
│ Template: (●) Empty                        │
│           (○) From MSL component...        │
│           (○) Copy from existing...        │
│                                            │
│ Location: ── In Twin: my_lunar_base ──     │
│           Folder: / ▼                      │
│           (or) ○ Standalone (pick location)│
│                                            │
│                      [ Cancel ] [ Create ] │
└────────────────────────────────────────────┘
```

- **If a Twin is open:** folder selector defaults to the Twin root; user
  can pick any subfolder. The new file lands there; it's automatically
  registered through the active Twin's canonical file index.
- **If no Twin:** the dialog's Location section shows "Standalone (will
  prompt for location on save)" and a hint: "To organize work, create a
  Twin first."

After confirm:
1. A `ModelicaDocument` is created in memory (buffer, no file yet)
2. The Analyze workspace activates
3. Diagram panel shows empty canvas; Code editor shows skeleton:
   ```modelica
   model NewBalloon
     // Parameters, variables, equations go here.
   end NewBalloon;
   ```
4. Title bar: `● NewBalloon [unsaved]`

On Ctrl+S:
- Twin-hosted: writes to the chosen location inside the Twin, Library
  Browser refreshes automatically.
- Orphan: shows "Save As" dialog, writes to chosen location.

Save is always silent when the location is known — no "Save?" dialogs
while editing.

### 7a. Drafts — multiple untitled Documents in memory

A Document created via File → New but not yet saved is a **Draft** — an
in-memory buffer with no disk path. Users can have many drafts open
simultaneously; each is an independent Document instance.

Tabs show draft status visibly: `● Untitled-1.mo` (dot = dirty, no path).
After save, the tab becomes `Balloon.mo` (no dot).

**Architecturally**, a Draft isn't a separate concept — it's a Document
with `DocumentLocation::Draft(DraftId)` instead of
`DocumentLocation::Disk(path)`. Every other layer (Op-based editing,
views, undo, autosave) works identically. Only the path-resolution layer
and the save flow know about the distinction.

#### Virtual filesystem for cross-references between drafts

LunCoSim's drafts can reference each other, unlike VS Code's untitled
buffers. This matters when a user drafts a multi-file design and wants
to *compile* or *simulate* before saving.

Drafts live at synthetic paths (e.g., `mem:///draft/<DraftId>.mo`). The
Modelica compile pipeline resolves these paths via an in-memory source
cache; USD references to draft paths resolve the same way. On save, the
synthetic path is replaced with the real path, and the normal
cross-reference rewrite flow (§ 8) updates every reference that pointed
at the draft.

```rust
// Sketch
pub enum DocumentLocation {
    Disk(PathBuf),
    Draft(DraftId),   // synthetic ID; resolves via in-memory buffer
}
```

#### Save All workflow

Menu: File → **Save All**. Behavior depends on context:

- **Twin open — drafts save into the Twin.** A dialog shows a table of
  drafts with proposed filenames and folders; user can edit each:
  ```
  Save 3 drafts to Twin: my_lunar_base

    ● Untitled-1.mo   → [ / ▼ ]            Battery
    ● Untitled-2.mo   → [ models/ ▼ ]      Motor
    ● Untitled-1.usda → [ scenes/ ▼ ]      Test

                                 [ Cancel ] [ Save All ]
  ```
  Cross-references between drafts are rewritten to the new real paths
  using the standard app-aware rename flow.

- **Folder open — drafts save into that folder.** Same table, defaults
  pointing at the open folder root.

- **No Twin, no Folder — user has several drafts.** Save All offers
  promotion:
  > You have 3 drafts. Creating a Twin will let you save them together
  > with full tooling. [ Create Twin... ] [ Save as standalone files... ]
  > [ Cancel ]

  This is the **natural promotion moment**: multi-draft work implies
  project-level intent. The app nudges toward Twin without forcing it.

#### Auto-recovery

Drafts autosave every few seconds to
`$XDG_DATA_HOME/lunco/drafts/` (or platform equivalent). On app start,
if drafts exist from a previous session:

> **3 unsaved drafts from your last session.** [ Recover ] [ Discard ]

No data loss from crashes. Matches VS Code's `Backups` behavior.

#### Closing vs. discarding a draft

- Clean draft (never touched after creation) → closes silently.
- Dirty draft → prompt: "Save changes to Untitled-1? [ Save ] [ Discard ] [ Cancel ]"

## 8. Save, load, move, rename

### Autosave

- **In a Twin:** scene edits do not autosave by default. Authored document
  changes use explicit Save. Interactive spawns and moves leave the USD
  document untouched. The Twin setting `[settings] usd.runtime_persistence = true`
  opts the authored runtime layer into the `.lunco/runtime` cache.
  Session-only state remains disposable. The optional Rhai
  `editor_workflow::after_edit` checkpoint may save an authored edit only when
  `[settings] usd.editor_autosave = true`; an omitted or false value leaves the
  authored document dirty for explicit Save and does not enable runtime
  persistence.
  Scene, render, and editor acceptance runs are isolated by default: their
  launchers keep settings in memory and disable runtime-overlay reads and
  writes regardless of the Twin setting. The production scene runner rejects a
  file-backed authored USD document that is already dirty before scenario start.
- **Orphan:** autosave only after the first explicit save (so the user
  controls initial location). After that, same ~5 s idle rule.

### Move / rename through the app (preferred path)

Users rename or move Documents via the app's file panel (or
Command Palette > "Rename File"). When they do:

1. App writes the file to its new location.
2. App scans every Document in the Twin for references to the old path.
3. A **preview dialog** shows what would change:
   ```
   ┌─────────────────────────────────────────────────────────┐
   │ Rename: balloon.mo → airships/balloon.mo                │
   │                                                         │
   │ This rename will update 3 references:                   │
   │                                                         │
   │   main_scene.usda:                                      │
   │     /World/Balloon.modelicaModel: ./balloon.mo →        │
   │                                   ./airships/balloon.mo │
   │   ...                                                   │
   │                                                         │
   │ [ Cancel ]  [ Rewrite References ]                      │
   └─────────────────────────────────────────────────────────┘
   ```
4. On confirm: all affected Documents are updated and saved.

This is the standard refactor-aware rename pattern from IntelliJ and
VS Code.

### Move / rename through the OS or git

Inevitable — people use `mv`, `git mv`, or drag-drop between windows.
After the fact, the app detects orphaned references:

1. On next Twin load, scan finds references pointing at non-existent paths.
2. **Non-blocking banner** at the top of the workbench:
   > ⚠ **3 broken references**, last updated via external tool. [ Fix ]
3. Clicking "Fix" opens a repair dialog:
   - For each broken reference, suggest the nearest match (by filename,
     model name, content hash heuristic).
   - User accepts / rejects per reference or "Accept all high-confidence
     suggestions."
   - Updated references saved, banner dismissed.

The Twin remains fully usable while refs are broken. The user fixes at
their leisure; features that depend on a broken reference simply show an
error badge on the affected panel or entity.

## 9. Reference strategies — the "hybrid" default

References between Documents use domain-native mechanisms where they
exist, with UUID fallback for cross-domain:

### Within Modelica (model-to-model)

Modelica's native package system. References are fully-qualified names:

```modelica
import MyPkg.Electrical.Battery;
```

Resolved via Modelica path (`[modelica] paths` in `twin.toml`, plus
declared `externals`). Moving `Battery.mo` into a different package
folder updates its qualified name, which requires updating import
statements — handled by the app-aware rename flow.

### Within USD (prim-to-prim, sublayer refs)

USD-native — `@./other_scene.usda@` relative paths, or absolute paths via
Nucleus URIs. When the user moves a USD file via the app, all USD refs
get rewritten. Cross-stage prim references use `SdfPath`, which is
rename-stable within a stage.

### Cross-domain (Modelica ↔ USD ↔ Mission)

Stable UUIDs. For example, a `ModelicaAttachment` component on a USD
prim links the prim to a Modelica model by:

```rust
struct ModelicaAttachment {
    usd_prim_path: SdfPath,       // path, current location
    modelica_class: String,        // fully-qualified Modelica name
    link_id: Uuid,                 // stable across renames
}
```

A mission event targets a Space System by UUID, not by scene-path. When
the USD prim moves, the UUID finds the new path via a reverse-lookup
index maintained at Twin load.

### The `hybrid` mode in `twin.toml`

Default. *Within* a domain, use native references. *Across* domains,
use UUIDs. Covers 99% of use cases:

- Simple (references look like paths or Modelica names — familiar)
- Robust (critical cross-domain links survive renames)
- Tooling-friendly (git diffs are readable)

Other modes — `path` (everything relative) and `uuid` (everything stable-ID)
— exist for edge cases but aren't recommended defaults.

## 10. External libraries

`twin.toml`'s `[modelica] externals` declares additional search paths:

```toml
[modelica]
externals = [
    { name = "BundledModelicaLibraries", path = "@bundled:source-bundle" },
    { name = "MyPkg", path = "../shared_library/" },
]
```

- **Bundled libraries** (`@bundled:source-bundle`) ship with LunCoSim and are
  always available.
- **Relative paths** work great for sibling-folder libraries in a
  monorepo.
- **Absolute paths** are supported but break portability — warn on save.
- Future: **git URL** form (`@git:https://.../lib.git@v1.0`) — fetch
  on Twin load, like Cargo's git deps. Out of scope for v1.

Same pattern applies to USD (asset libraries) and future SysML
(block libraries).

## 11. Git and collaboration edge cases

A Twin is a normal folder, works with any VCS. Designed assumptions:

- `.lunco/` (session state) is gitignored by default; a generated
  `.gitignore` in new Twins handles this.
- A `.lunco/` entry being version-controlled (some teams want shared
  layouts) is supported — add `!.lunco/layouts.toml` to the Twin's
  `.gitignore` to opt in.
- `twin.toml` is always committed — it defines the Twin.
- Modelica `package.mo` files are committed — they define the package
  hierarchy.
- Binary assets (textures, meshes) use Git LFS or submodules per team
  preference; LunCoSim just reads files.

### Merge conflicts

Three categories:
- **Whole-file changes** (two people edit `balloon.mo`): handled by git
  merge like any text file. Modelica source is textual so conflicts are
  resolvable.
- **Reference rewrites** (user A moves `balloon.mo`, user B adds a
  reference to old path): appears as a broken reference after merge —
  fixed via the "Fix broken references" flow.
- **Structural conflicts** (two people add different components at the
  same position in a diagram): future Document System work —
  op-replay-based conflict resolution using the typed op stream, not
  textual diff.

## 12. App composition and startup

### Shipped app composition and startup

The shipped entry points share the Twin/document machinery, but their
composition roots remain distinct:

| App | Composition | Startup boundary |
|-----|-------------|------------------|
| `luncosim` | thin process shell delegating GUI composition to `lunco-luncosim-ui` and headless execution to `lunco-luncosim-runtime` | `--scene` loads a scene; the UI application boundary applies presentation policy. An unknown launch option ends the launch with exit code 1; `--help` lists every option (`lunco_luncosim_core::launch_options`) |
| `luncosim-server` | headless luncosim runtime; no window, GPU, or egui | `lunco-luncosim-runtime::run_headless()` drives the same simulation schedules through `ScheduleRunnerPlugin` |
| `lunica` | Modelica workbench plus rumoca compile/simulation plugins | opens Modelica documents and uses the same Twin/document services |

The `lunco-luncosim-ui` application boundary creates the window/render shell,
consults the GUI boot policy, and composes it with the host-neutral substrate
from `lunco-luncosim-core`, renderer-independent domain composition from
`lunco-luncosim-simulation`, and application scripting/policy integration from
`lunco-luncosim-runtime`. Browser startup loads the deployment Twin through its
page autoload hook. The server does not use the GUI startup path.

The workbench shell and `lunco-workbench-state` provide document/session UI
integration and persistence; they do not replace scene or simulation
composition. New examples should be authored as
Twins or scenes and opened through the normal document/load commands.
Workbench hot-exit state is restored only after a Twin becomes active. A
no-Twin launch uses the host's startup layout and does not reopen or save
previous-run document tabs or dock windows.

### Per-app: "New file" menu entries

Each app exposes the registered authorable document kinds through one
`File → New →` submenu. Twin creation is a separate workspace action within
that submenu; source assets and generated/composed outputs stay out of the
creation list because they have no standalone creation owner.

| App | New menu items |
|-----|---------------|
| `lunica` | New Modelica Model |
| `lunco-luncosim` | New → Twin, USD Stage, Modelica Model |
| `luncosim` | New → Twin, USD Stage, Modelica Model |

Across all three, the Command Palette can find any action — even if a
menu item isn't exposed. Power users get uniform access.


## 13. Future: live-collab Twins

Out of scope for initial implementation; designing the foundations now:

- Op streams (from [10-document-system.md](10-document-system.md)) are
  already serializable — they're the wire protocol for collab.
- UUIDs in hybrid reference mode mean cross-user renames don't break
  each other's references.
- Twin could be served by a Nucleus-tier server (or peer-to-peer CRDT)
  that broadcasts ops between clients.
- `twin.toml` could declare `[collab] server = "..."` to opt into live
  syncing.

A dedicated collab-roadmap doc is TBD; see [18-unified-journal-and-history.md](18-unified-journal-and-history.md) for the multi-author journal substrate.

## 14. See also

- [`00-overview.md`](00-overview.md) — three-tier architecture
- [`01-ontology.md`](01-ontology.md) — Document, DocumentOp, DocumentView definitions
- [`10-document-system.md`](10-document-system.md) — the editable-artifact pattern that lives inside a Twin
- [`11-workbench.md`](11-workbench.md) — the UI that hosts Twin editing
- [`20-domain-modelica.md`](20-domain-modelica.md) — Modelica Document specifics
- [`21-domain-usd.md`](21-domain-usd.md) — USD Document specifics
