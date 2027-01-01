# 13 — Twin and Workflow

> Status: Active · Audience: contributors working on Twins, persistence and workflow
>
> A **Twin** is a folder with a `twin.toml` and the files of one system. It is the
> unit you open, save, version and share.

## 1. What a Twin is

```
my_lunar_base/
├── twin.toml        the only file that makes a folder a Twin
├── twin.lock        exact versions of downloaded Twins, when there are any
├── …                your files, in any folder layout
├── history/         the edit journal, only with `[journal] persist = true`
└── .lunco/          local settings and session state; not in version control
```

### The two-file strategy

Tool configuration and system content live in different files:

| File | Format | Owns |
|---|---|---|
| Manifest | `twin.toml` | paths, dependencies, settings, default scene |
| System structure | SysML v2 (`.sysml`, `.kerml`) | parts, ports, requirements, verification |
| Behavior | Modelica (`.mo`) | equations, dynamics, parameters |
| Scene | USD (`.usda`, `.usdc`) | geometry, physics, wiring, composition |
| Policy and scenarios | Rhai (`.rhai`) | sequencing, rules, tools, verdicts |

**Interop principle:** a domain file holds only valid syntax of its own standard, so
other tools can open it. LunCo-specific USD facts use registered `LunCo*API` schemas,
never undeclared attributes. Tool configuration goes in `twin.toml`, not in domain files.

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
  and default scene do not start with the Twin that uses it. A script runs when
  a scene in use names it, as in the dependency's own scenes: a Twin can put a
  whole scene of another Twin under a layer of its own
  (`subLayers = [@twin://griffin/scenes/landing.usda@]`) and change its
  parameters. The datasets in
  its `Assets.toml` are listed and downloaded into its own folder, as when it
  is open. A model of its own that uses classes from its other `.mo` files
  needs their folder in `[modelica].externals`
  (`path = "twin://griffin/models"`): all classes that a Twin loads share one
  set of names, so the Twin chooses which folders to add.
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
- **Sharing limits:** a host refuses a Twin with dependencies, because clients
  receive the files of its folder only. `ExportTwin` packs only that folder. The
  browser build does not read dependencies.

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

### Opening and closing

- `OpenTwin` (needs `twin.toml`), `OpenFolder` and `CreateTwin` **replace** the open
  workspace. `AddTwin` and `AddFolderToWorkspace` add to it.
- The current workspace is replaced only after the new folder was scanned with
  success. A refused open changes nothing. A newer request discards an older scan.
- Replacing runs every `TwinClosed` handler and closes all open documents, drafts
  included, before `TwinAdded`. Replicated documents follow their session. Reopening
  the same Twin does the same.
- Closing one of several Twins retires only the documents that belong to it.
- Late results of a closed Twin must not reach the next one: owners cancel or fence
  work at `TwinClosed`. Libraries, immutable caches and user settings stay.
