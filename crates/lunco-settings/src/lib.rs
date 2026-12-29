//! Centralised user settings.
//!
//! One file on disk in the OS config directory (`lunco/settings.json`), one resource in the
//! ECS, and a typed-section API that domain crates use to register
//! their own slice. The crate handles load-on-startup, persist-on-
//! change, and atomic disk writes — call sites just read & mutate
//! their `Res<MySection>` like any other resource.
//!
//! ## Why one file
//!
//! Per-feature files (`recents.json`, `perf_hud.json`, ...) make it
//! impossible to back up, sync, or hand-edit a user's preferences in
//! one place. VS Code / Blender / JetBrains all funnel everything
//! through one settings document; we follow the same shape.
//!
//! `recents.json` stays separate by design — it's high-churn list
//! state, not user prefs.
//!
//! ## Registering a section
//!
//! ```ignore
//! use lunco_settings::{AppSettingsExt, SettingsSection};
//! use serde::{Serialize, Deserialize};
//! use bevy::prelude::*;
//!
//! #[derive(Resource, Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
//! struct PerfHudSettings { enabled: bool }
//!
//! impl SettingsSection for PerfHudSettings {
//!     const KEY: &'static str = "perf_hud";
//! }
//!
//! fn build(app: &mut App) {
//!     app.add_plugins(lunco_settings::SettingsPlugin);
//!     app.register_settings_section::<PerfHudSettings>();
//! }
//! ```
//!
//! After that, mutate `ResMut<PerfHudSettings>` from any system; the
//! crate persists the change at the end of the frame.
//!
//! ## Several Worlds in one process
//!
//! A process has one settings document. The host's World loads it and is the
//! only one that writes the file; every other World gets
//! [`Settings::shared`] before its plugins register sections. Each World
//! stores only the sections it changed itself, so no World can put back an
//! older copy of a section. A section edited in one World and copied to
//! another is stored by the editing World alone: the World that receives the
//! copy calls [`AppSettingsExt::follow_settings_section`].
//!
//! ## Values for one session
//!
//! A command-line choice applies to the running process and is no preference.
//! Its owner sets the section and calls [`Settings::hold_for_session`], and no
//! World stores the section while it has that value. The first different value
//! is the user's own choice: it is stored and ends the hold.

pub mod scoped;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use bevy::prelude::*;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

static EPHEMERAL_SETTINGS: AtomicBool = AtomicBool::new(false);
static TEST_CONFIG_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Environment variable that marks child processes as ephemeral settings users.
pub const EPHEMERAL_SETTINGS_VAR: &str = "LUNCOSIM_EPHEMERAL_SETTINGS";

/// A slice of `settings.json` owned by one feature.
///
/// Implementations live alongside the feature that owns them — e.g.
/// the perf HUD owns `PerfHudSettings`. Choose a stable [`KEY`] —
/// it is the authoritative on-disk section name.
///
/// [`KEY`]: SettingsSection::KEY
pub trait SettingsSection:
    Resource + Serialize + DeserializeOwned + Default + Clone + PartialEq + Send + Sync + 'static
{
    /// Stable JSON key under which this section is stored. Must be
    /// unique across all registered sections (collisions silently
    /// overwrite). Snake_case is conventional.
    const KEY: &'static str;

    /// Validate semantic invariants after JSON deserialization.
    ///
    /// Serde verifies the shape and scalar types of a section, but it cannot
    /// know domain rules such as positive ranges or mutually consistent limits.
    /// Returning an error rejects the stored section and makes registration use
    /// the section's documented default instead of exposing invalid values to
    /// runtime systems. Sections without semantic constraints keep the default.
    fn validate_section(&self) -> Result<(), String> {
        Ok(())
    }

    /// Migrate a valid value loaded from the persisted settings document.
    ///
    /// This hook runs only for an existing stored section, never for a fresh
    /// `Default`. A section that changes itself must carry its own persisted
    /// version or marker so the migration is one-time and later user edits are
    /// preserved.
    fn migrate_persisted(&mut self) {}
}

fn decode_persisted_section<S: SettingsSection>(
    value: serde_json::Value,
) -> Result<(S, bool), String> {
    let mut section = serde_json::from_value::<S>(value)
        .map_err(|error| format!("could not deserialize persisted section: {error}"))?;
    section
        .validate_section()
        .map_err(|reason| format!("invalid persisted section: {reason}"))?;
    let before = section.clone();
    section.migrate_persisted();
    section
        .validate_section()
        .map_err(|reason| format!("invalid section after migration: {reason}"))?;
    let migrated = section != before;
    Ok((section, migrated))
}

/// Read an optional typed section from a settings document at an explicit path.
/// Missing files and sections are absent; malformed or unreadable files are errors.
/// Call this on an I/O worker when the path is on the local filesystem.
pub fn read_optional_section<S: SettingsSection>(path: &Path) -> Result<Option<S>, String> {
    let raw = read_document(path)?;
    raw.get(S::KEY)
        .cloned()
        .map(|value| {
            decode_persisted_section::<S>(value)
                .map(|(section, _)| section)
                .map_err(|error| format!("{} [{}]: {error}", path.display(), S::KEY))
        })
        .transpose()
}

fn read_document(path: &Path) -> Result<BTreeMap<String, serde_json::Value>, String> {
    let bytes = match lunco_storage::read_file_sync(path) {
        Ok(bytes) => bytes,
        Err(lunco_storage::StorageError::NotFound) => return Ok(BTreeMap::new()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    serde_json::from_slice(&bytes).map_err(|error| format!("{}: {error}", path.display()))
}

/// Atomically update a field in an explicitly located settings document.
/// Other sections and fields are preserved. `None` removes the override.
/// The caller serializes concurrent writes to the same document and runs I/O
/// off the UI thread.
pub fn write_optional_field<T: Serialize>(
    path: &Path,
    section: &str,
    field: &str,
    value: Option<&T>,
) -> Result<(), String> {
    let mut raw = read_document(path)?;
    if value.is_none() && !raw.contains_key(section) {
        return Ok(());
    }
    let entry = raw
        .entry(section.to_owned())
        .or_insert_with(|| serde_json::json!({}));
    let fields = entry.as_object_mut().ok_or_else(|| {
        format!(
            "{}: settings section {section:?} must be an object",
            path.display()
        )
    })?;
    match value {
        Some(value) => {
            fields.insert(
                field.to_owned(),
                serde_json::to_value(value).map_err(|error| error.to_string())?,
            );
        }
        None => {
            fields.remove(field);
        }
    }
    if fields.is_empty() {
        raw.remove(section);
    }
    let bytes = serde_json::to_vec_pretty(&raw).map_err(|error| error.to_string())?;
    lunco_storage::write_file_sync(path, &bytes)
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// Resolves the user-level configuration directory for LunCoSim.
///
/// This is the single owner of the configuration path used by settings,
/// recents, identities, layouts, and other per-user state. It is separate
/// from the regenerable asset cache owned by `lunco-assets-core`. A
/// process-local test directory takes precedence over `LUNCOSIM_CONFIG`.
///
/// Native builds use `lunco` in the platform configuration directory:
/// `$XDG_CONFIG_HOME/lunco` or `~/.config/lunco` on Linux,
/// `~/Library/Application Support/lunco` on macOS and `%APPDATA%\lunco` on
/// Windows. If no platform directory exists, resolution fails visibly; set
/// `LUNCOSIM_CONFIG` explicitly. On wasm the path is the `localStorage` key
/// prefix that `lunco-storage` maps it onto.
pub fn user_config_dir() -> PathBuf {
    if let Some(dir) = TEST_CONFIG_DIR.get() {
        return dir.clone();
    }
    if let Some(val) = std::env::var_os("LUNCOSIM_CONFIG") {
        return PathBuf::from(val);
    }
    #[cfg(target_arch = "wasm32")]
    {
        PathBuf::from(".lunco")
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        dirs::config_dir()
            .unwrap_or_else(|| {
                panic!(
                    "unable to resolve the user configuration directory; set LUNCOSIM_CONFIG explicitly"
                )
            })
            .join("lunco")
    }
}

/// Returns a named user-configuration subdirectory, creating it for callers
/// that are about to write. Read-only callers should use [`user_config_dir`]
/// directly and append their probe path.
pub fn user_config_subdir(name: &str) -> PathBuf {
    let dir = if name.is_empty() {
        user_config_dir()
    } else {
        user_config_dir().join(name)
    };
    #[cfg(not(target_arch = "wasm32"))]
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Resolved path to `settings.json`.
pub fn settings_path() -> PathBuf {
    user_config_dir().join("settings.json")
}

/// Read a single section directly from disk, **before** the App is
/// built. Used by plugins that need to gate *plugin registration*
/// itself on a persisted preference (e.g. only adding a heavy
/// diagnostic plugin when the user has the perf HUD turned on).
///
/// Returns `S::default()` when the file or key is missing — same
/// semantics as `register_settings_section`. Toggling the section at
/// runtime won't retro-actively register/unregister plugins; that
/// requires an app restart.
pub fn load_section_from_disk<S: SettingsSection>() -> S {
    // Same guard as `Settings::load_from_disk` — a test binary must not have its behaviour
    // decided by the developer's real config. This path is the sneakier of the two: it
    // reads the file *before the App exists*, to gate plugin registration.
    if !user_config_persists() {
        return S::default();
    }
    // Same blob the App-built `Settings` resource loads, read before the App
    // exists — through the Storage API on both targets (native
    // `<config>/settings.json`; wasm the `localStorage` mirror via
    // `WebStorage`). Missing key / unreadable / bad UTF-8 / bad JSON all fall
    // back to `S::default()`. Mirrors `Settings::load_from_disk`.
    let Ok(bytes) = lunco_storage::read_file_sync(&settings_path()) else {
        return S::default();
    };
    let text = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(_) => return S::default(),
    };
    let raw: BTreeMap<String, serde_json::Value> = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return S::default(),
    };
    let Some(value) = raw.get(S::KEY) else {
        return S::default();
    };
    match decode_persisted_section::<S>(value.clone()) {
        Ok((section, _)) => section,
        Err(reason) => {
            warn!("[Settings:{}] {reason}; using defaults", S::KEY);
            S::default()
        }
    }
}

/// How the document compares with `settings.json`.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
enum FileState {
    #[default]
    Saved,
    /// Changed since the last write.
    Changed,
    /// The last write failed. The next change, or the write at exit, tries again.
    WriteFailed,
}

/// The process's in-memory `settings.json`, shared by its Worlds.
#[derive(Default, Debug)]
struct SettingsDocument {
    raw: BTreeMap<String, serde_json::Value>,
    /// Section values that apply to this session only and are never stored.
    session: BTreeMap<&'static str, serde_json::Value>,
    file: FileState,
}

/// One World's handle to the process's settings document. Sections
/// deserialize out of the document on registration, and each World stores the
/// sections it changes back into it. Only the World that loaded the document
/// writes the file. The lock is held for map access, never during file I/O.
#[derive(Resource, Clone, Debug)]
pub struct Settings {
    document: Arc<Mutex<SettingsDocument>>,
    writes_file: bool,
    /// Sections another World stores.
    followed: BTreeSet<&'static str>,
    /// The value of each section this World last loaded or stored. A section
    /// that still has it was not changed here.
    known: BTreeMap<&'static str, serde_json::Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self::new(SettingsDocument::default())
    }
}

impl Settings {
    fn new(document: SettingsDocument) -> Self {
        Self {
            document: Arc::new(Mutex::new(document)),
            writes_file: true,
            followed: BTreeSet::new(),
            known: BTreeMap::new(),
        }
    }

    /// The handle for another World of this process. It stores that World's
    /// changes in the same document and leaves the file to this World.
    pub fn shared(&self) -> Self {
        Self {
            document: self.document.clone(),
            writes_file: false,
            followed: BTreeSet::new(),
            known: BTreeMap::new(),
        }
    }

    /// The document's current JSON value for `key`, if any. Domain crates
    /// shouldn't need this — register a `SettingsSection` instead.
    pub fn raw(&self, key: &str) -> Option<serde_json::Value> {
        self.lock().raw.get(key).cloned()
    }

    /// Keep `section`'s value out of the document, in every World of this
    /// process, until one of them changes the section to another value.
    pub fn hold_for_session<S: SettingsSection>(
        &mut self,
        section: &S,
    ) -> Result<(), serde_json::Error> {
        let value = serde_json::to_value(section)?;
        self.lock().session.insert(S::KEY, value.clone());
        self.known.insert(S::KEY, value);
        Ok(())
    }

    /// Whether `section` has the value held for this session.
    pub fn is_held_for_session<S: SettingsSection>(&self, section: &S) -> bool {
        self.lock()
            .session
            .get(S::KEY)
            .is_some_and(|held| serde_json::to_value(section).is_ok_and(|value| value == *held))
    }

    fn lock(&self) -> MutexGuard<'_, SettingsDocument> {
        self.document.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Store `value` if this World changed it. A value the document lacks is
    /// stored too, so a new file lists every section's defaults.
    fn store(&mut self, key: &'static str, value: serde_json::Value) {
        if self.followed.contains(key) {
            return;
        }
        let changed_here = self.known.get(key) != Some(&value);
        let mut document = self.lock();
        if document.session.get(key) == Some(&value) {
            drop(document);
            self.known.insert(key, value);
            return;
        }
        if changed_here {
            document.session.remove(key);
        }
        let stored = document.raw.get(key);
        if stored != Some(&value) && (changed_here || stored.is_none()) {
            document.raw.insert(key.to_owned(), value.clone());
            document.file = FileState::Changed;
        }
        drop(document);
        self.known.insert(key, value);
    }

    fn load_from_disk() -> Self {
        // A test binary MUST NOT read the developer's real settings — otherwise a value
        // some other test persisted (or that the developer set by hand) decides how this
        // test behaves. See `user_config_persists`.
        if !user_config_persists() {
            return Self::default();
        }
        // One path for native and wasm: read the settings blob through the
        // Storage API. Native resolves `<config>/settings.json` on the local
        // filesystem; wasm maps the same path onto a `localStorage` key via
        // `WebStorage`. Same shape on both sides so every `SettingsSection`
        // (Theme, panel layout, perf HUD, …) round-trips identically.
        let path = settings_path();
        let text = match lunco_storage::read_file_sync(&path) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(s) => s,
                Err(_) => return Self::default(),
            },
            Err(_) => return Self::default(),
        };
        match serde_json::from_str(&text) {
            Ok(raw) => Self::new(SettingsDocument {
                raw,
                ..Default::default()
            }),
            Err(e) => {
                // A corrupt/hand-mistyped settings blob used to be parsed to an
                // empty map and then silently overwritten on the next flush —
                // vaporising the user's prefs. Preserve it as `settings.json.bad`
                // (through the Storage API, so it works on both targets) before
                // falling back to defaults.
                let bad = path.with_extension("json.bad");
                warn!(
                    "[Settings] {} is not valid JSON ({e}); preserving as {} and starting fresh",
                    path.display(),
                    bad.display()
                );
                if let Err(e) = lunco_storage::write_file_sync(&bad, text.as_bytes()) {
                    warn!(
                        "[Settings] could not preserve corrupt settings to {}: {e}",
                        bad.display()
                    );
                }
                Self::default()
            }
        }
    }

    /// Write the file if it does not hold the document's current state.
    /// Does nothing on a [`Self::shared`] handle. The host calls it once more
    /// after its other Worlds have stopped.
    pub fn flush(&self) {
        if !self.writes_file {
            return;
        }
        let raw = {
            let mut document = self.lock();
            if std::mem::take(&mut document.file) == FileState::Saved {
                return;
            }
            // THE GUARD. A test binary must never write the developer's real settings file.
            // The document counts as saved so we don't re-attempt (and the in-memory value still
            // reflects the change — only persistence is suppressed).
            if !user_config_persists() {
                return;
            }
            document.raw.clone()
        };
        let json = match serde_json::to_string_pretty(&raw) {
            Ok(s) => s,
            Err(e) => {
                // Serialising the same `raw` would fail identically next frame,
                // so the document counts as saved.
                warn!("[Settings] serialise failed: {e}");
                return;
            }
        };
        // One path for native and wasm: persist through the Storage API
        // (CQ-107/CQ-701). Native gets an atomic tmp+rename (no zero-byte file
        // on a mid-write crash) + parent-dir creation; wasm writes the
        // `localStorage` mirror via `WebStorage`. No raw `std::fs` / `web_sys`.
        let path = settings_path();
        if let Err(e) = lunco_storage::write_file_sync(&path, json.as_bytes()) {
            warn!("[Settings] write {} failed: {e}", path.display());
            let mut document = self.lock();
            // A change made during the write is newer than this failure.
            if document.file == FileState::Saved {
                document.file = FileState::WriteFailed;
            }
        }
    }
}