- Restarting a scene does not close the Twin's documents.
- **Identity:** a Twin's files have the address
  `twin://<source-identity>/<relative-path>`. The identity is `uuid-<uuid>` when the
  manifest has one, else the encoded folder name, which changes with a rename. Two open
  roots cannot have one identity. The private mount address never leaves Rust; Twin
  scripts do not see the workspace `TwinId`. See
  [scene addressing](55-scene-addressing-and-roots.md#3-stable-source-uris-and-internal-mount-leases).
- Gate for replacing a Twin during a load: `scripts/api/test_twin_loading_replacement.py`.

## 1a. Three modes: File, Folder, Twin

| Mode | Open | You get |
|---|---|---|
| Single file | `balloon.mo`, `scene.usda` | an editor for that file |
| Folder without `twin.toml` | `OpenFolder` | its files, opened one by one. No Twin policies, tools, timelines, project settings or domain sources, and no child folders in its index |
| Twin | `OpenTwin` | everything |

`SaveAsTwin { folder }` (File menu) writes a `twin.toml`, saves the open documents
there and makes the first open USD document the default scene. There is no automatic
prompt. `ReadActiveWorkspace` tells `ephemeral` from `twin`.

## 1b. What's in a Twin — Documents, file references, endpoints

| Kind | Edited in LunCoSim | Examples |
|---|---|---|
| Document | typed operations, undo, journal | `.mo`, `.usda`, `.sysml` |
| Text source | source buffer with Save and Save & Update | `.rhai`, `.wesl` |
| File reference | no; use another program | `.png`, `.glb`, `.wav`, `.pdf`, `.md` |

- `OpenTwinSource { twin_root, relative_path, pinned, focus, line }` opens a text file.
  `SaveSourceText { twin_root, relative_path, text, update }` saves it; the file must be
  open in its editor. `update = true` reloads the script or shader.
- A `.usda` layer can also be opened as text. That saves the layer you see, not the
  composed stage.
- `DocumentKindRegistry` (`lunco-twin`) holds the document kinds. Each domain registers
  its own at start-up, so a new kind changes no central code. `creatable()` feeds
  **File → New** and `Ctrl+N`: Modelica Model, SysML Model and USD Stage. Scripts and
  shaders have no creation owner, so they are not listed.

## 2. Structure inside a Twin — flexible

There is no required folder layout. LunCoSim finds files by extension, or in the paths
that a manifest section names.

## 3. The `twin.toml` manifest

The Scenarios menu is built by the required Rhai policy `application.scenarios.menu`:
engine scenes under **Library**, a Twin's scenes under its name, its tests under **Test
Scenes**. `[usd].scenes` chooses which scenes are listed. Put tests in `scenes/tests/`,
with observers in `scenarios/tests/`, and include that folder in the globs. **Settings →
Sim Core → Show library test scenes** hides only engine tests.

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
    { name = "Griffin", path = "twin://griffin/models" }, # a Twin in [[dependencies]]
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

`name` and `version` are required. Other tables: `[[dependencies]]`, `[documents]`,
`[requires]`, `[network]`, `[verification]`, `[[components]]`, `[[native_plugins]]` and
`[journal]`; keys `description`, `uuid` and `default_perspective`.

- An unknown field is ignored with the warning `TWIN_MANIFEST_UNKNOWN_FIELDS`, and is
  lost when the manifest is saved.
- Invalid TOML, or a bad value of a known field, stops the Twin from opening.
- A bad `[documents]` entry does not stop it; see [declared documents](#declared-documents).
- A Modelica folder outside the Twin must be listed in `[modelica].externals`: by an
  absolute path, or by `twin://<dependency>/<folder>` for a folder of a used Twin.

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
a negative case. Two starters ship in `assets/starters/`: `tank` is an
application with a model and a dashboard, and `generated` writes its scenes with
[a Rhai tool](../scripting-guide.md#p-command-line-tools).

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

Declare a new engine key at its owner and add a row here.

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

`scene.load_default` (default `true`) decides whether a Twin's `default_scene` loads on
open. Set it in **Settings → General**, in **Settings → Project**, or in the Twin.
`--load-default-scene` and `--no-load-default-scene` override all of them for one run.
A change applies at the next open.

```json
{ "scene": { "load_default": false } }
```

- `SetProjectSceneLoading { twin, value }` writes the project value; `null` removes it.
  Get `twin` from `ReadActiveTwinContract`. `SetTwinSetting` and `ResetTwinSetting`
  change the Twin value. `GetSceneLoadingSettings` shows all scopes and the result.
- A scene chosen explicitly, for example with `--scene PATH`, wins even when default
  loading is off. It lasts for that Twin session and never changes the manifest.
- Opening a USD document in an open Twin does not replace the running scene.
- With a Twin open and no scene, the viewport lists the Twin's normal scenes. With a
  plain folder it lists the USD files in that folder.

#### View layout

`ui.restore_view_state` (project only, default `true`) saves and restores the View
layout: dock, camera feeds, graph channels, movable surfaces and window positions. The
state is in `.lunco/workspace.json`, one snapshot per scene. **Reset saved View
layout** clears it. A malformed value is logged and the default is used.

#### Finite-world physics escape containment

`physics.finite_world_escape_guard` (default `false`) contains dynamic objects inside
the bounds of the static colliders. When it is off, objects can fly out. Non-finite
physics state is always contained. `SetProjectPhysicsEscapeGuard` writes the project
value; `GetPhysicsEscapeGuardSettings` shows all scopes.

#### Telemetry channel limit

`telemetry.max_channels` bounds the live channels of the physics, Modelica and declared
producers. The default is 24,576; any positive integer is allowed.
`SetProjectTelemetryChannelLimit` writes the project value;
`GetTelemetryChannelLimitSettings` shows all scopes and the limit in use.

```toml
[settings]
"physics.finite_world_escape_guard" = true
"telemetry.max_channels" = 16384
```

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

## 3a. Twin as the simulation control surface — not built

The target design, in which a Twin also owns named scenarios and archived runs, is in
[`14-simulation-layers.md`](14-simulation-layers.md). `twin.toml` has no
`[scenarios.*]` table today.

## 4. Session state and history

- `.lunco/workspace.json` holds open documents, the active perspective and layouts.
  `.lunco/settings.json` holds project settings and overrides. Neither is Twin content.
- Session state is loaded only after a Twin becomes active. A corrupt file is kept as
  `workspace.json.bad` and defaults are used. Isolated test runs read and write none.
- `.lunco/data.sqlite` holds what a Twin's programs save with `SaveTwinData`: named
  documents, each written whole or not at all. A `()` in a map comes back
  as `()`. In a list its place would be lost, so the document is refused with the name
  of the key. When the file is first made it takes
  over the `.lunco/data/<name>.json` files of earlier versions and leaves them. A file
  of a newer LunCoSim is refused, not changed. A browser keeps the documents in its
  local storage.
- The edit journal is in memory. `[journal] persist = true` keeps it in
  `history/journal.json`, for loading and saving. See
  [history](18-unified-journal-and-history.md).

## 5. Startup

Rust parses the manifest, indexes the files and mounts the Twin. The `twin.lifecycle`
Rhai policy then receives the manifest, the file list and the scene choice, and returns
ordered commands: the scene, tool libraries, timelines, SysML sources and Modelica roots.
Rust checks and runs them. An empty optional set, such as no SysML files, is valid.

Twin roots are canonical paths, so a document reached through a link still belongs to
its Twin.

| Application | Starts with |
|---|---|
| `luncosim` | `--twin`, `--scene`; `--help` lists all options, and an unknown option exits with 1 |
| `luncosim-server` | the same simulation without window or GPU |
| `lunica` | the Modelica workbench |

How the crates compose them is in the [crates index](../crates-index.md).

## 6. Saving, creating and renaming

- **Scene documents do not autosave.** Live spawns and moves do not change the USD
  document. Two Twin settings, both off by default, change this:
  `usd.runtime_persistence` keeps the runtime layer in `.lunco/runtime`, and
  `usd.editor_autosave` lets `editor_workflow::after_edit` save an authored edit.
- Test and render runs keep settings in memory and ignore the runtime layer. The scene
  runner refuses to start on a USD document with unsaved edits.
- A new document is an untitled draft with no path. **Save All** writes drafts of an
  open Twin into its root; otherwise the domain asks for a place. In the browser,
  Modelica drafts are also kept in `localStorage`. Other drafts are not recovered after
  a crash.
- `RenameTwinEntry { twin_root, relative_path, new_name }` renames a file or folder
  inside a Twin. It does not rewrite references in other files, refuses an existing
  name, and does not work in the browser. A standalone file cannot be renamed.
- Renaming a `.mo` file also renames its class (`RenameModelicaClass`).

## 7. References between files

| From → to | Use |
|---|---|
| Modelica → Modelica | qualified class name, found in `[modelica] paths` and `externals` |
| USD → USD | relative asset path, or `twin://<name>/…` for another Twin |
| USD → Modelica, Rhai, FMU | a `LunCoProgramAPI` prim with `info:sourceAsset` |
| Rhai → Rhai | a relative or `twin://` import |

There are no UUID links between files, so a move breaks path references. Fix them and
run `ValidateTwin`.

## 8. Version control

Commit `twin.toml`, `twin.lock` and all domain files. Do not commit `.lunco/`. Declare
large binaries as datasets in `Assets.toml`: a downloaded Twin may not use Git LFS.

## See also

- [Documents](10-document-system.md), [workbench](11-workbench.md),
  [collaboration](16-document-identity-and-collaboration.md)
- [Modelica](20-domain-modelica.md), [USD](21-domain-usd.md), [SysML](24-domain-sysml.md)