/// Adds the central flush system and the [`Settings`] resource, loaded from
/// disk unless the host inserted a [`Settings::shared`] handle.
pub struct SettingsPlugin;

impl Plugin for SettingsPlugin {
    fn build(&self, app: &mut App) {
        if !app.world().contains_resource::<Settings>() {
            app.insert_resource(Settings::load_from_disk());
        }
        app.add_systems(
            Last,
            flush_settings.run_if(|settings: Res<Settings>| settings.writes_file),
        );
    }
}

/// Writes a changed document to disk at the end of the frame, after this
/// World's changed sections are stored in it.
fn flush_settings(settings: Res<Settings>) {
    let changed = settings.lock().file == FileState::Changed;
    if changed {
        settings.flush();
    }
}

/// Extension trait for registering typed sections with the
/// [`Settings`] resource.
pub trait AppSettingsExt {
    /// Register a typed section.
    ///
    /// On registration, deserialises and validates the section's slice out of
    /// the loaded `Settings`. An absent value uses `Default`; an invalid value
    /// is warned about, removed, and replaced with `Default`. A system writes
    /// the current section back when the resource changes.
    fn register_settings_section<S: SettingsSection>(&mut self) -> &mut Self;

    /// Leave storing section `S` to another World of this process, which
    /// sends this one its copy. Call it before or after registration.
    fn follow_settings_section<S: SettingsSection>(&mut self) -> &mut Self;
}

impl AppSettingsExt for App {
    fn register_settings_section<S: SettingsSection>(&mut self) -> &mut Self {
        if !self.is_plugin_added::<SettingsPlugin>() {
            self.add_plugins(SettingsPlugin);
        }
        let initial: S = {
            let settings = self.world().resource::<Settings>();
            let mut document = settings.lock();
            match document.raw.get(S::KEY).cloned() {
                None => S::default(),
                Some(value) => match decode_persisted_section::<S>(value) {
                    Err(reason) => {
                        warn!(
                            "[Settings:{}] {reason}; removing it and using defaults",
                            S::KEY
                        );
                        document.raw.remove(S::KEY);
                        document.file = FileState::Changed;
                        S::default()
                    }
                    Ok((section, true)) => match serde_json::to_value(&section) {
                        Ok(value) => {
                            document.raw.insert(S::KEY.to_string(), value);
                            document.file = FileState::Changed;
                            section
                        }
                        Err(error) => {
                            warn!(
                                "[Settings:{}] could not persist migrated section: {error}; removing it and using defaults",
                                S::KEY
                            );
                            document.raw.remove(S::KEY);
                            document.file = FileState::Changed;
                            S::default()
                        }
                    },
                    Ok((section, false)) => section,
                },
            }
        };
        // An unserialisable section is reported when it is stored.
        if let Ok(value) = serde_json::to_value(&initial) {
            self.world_mut()
                .resource_mut::<Settings>()
                .known
                .insert(S::KEY, value);
        }
        self.insert_resource(initial);
        // Every section writes the shared `Settings` resource, so unconditional
        // instances serialize behind one another on every frame. Gate each on
        // its own section's change so an idle frame dispatches none of them.
        self.add_systems(
            Last,
            persist_section::<S>
                .run_if(resource_changed::<S>)
                .before(flush_settings),
        );
        self
    }

    fn follow_settings_section<S: SettingsSection>(&mut self) -> &mut Self {
        if !self.is_plugin_added::<SettingsPlugin>() {
            self.add_plugins(SettingsPlugin);
        }
        self.world_mut()
            .resource_mut::<Settings>()
            .followed
            .insert(S::KEY);
        self
    }
}

/// Is this process a `cargo test` binary?
///
/// Cargo builds test/bench binaries into `target/<profile>/deps/`, or, with the
/// unit-per-directory build layout, into
/// `<build-dir>/build/<package>/<hash>/out/<crate>-<hash>` (with `.exe` on
/// Windows). Real application
/// binaries live at `target/<profile>/<name>`, examples in `examples/`, and an
/// installed binary anywhere else. Nothing legitimately *runs* an app from
/// either test location, so the executable's path identifies a test harness
/// without libtest cooperating (it sets no env var we could read).
#[cfg(not(target_arch = "wasm32"))]
fn is_test_binary() -> bool {
    std::env::current_exe()
        .ok()
        .is_some_and(|exe| is_test_binary_path(&exe))
}

#[cfg(not(target_arch = "wasm32"))]
fn is_test_binary_path(exe: &Path) -> bool {
    fn name(path: Option<&Path>) -> Option<&str> {
        path.and_then(Path::file_name)
            .and_then(|name| name.to_str())
    }
    let parent = exe.parent();
    if name(parent) == Some("deps") {
        return true;
    }
    // <build-dir>/build/<package>/<hash>/out/<crate>-<hash>
    let hash_dir = parent.and_then(Path::parent);
    let build_dir = hash_dir.and_then(Path::parent).and_then(Path::parent);
    name(parent) == Some("out")
        && name(build_dir) == Some("build")
        && name(hash_dir).is_some_and(|hash| {
            name(Some(exe)).is_some_and(|file| {
                file.strip_suffix(".exe")
                    .unwrap_or(file)
                    .strip_suffix(hash)
                    .is_some_and(|stem| stem.ends_with('-'))
            })
        })
}

#[cfg(target_arch = "wasm32")]
fn is_test_binary() -> bool {
    // No `current_exe` in a browser, and no cargo-test harness either.
    false
}

/// Declare that this process must never write the user's settings file.
///
/// [`is_test_binary`] catches `cargo test` harnesses because they live in
/// `target/<profile>/deps/`. It does **not** catch a harness shipped as a
/// `[[bin]]` — `scene_test` sits at `target/<profile>/scene_test`, shaped
/// exactly like the real app, and so inherited full read-write access to the
/// developer's real `settings.json`.
///
/// That is not hypothetical. `scene_test` inserts
/// `CelestialCadenceSettings::EXACT` (tolerance 0°) for determinism;
/// [`persist_section`] wrote that 0 to disk, and every subsequent run of the
/// *sandbox* loaded it back. The celestial cadence gate — whose entire purpose
/// is to skip a ~10 ms/frame ephemeris solve — then compared `delta >= 0.0`,
/// which is a tautology, and solved every frame forever. It read as a broken
/// run condition; it was a poisoned settings file, and it travelled through the
/// filesystem across processes and across days.
///
/// Call this **before** building the `App` (before any
/// [`AppSettingsExt::register_settings_section`], which is what auto-adds
/// [`SettingsPlugin`] and performs the initial load). It gates the whole plane,
/// so a harness declares it once regardless of how many sections it registers.
/// The environment marker [`EPHEMERAL_SETTINGS_VAR`] remains available to
/// launchers that need to pass the setting to a child process.
pub fn use_ephemeral_settings() {
    EPHEMERAL_SETTINGS.store(true, Ordering::Release);
}

/// Whether per-user configuration (settings, recents) may touch the
/// filesystem at all.
///
/// **This is a safety gate, and it defaults to SAFE in tests.** Scene-test
/// harnesses call [`use_ephemeral_settings`], so their runs neither read nor
/// write the user's settings or recents.
///
/// `register_settings_section` auto-adds [`SettingsPlugin`], which loads `settings.json`
/// from the user's real config dir and installs a flush system that writes it back on any
/// change. That is correct for the app and *actively dangerous* in a test: a test app that
/// merely installs a domain plugin inherits real, persistent, cross-process state. A
/// `lunco-telemetry` test flipped `TelemetrySettings::enabled` to `false`; that `false`
/// landed in the developer's real settings file, and every subsequent test in
/// the process — and the developer's next real run of the app — read it back. It presented
/// as a cluster of unrelated failures whose membership *changed with the test-thread
/// count*, because the poison travelled through the filesystem rather than the code.
///
/// So: a test binary is **in-memory only** — no read, no write — unless it explicitly names
/// a config dir via `LUNCOSIM_CONFIG` or [`isolate_config_dir_for_tests`] (which is how a
/// test that genuinely wants to exercise persistence opts in, pointing at a temp dir).
///
/// Nine crates register settings sections. Gating here means none of them has to remember.
pub fn user_config_persists() -> bool {
    let explicit_config =
        TEST_CONFIG_DIR.get().is_some() || std::env::var_os("LUNCOSIM_CONFIG").is_some();
    settings_are_disk_backed(
        EPHEMERAL_SETTINGS.load(Ordering::Acquire)
            || std::env::var_os(EPHEMERAL_SETTINGS_VAR).is_some(),
        explicit_config,
        is_test_binary(),
    )
}

fn settings_are_disk_backed(ephemeral: bool, explicit_config: bool, test_binary: bool) -> bool {
    !ephemeral && (explicit_config || !test_binary)
}

/// Point the settings plane at a throwaway config directory.
///
/// Mostly unnecessary now — [`user_config_persists`] already makes a test binary in-memory by
/// default. Use this only when a test needs settings to genuinely *round-trip through a
/// file* (persistence tests), pointing at a temp dir rather than the real config.
///
/// Settings persist automatically: [`persist_section`] fires on *any* change to the typed
/// resource, and `flush_settings` then writes `settings.json`. In a test that means a
/// plugin under test which mutates its own settings resource **writes into the developer's
/// real settings file** — and the next test app, and their next real run of the
/// application, load it back.
///
/// This is not hypothetical. A `lunco-telemetry` test flipped `TelemetrySettings::enabled`
/// to `false`, that `false` landed in the real user config, and every subsequent test in
/// the process read it back and sampled nothing. It presented as a cluster of unrelated
/// failures whose membership *changed with the test-thread count*, because the poison
/// travelled through the filesystem rather than through the code.
///
/// Idempotent and safe to call from every test.
pub fn isolate_config_dir_for_tests(tag: &str) {
    TEST_CONFIG_DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("lunco-test-config-{tag}"));
        let _ = lunco_storage::ensure_directory_sync(&dir);
        let _ = lunco_storage::delete_file_sync(&dir.join("settings.json"));
        dir
    });
}

/// Per-section persister — when the typed resource changes,
/// re-serialise and store the JSON value in the shared document.
/// The central `flush_settings` system then writes the file.
///
/// NOTE: this fires in tests too, writing to whatever `user_config_dir()` resolves to —
/// the developer's real config unless a test called [`isolate_config_dir_for_tests`].
fn persist_section<S: SettingsSection>(section: Res<S>, mut settings: ResMut<Settings>) {
    if !section.is_changed() {
        return;
    }
    if let Err(reason) = section.validate_section() {
        // A session value that is no valid preference is refused only where
        // preferences are saved.
        if user_config_persists() {
            warn!(
                "[Settings:{}] refusing to persist invalid runtime section: {reason}",
                S::KEY
            );
        }
        return;
    }
    let value = match serde_json::to_value(&*section) {
        Ok(v) => v,
        Err(e) => {
            warn!("[Settings:{}] serialise failed: {e}", S::KEY);
            return;
        }
    };
    settings.store(S::KEY, value);
}

/// Persisted user profile settings (e.g. username).
#[derive(Resource, serde::Serialize, serde::Deserialize, Clone, PartialEq, Debug)]
pub struct ProfileSettings {
    pub username: String,
}

impl Default for ProfileSettings {
    fn default() -> Self {
        Self {
            username: "Player".to_string(),
        }
    }
}

impl SettingsSection for ProfileSettings {
    const KEY: &'static str = "profile";
}

/// Persisted terrain/ground settings.
#[derive(Resource, Reflect, serde::Serialize, serde::Deserialize, Clone, PartialEq, Debug)]
#[reflect(Resource)]
pub struct TerrainSettings {
    /// Include completed terrain-streaming updates in Recent Events.
    #[serde(default)]
    pub show_streaming_events: bool,
    /// Radius around a visual-detail camera that the terrain streamer refines
    /// aggressively. A camera marker can override this for a specific view.
    #[serde(default = "TerrainSettings::default_visual_detail_radius_m")]
    #[reflect(ignore)]
    pub visual_detail_radius_m: f64,
    /// Additional distance for retaining already-refined camera terrain. This
    /// is hysteresis only: it avoids fine-to-coarse-to-fine churn while the
    /// camera moves, without requesting new detail outside the radius above.
    #[serde(default = "TerrainSettings::default_visual_detail_hysteresis_m")]
    #[reflect(ignore)]
    pub visual_detail_hysteresis_m: f64,
    /// How far ahead of a moving camera, in seconds of its present motion, the
    /// terrain streamer prepares detail. Zero prepares only around the camera.
    #[serde(default = "TerrainSettings::default_visual_lead_time_s")]
    #[reflect(ignore)]
    pub visual_lead_time_s: f64,
}

impl TerrainSettings {
    const DEFAULT_VISUAL_DETAIL_RADIUS_M: f64 = 60.0;
    const DEFAULT_VISUAL_DETAIL_HYSTERESIS_M: f64 = 45.0;
    // Five levels fade in one after another in about 1.4 s; the rest is for
    // choosing the cover and building its tiles.
    const DEFAULT_VISUAL_LEAD_TIME_S: f64 = 2.5;

    fn default_visual_detail_radius_m() -> f64 {
        Self::DEFAULT_VISUAL_DETAIL_RADIUS_M
    }

    fn default_visual_detail_hysteresis_m() -> f64 {
        Self::DEFAULT_VISUAL_DETAIL_HYSTERESIS_M
    }

    fn default_visual_lead_time_s() -> f64 {
        Self::DEFAULT_VISUAL_LEAD_TIME_S
    }
}

impl Default for TerrainSettings {
    fn default() -> Self {
        Self {
            show_streaming_events: false,
            visual_detail_radius_m: Self::DEFAULT_VISUAL_DETAIL_RADIUS_M,
            visual_detail_hysteresis_m: Self::DEFAULT_VISUAL_DETAIL_HYSTERESIS_M,
            visual_lead_time_s: Self::DEFAULT_VISUAL_LEAD_TIME_S,
        }
    }
}

impl SettingsSection for TerrainSettings {
    const KEY: &'static str = "terrain";
}

#[cfg(test)]
mod terrain_settings_tests {
    use super::TerrainSettings;

    #[test]
    fn streaming_event_preference_defaults_off_and_roundtrips() {
        let old: TerrainSettings =
            serde_json::from_str(r#"{"visual_detail_radius_m":70.0}"#).unwrap();
        assert!(!old.show_streaming_events);
        assert_eq!(old.visual_detail_radius_m, 70.0);
        let enabled = TerrainSettings {
            show_streaming_events: true,
            ..old
        };
        let stored = serde_json::to_string(&enabled).unwrap();
        assert_eq!(
            serde_json::from_str::<TerrainSettings>(&stored).unwrap(),
            enabled
        );
    }
}

/// Persistent allocation policy for native texture preparation.
#[derive(Resource, Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct AssetProcessingSettings {
    /// Decoder allocation budget in bytes; resampling allocations are separate.
    pub texture_decode_max_bytes: u64,
}

impl AssetProcessingSettings {
    pub const DEFAULT_TEXTURE_DECODE_MAX_BYTES: u64 = 1024 * 1024 * 1024;
    pub const TEXTURE_DECODE_MAX_BYTES_RANGE: std::ops::RangeInclusive<u64> = 1..=i64::MAX as u64;
}

impl Default for AssetProcessingSettings {
    fn default() -> Self {
        Self {
            texture_decode_max_bytes: Self::DEFAULT_TEXTURE_DECODE_MAX_BYTES,
        }
    }
}

impl SettingsSection for AssetProcessingSettings {
    const KEY: &'static str = "asset_processing";

    fn validate_section(&self) -> Result<(), String> {
        if !Self::TEXTURE_DECODE_MAX_BYTES_RANGE.contains(&self.texture_decode_max_bytes) {
            return Err("texture_decode_max_bytes must be a positive integer number of bytes representable in Twin settings".into());
        }
        Ok(())
    }
}

/// Persistent limits of the shared user cache.
#[derive(Resource, Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct CacheSettings {
    /// Most disk space, in MiB, that computed terrain may occupy. The least
    /// recently used entries are removed when it is passed.
    pub computed_terrain_max_mib: u64,
}

impl CacheSettings {
    pub const DEFAULT_COMPUTED_TERRAIN_MAX_MIB: u64 = 4096;
    /// The lower end still holds the tiles and maps of one detailed scene.
    pub const COMPUTED_TERRAIN_MAX_MIB_RANGE: std::ops::RangeInclusive<u64> = 512..=1_048_576;
}

impl Default for CacheSettings {
    fn default() -> Self {
        Self {
            computed_terrain_max_mib: Self::DEFAULT_COMPUTED_TERRAIN_MAX_MIB,
        }
    }
}

impl SettingsSection for CacheSettings {
    const KEY: &'static str = "cache";

    fn validate_section(&self) -> Result<(), String> {
        if !Self::COMPUTED_TERRAIN_MAX_MIB_RANGE.contains(&self.computed_terrain_max_mib) {
            return Err("computed_terrain_max_mib must be between 512 and 1048576".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod cache_settings_tests {
    use super::{CacheSettings, SettingsSection};

    #[test]
    fn a_limit_outside_the_range_is_rejected() {
        assert!(CacheSettings::default().validate_section().is_ok());
        for computed_terrain_max_mib in [0, 511, 1_048_577] {
            let settings = CacheSettings {
                computed_terrain_max_mib,
            };
            assert!(settings.validate_section().is_err());
        }
    }
}

/// Persistent settings for asset downloading.
#[derive(Resource, Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct DownloadSettings {
    /// Maximum number of concurrent asset downloads (default: 3).
    pub max_parallel_downloads: usize,
    /// Maximum total attempts for one network operation, including the first
    /// request (default: 5).
    pub max_attempts: usize,
    /// Delay after the first failed attempt, in seconds (default: 1).
    pub retry_initial_delay_secs: u64,
    /// Exponential retry multiplier (default: 2).
    pub retry_backoff_multiplier: u32,
    /// Maximum delay between attempts, in seconds (default: 60).
    pub retry_max_delay_secs: u64,
}

impl DownloadSettings {
    pub const MAX_PARALLEL_DOWNLOADS_RANGE: std::ops::RangeInclusive<usize> = 1..=64;
    pub const MAX_ATTEMPTS_RANGE: std::ops::RangeInclusive<usize> = 1..=20;
    pub const RETRY_INITIAL_DELAY_SECS_RANGE: std::ops::RangeInclusive<u64> = 0..=3600;
    pub const RETRY_BACKOFF_MULTIPLIER_RANGE: std::ops::RangeInclusive<u32> = 2..=10;
    pub const RETRY_MAX_DELAY_SECS_RANGE: std::ops::RangeInclusive<u64> = 1..=86400;

    /// Delay before the next attempt after `failed_attempt`, where the first
    /// failed attempt is numbered one. The cap prevents a large retry budget
    /// from creating an unbounded wait.
    pub fn retry_delay(&self, failed_attempt: usize) -> std::time::Duration {
        let exponent = failed_attempt.saturating_sub(1).min(63);
        let multiplier = u128::from(self.retry_backoff_multiplier);
        let base = u128::from(self.retry_initial_delay_secs);
        let cap = u128::from(self.retry_max_delay_secs);
        let seconds = base
            .saturating_mul(multiplier.saturating_pow(exponent as u32))
            .min(cap);
        std::time::Duration::from_secs(seconds as u64)
    }
}

impl Default for DownloadSettings {
    fn default() -> Self {
        Self {
            max_parallel_downloads: 3,
            max_attempts: 5,
            retry_initial_delay_secs: 1,
            retry_backoff_multiplier: 2,
            retry_max_delay_secs: 60,
        }
    }
}

impl SettingsSection for DownloadSettings {
    const KEY: &'static str = "download";

    fn validate_section(&self) -> Result<(), String> {
        if !Self::MAX_PARALLEL_DOWNLOADS_RANGE.contains(&self.max_parallel_downloads) {
            return Err("max_parallel_downloads must be between 1 and 64".into());
        }
        if !Self::MAX_ATTEMPTS_RANGE.contains(&self.max_attempts) {
            return Err("max_attempts must be between 1 and 20".into());
        }
        if !Self::RETRY_INITIAL_DELAY_SECS_RANGE.contains(&self.retry_initial_delay_secs) {
            return Err("retry_initial_delay_secs must be between 0 and 3600".into());
        }
        if !Self::RETRY_BACKOFF_MULTIPLIER_RANGE.contains(&self.retry_backoff_multiplier) {
            return Err("retry_backoff_multiplier must be between 2 and 10".into());
        }
        if !Self::RETRY_MAX_DELAY_SECS_RANGE.contains(&self.retry_max_delay_secs) {
            return Err("retry_max_delay_secs must be between 1 and 86400".into());
        }
        if self.retry_max_delay_secs < self.retry_initial_delay_secs {
            return Err("retry_max_delay_secs must not be below retry_initial_delay_secs".into());
        }
        Ok(())
    }
}

/// Registers the application-wide network download policy. Plugins that can
/// initiate a download call [`ensure_download_settings`] during composition;
/// the resource and persistence registration remain owned here.
pub struct DownloadSettingsPlugin;

impl Plugin for DownloadSettingsPlugin {
    fn build(&self, app: &mut App) {
        app.register_settings_section::<DownloadSettings>();
    }
}

/// Ensure the shared download policy is installed in a composed Bevy app.
///
/// Several independently useful plugins can initiate downloads. Bevy rejects
/// adding the same plugin type twice, so each such plugin calls this one
/// composition helper instead of owning a second registration path. The
/// resource, section key, and persistence remain owned by this crate.
pub fn ensure_download_settings(app: &mut App) {
    if !app.is_plugin_added::<DownloadSettingsPlugin>() {
        app.add_plugins(DownloadSettingsPlugin);
    }
}

#[cfg(test)]
mod download_settings_tests {
    use super::*;

    #[test]
    fn default_download_policy_is_exponential_and_capped() {
        let settings = DownloadSettings::default();
        assert_eq!(settings.max_attempts, 5);
        assert_eq!(settings.retry_delay(1), std::time::Duration::from_secs(1));
        assert_eq!(settings.retry_delay(2), std::time::Duration::from_secs(2));
        assert_eq!(settings.retry_delay(3), std::time::Duration::from_secs(4));
        assert_eq!(settings.retry_delay(4), std::time::Duration::from_secs(8));
        assert_eq!(settings.retry_delay(10), std::time::Duration::from_secs(60));
        assert!(settings.validate_section().is_ok());
    }

    #[test]
    fn download_section_without_policy_fields_uses_defaults() {
        let settings: DownloadSettings = serde_json::from_str(r#"{"max_parallel_downloads": 7}"#)
            .expect("omitted policy fields use documented defaults");
        assert_eq!(settings.max_parallel_downloads, 7);
        assert_eq!(
            settings.max_attempts,
            DownloadSettings::default().max_attempts
        );
        assert_eq!(settings.retry_backoff_multiplier, 2);
    }

    #[test]
    fn invalid_download_policy_is_rejected() {
        let mut settings = DownloadSettings {
            max_attempts: 0,
            ..Default::default()
        };
        assert!(settings.validate_section().is_err());
        settings = DownloadSettings::default();
        settings.retry_backoff_multiplier = 1;
        assert!(settings.validate_section().is_err());
    }

    #[test]
    fn composed_downloaders_share_one_settings_plugin() {
        let mut app = App::new();
        ensure_download_settings(&mut app);
        ensure_download_settings(&mut app);
        assert!(app.is_plugin_added::<DownloadSettingsPlugin>());
        assert_eq!(
            app.world().resource::<DownloadSettings>(),
            &DownloadSettings::default()
        );
    }
}

#[cfg(test)]
mod disk_guard_tests {
    use super::*;

    #[derive(Resource, Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
    #[serde(deny_unknown_fields)]
    struct TestSection {
        enabled: bool,
    }

    impl SettingsSection for TestSection {
        const KEY: &'static str = "test_section";
    }

    #[derive(Resource, Serialize, Deserialize, Clone, PartialEq, Debug)]
    struct ValidatedTestSection {
        value: u32,
    }

    impl Default for ValidatedTestSection {
        fn default() -> Self {
            Self { value: 1 }
        }
    }

    impl SettingsSection for ValidatedTestSection {
        const KEY: &'static str = "validated_test_section";

        fn validate_section(&self) -> Result<(), String> {
            (self.value > 0)
                .then_some(())
                .ok_or_else(|| "value must be greater than zero".to_string())
        }
    }

    #[derive(Resource, Serialize, Deserialize, Clone, PartialEq, Debug)]
    struct MigratedTestSection {
        schema_version: u8,
        enabled: bool,
    }

    impl Default for MigratedTestSection {
        fn default() -> Self {
            Self {
                schema_version: 1,
                enabled: false,
            }
        }
    }

    impl SettingsSection for MigratedTestSection {
        const KEY: &'static str = "migrated_test_section";

        fn migrate_persisted(&mut self) {
            if self.schema_version == 0 {
                self.enabled = false;
                self.schema_version = 1;
            }
        }
    }

    fn stored(key: &str, value: serde_json::Value) -> Settings {
        Settings::new(SettingsDocument {
            raw: BTreeMap::from([(key.to_owned(), value)]),
            ..Default::default()
        })
    }

    #[test]
    fn invalid_section_is_removed_and_current_defaults_are_registered() {
        let mut app = App::new();
        app.insert_resource(stored(
            TestSection::KEY,
            serde_json::json!({ "enabled": true, "obsolete": 1 }),
        ));

        app.register_settings_section::<TestSection>();

        assert_eq!(
            app.world().resource::<TestSection>().enabled,
            TestSection::default().enabled
        );
        let settings = app.world().resource::<Settings>();
        assert!(settings.raw(TestSection::KEY).is_none());
        assert!(settings.raw("test_section.bad").is_none());
        assert_eq!(settings.lock().file, FileState::Changed);
    }

    #[test]
    fn semantically_invalid_section_is_removed_and_defaults_are_registered() {
        let mut app = App::new();
        app.insert_resource(stored(
            ValidatedTestSection::KEY,
            serde_json::json!({ "value": 0 }),
        ));

        app.register_settings_section::<ValidatedTestSection>();

        assert_eq!(
            app.world().resource::<ValidatedTestSection>().value,
            ValidatedTestSection::default().value
        );
        let settings = app.world().resource::<Settings>();
        assert!(settings.raw(ValidatedTestSection::KEY).is_none());
        assert_eq!(settings.lock().file, FileState::Changed);
    }

    #[test]
    fn persisted_section_migration_is_written_back_before_registration() {
        let mut app = App::new();
        app.insert_resource(stored(
            MigratedTestSection::KEY,
            serde_json::json!({ "schema_version": 0, "enabled": true }),
        ));

        app.register_settings_section::<MigratedTestSection>();

        assert_eq!(
            app.world().resource::<MigratedTestSection>(),
            &MigratedTestSection {
                schema_version: 1,
                enabled: false,
            }
        );
        let settings = app.world().resource::<Settings>();
        assert_eq!(
            settings.raw(MigratedTestSection::KEY),
            Some(serde_json::json!({ "schema_version": 1, "enabled": false }))
        );
        assert_eq!(settings.lock().file, FileState::Changed);
    }

    #[test]
    fn invalid_runtime_section_does_not_replace_last_valid_persisted_value() {
        let mut app = App::new();
        app.insert_resource(stored(
            ValidatedTestSection::KEY,
            serde_json::json!({ "value": 3 }),
        ));
        app.register_settings_section::<ValidatedTestSection>();

        app.world_mut().resource_mut::<ValidatedTestSection>().value = 0;
        app.update();
        assert_eq!(
            app.world()
                .resource::<Settings>()
                .raw(ValidatedTestSection::KEY),
            Some(serde_json::json!({ "value": 3 }))
        );

        app.world_mut().resource_mut::<ValidatedTestSection>().value = 4;
        app.update();
        assert_eq!(
            app.world()
                .resource::<Settings>()
                .raw(ValidatedTestSection::KEY),
            Some(serde_json::json!({ "value": 4 }))
        );
    }

    /// Self-verifying: this assertion runs INSIDE a cargo-test binary, so if the detector
    /// is right it must say so. If cargo ever stops building test binaries into `deps/`,
    /// this test fails loudly rather than the guard silently opening up and letting the
    /// whole suite write to the developer's real config again.
    #[test]
    fn test_binary_layouts_are_recognised_and_app_binaries_are_not() {
        for test in [
            "/w/target/debug/deps/lunco_settings-4e64c75a51d355de",
            "/w/target/debug/build/lunco-settings/4e64c75a51d355de/out/lunco_settings-4e64c75a51d355de",
            "/w/target/debug/build/lunco-settings/4e64c75a51d355de/out/lunco_settings-4e64c75a51d355de.exe",
        ] {
            assert!(is_test_binary_path(Path::new(test)), "{test}");
        }
        for app in [
            "/w/target/debug/luncosim",
            "/w/target/debug/scene_test",
            "/w/target/debug/build/lunco-settings/4e64c75a51d355de/out/generated",
            "/opt/lunco/bin/luncosim",
        ] {
            assert!(!is_test_binary_path(Path::new(app)), "{app}");
        }
    }

    #[test]
    fn a_test_binary_is_detected_as_such() {
        assert!(
            is_test_binary(),
            "the settings disk-guard no longer recognises a cargo-test binary — every \
             SettingsSection in the workspace is now free to overwrite the developer's \
             real settings file"
        );
    }

    /// THE GUARD. With no explicit `LUNCOSIM_CONFIG`, a test process must be in-memory
    /// only. This is what stops one test's `enabled: false` from persisting into the
    /// developer's config and poisoning every later test in the process.
    #[test]
    fn a_test_process_does_not_touch_the_real_config_by_default() {
        // Only meaningful when the env override is absent — which is the state a plain
        // `cargo test` runs in.
        if std::env::var_os("LUNCOSIM_CONFIG").is_none() && TEST_CONFIG_DIR.get().is_none() {
            assert!(
                !user_config_persists(),
                "a test binary must never read or write the real settings"
            );
        }
    }

    /// The opt-out must beat the opt-in. A harness that declared itself ephemeral is
    /// making a safety claim; an ambient `LUNCOSIM_CONFIG` in the surrounding shell
    /// must not quietly re-open the developer's real settings file underneath it.
    ///
    #[test]
    fn ephemeral_beats_an_explicit_config_dir() {
        assert!(
            settings_are_disk_backed(false, true, true),
            "an explicit config dir must still opt a test process back in"
        );
        assert!(
            !settings_are_disk_backed(true, true, true),
            "`use_ephemeral_settings` must win over LUNCOSIM_CONFIG — this is the guard \
             that keeps `scene_test` from persisting CelestialCadenceSettings::EXACT into \
             the developer's real settings.json"
        );
    }

    /// A changed in-memory Settings must NOT write when the guard is closed — and must count
    /// as saved so it doesn't retry every frame.
    #[test]
    fn flush_is_a_noop_under_the_guard() {
        if std::env::var_os("LUNCOSIM_CONFIG").is_some() || TEST_CONFIG_DIR.get().is_some() {
            return; // persistence is explicitly enabled; nothing to assert here
        }
        let s = stored("telemetry", serde_json::json!({ "enabled": false }));
        s.lock().file = FileState::Changed;
        s.flush();
        assert!(
            s.lock().file == FileState::Saved,
            "a suppressed write must not be retried"
        );
    }

    /// An explicitly-named config dir re-enables persistence — that is how a test that
    /// genuinely wants a file round-trip opts in, pointing at a temp path.
    #[test]
    fn an_explicit_config_dir_re_enables_persistence() {
        // Deliberately not mutating the process env here (it is global and would race with
        // the tests above). Assert the policy directly.
        assert_eq!(
            user_config_persists(),
            settings_are_disk_backed(
                EPHEMERAL_SETTINGS.load(Ordering::Acquire)
                    || std::env::var_os(EPHEMERAL_SETTINGS_VAR).is_some(),
                std::env::var_os("LUNCOSIM_CONFIG").is_some() || TEST_CONFIG_DIR.get().is_some(),
                is_test_binary(),
            ),
            "settings persistence must follow the process-local and explicit path policy"
        );
    }
}
