//! `twin.toml` — the Twin manifest.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use uuid::Uuid;

use crate::downloads::{SourceRequest, git_request, zip_request};

use lunco_storage::{FileStorage, Storage, StorageError, StorageHandle};

use crate::error::TwinError;

/// Collapse a [`StorageError`] into the `std::io::Error` that
/// [`TwinError::Io`] carries, so routing manifest I/O through
/// `lunco-storage` (instead of direct `std::fs`, which is clippy-banned
/// here and absent on wasm) keeps the existing error shape.
fn storage_io(e: StorageError) -> std::io::Error {
    match e {
        StorageError::Io(io) => io,
        other => std::io::Error::other(other.to_string()),
    }
}

fn unknown_field_path(path: &serde_ignored::Path<'_>) -> String {
    fn collect(path: &serde_ignored::Path<'_>, segments: &mut Vec<String>) {
        match path {
            serde_ignored::Path::Root => {}
            serde_ignored::Path::Seq { parent, index } => {
                segments.push(index.to_string());
                collect(parent, segments);
            }
            serde_ignored::Path::Map { parent, key } => {
                segments.push(key.clone());
                collect(parent, segments);
            }
            serde_ignored::Path::Some { parent }
            | serde_ignored::Path::NewtypeStruct { parent }
            | serde_ignored::Path::NewtypeVariant { parent } => collect(parent, segments),
        }
    }

    let mut segments = Vec::new();
    collect(path, &mut segments);
    segments.reverse();
    segments.join(".")
}

/// Name of the Twin manifest file at the root of a Twin folder.
pub const MANIFEST_FILENAME: &str = "twin.toml";

/// Directory where host-owned experiment results are persisted inside a Twin.
pub const RESULTS_DIR_NAME: &str = "results";

/// The parsed contents of `twin.toml`.
///
/// Kept deliberately small. Fields are added as concrete UI flows need
/// them — speculative fields rot faster than they help.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TwinManifest {
    /// Human-readable name of the Twin.
    pub name: String,

    /// Optional long-form description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    /// Manifest schema version. Today always `"0.1.0"`; reserved for
    /// future breaking changes to the manifest format.
    pub version: String,

    /// Stable cross-session identity for this Twin/scenario.
    ///
    /// This is the **scenario id** the networking scenario-sync layer
    /// keys client asset caches on (`cache_dir()/scenarios/<uuid>/<revision>/…`).
    /// It is *stable* across restarts and renames once minted — unlike
    /// `TwinId(u64)` (re-minted every session) or the on-disk path
    /// (changes on move). The **content revision** (which assets make
    /// up the scenario *now*) is a separate SHA-256 digest computed by
    /// the scenario-manifest builder; the uuid says "this scenario",
    /// the digest says "this version of it".
    ///
    /// Optional for a plain local folder or a legacy manifest without a
    /// network scenario identity. Building a network scenario manifest
    /// requires this field; the scenario identity is never derived from a
    /// filesystem path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uuid: Option<Uuid>,

    /// Authored initial task layout, resolved after perspective admission.
    /// May identify an application task or a Twin policy's `twin/<local-id>`.
    /// A saved personal selection or explicit host launch takes precedence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_perspective: Option<String>,

    /// Other Twins whose files this Twin uses (`[[dependencies]]`). Files of
    /// this Twin address them as `twin://<name>/…`; see
    /// [`TwinDependencies`](crate::TwinDependencies).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<TwinDependencyRef>,

    /// USD domain settings (`[usd]` section). Holds the Twin's starting
    /// scene; absent for Twins with no USD content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usd: Option<UsdManifest>,

    /// SysML v2 domain settings (`[sysml]` section). `root` selects the
    /// entry-point source; `paths` declares additional Twin-relative source
    /// roots. When omitted, the indexed Twin files remain the discovery
    /// authority.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sysml: Option<SysmlManifest>,

    /// Twin-owned verification-case mappings (`[verification]` section).
    ///
    /// SysML names the normative verification case; this registry binds that
    /// qualified name to the authored USD scene and Rhai observer that execute
    /// it.  The mapping is metadata only: it never duplicates SysML source or
    /// embeds a requirement threshold in Rust.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<VerificationManifest>,

    /// Component ownership records (`[[components]]`).
    ///
    /// A component record points at its normative SysML source and an exact
    /// qualified verification case.  The case supplies the Twin-relative
    /// USD fixture and Rhai observer, keeping executable test wiring in one
    /// registry while making component ownership explicit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<ComponentManifest>,

    /// Modelica domain settings (`[modelica]` section). Holds the Twin's
    /// Modelica search roots and explicitly declared external libraries.
    /// Absent means the domain discovers package roots from the indexed Twin
    /// files without adding a manifest-owned search path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modelica: Option<ModelicaManifest>,

    /// Edit-journal settings (`[journal]` section). Absent means the
    /// defaults in [`JournalManifest`] — a session-only journal that
    /// writes nothing to disk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal: Option<JournalManifest>,

    /// Explicit native hook providers approved by this Twin. A provider is
    /// never discovered from USD or loaded from an arbitrary script path; its
    /// relative library path is declared here and validated before the native
    /// host opens it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub native_plugins: Vec<NativePluginManifest>,

    /// Generic project-owned settings (`[settings]`). Keys are namespaced
    /// strings and values are scalar TOML values. This is the extensibility
    /// seam for Twin policy: adding a new setting does not add a Rust field or
    /// a new global application setting section.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, TwinSettingValue>,

    /// Lowest component versions this Twin needs (`[requires]`): `engine` for
    /// the LunCoSim build, `modelica.<Library>` for a bundled Modelica library,
    /// each a SemVer version. Checked on open by
    /// [`check_twin_requirements`](crate::check_twin_requirements); absent
    /// means nothing is checked.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requires: BTreeMap<String, String>,

    /// Network hosts this Twin may reach (`[network]`). Absent means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<NetworkManifest>,

    /// Declared JSON documents (`[documents]`): role key to Twin-relative
    /// path, for example `runtime_ui = "ui/runtime_surfaces.json"`. Each
    /// engine owner reads only the document declared for its role; see
    /// [`DocumentRole`](crate::DocumentRole). Admitted by
    /// [`Twin::document_declarations`](crate::Twin::document_declarations).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub documents: BTreeMap<String, String>,
}

/// One `[[dependencies]]` entry: another Twin whose files this Twin uses.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TwinDependencyRef {
    /// The name this Twin's files use in `twin://<name>/…`. It has a meaning
    /// only in this Twin and need not be the other Twin's own name.
    pub name: String,
    /// The [`uuid`](TwinManifest::uuid) the other Twin must have. Without it
    /// any Twin in the folder is accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uuid: Option<Uuid>,
    /// Folder of the other Twin, relative to this `twin.toml`. It may lead
    /// outside this Twin (`../griffin`). An entry has `path`, `git` or `zip`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// Address of the Git repository that holds the other Twin, with one of
    /// `rev`, `version` and `branch`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
    /// A full commit or a tag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    /// The lowest version that works, from tags such as `v1.2.0`. A later
    /// compatible one is used when another Twin needs it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<semver::Version>,
    /// A branch; `twin.lock` keeps the commit it had when it was locked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Address of a zip archive that holds the other Twin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zip: Option<String>,
    /// Folder of the Twin in the repository or archive. Without it the Twin is
    /// found by `uuid`, or is the whole of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir: Option<PathBuf>,
}

/// Where a `[[dependencies]]` entry takes its Twin from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TwinDependencySource<'a> {
    Folder(&'a Path),
    Download {
        request: SourceRequest,
        subdir: Option<&'a Path>,
    },
}

impl TwinDependencyRef {
    /// Where the Twin comes from, or what the entry gets wrong.
    pub fn source(&self) -> Result<TwinDependencySource<'_>, String> {
        let git_only = [
            ("rev", self.rev.is_some()),
            ("version", self.version.is_some()),
            ("branch", self.branch.is_some()),
        ];
        let git_only = git_only.iter().find(|(_, given)| *given);
        match (&self.path, &self.git, &self.zip) {
            (Some(path), None, None) => match git_only {
                Some((key, _)) => Err(format!("`{key}` belongs to `git`, not to `path`")),
                None if self.subdir.is_some() => {
                    Err("`subdir` belongs to `git` or `zip`, not to `path`".to_owned())
                }
                None => Ok(TwinDependencySource::Folder(path)),
            },
            (None, Some(git), None) => Ok(TwinDependencySource::Download {
                request: git_request(
                    git,
                    self.rev.clone(),
                    self.version.clone(),
                    self.branch.clone(),
                )?,
                subdir: self.subdir.as_deref(),
            }),
            (None, None, Some(zip)) => match git_only {
                Some((key, _)) => Err(format!(
                    "`{key}` belongs to `git`; an archive is chosen by its address"
                )),
                None => Ok(TwinDependencySource::Download {
                    request: zip_request(zip)?,
                    subdir: self.subdir.as_deref(),
                }),
            },
            (None, None, None) => {
                Err("it says not where the Twin is: give `path`, `git` or `zip`".to_owned())
            }
            _ => Err(
                "give only one of `path`, `git` and `zip`. To use a local folder on this \
                      computer only, run `luncosim twin override`"
                    .to_owned(),
            ),
        }
    }
}

/// The `[network]` section of `twin.toml`: the hosts the Twin's scripts may
/// reach, each a bare lower-case host name (`api.open-meteo.com`). Only
/// `https` URLs whose host is listed exactly are allowed.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct NetworkManifest {
    /// Hosts `WatchJson` and Rhai `http_request` may fetch from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fetch_hosts: Vec<String>,
    /// Hosts whose pages `OpenWebPage` may open in the user's browser.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub page_hosts: Vec<String>,
}

/// Which list of `[network]` a request is checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkHostList {
    /// `fetch_hosts`: data the Twin's scripts and watches fetch.
    Fetch,
    /// `page_hosts`: pages opened in the user's browser.
    Page,
}

impl NetworkHostList {
    /// The `[network]` key of this list.
    pub fn key(self) -> &'static str {
        match self {
            Self::Fetch => "fetch_hosts",
            Self::Page => "page_hosts",
        }
    }
}

/// The host of an `https` URL, exactly as written (a port or user name stays
/// in it, so it never matches a declared host).
pub fn https_host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    Some(rest.split(['/', '?', '#']).next().unwrap_or_default())
}

impl TwinManifest {
    /// Allow `url` only if it is `https` and its host is declared exactly in
    /// this Twin's `[network]` `list`. Returns the host; the error names the
    /// host, the list and the Twin.
    pub fn allow_network_url<'a>(
        &self,
        list: NetworkHostList,
        url: &'a str,
    ) -> Result<&'a str, String> {
        let Some(host) = https_host(url) else {
            return Err(format!("only https URLs are allowed, not `{url}`"));
        };
        let hosts = self
            .network
            .as_ref()
            .map(|network| network.hosts(list))
            .unwrap_or_default();
        if hosts
            .iter()
            .any(|declared| NetworkManifest::is_host_name(declared) && declared == host)
        {
            return Ok(host);
        }
        Err(format!(
            "host `{host}` is not declared in [network] {} of Twin `{}`",
            list.key(),
            self.name
        ))
    }
}

impl NetworkManifest {
    /// The hosts declared in one list.
    pub fn hosts(&self, list: NetworkHostList) -> &[String] {
        match list {
            NetworkHostList::Fetch => &self.fetch_hosts,
            NetworkHostList::Page => &self.page_hosts,
        }
    }

    /// Whether `host` is a bare lower-case host name: labels of `a-z`, `0-9`
    /// and inner `-`, joined by single dots. A scheme, port, path or user
    /// name is not a host and is refused.
    pub fn is_host_name(host: &str) -> bool {
        !host.is_empty()
            && host.len() <= 253
            && host.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                    })
            })
    }
}

/// A scalar value persisted in a Twin's generic `[settings]` map.
///
/// Arrays and tables are intentionally not accepted here. A setting is a
/// small policy value, not an untyped document store; structured authoring
/// belongs in the owning domain's manifest section or USD/Rhai data.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TwinSettingValue {
    /// Boolean setting value.
    Bool(bool),
    /// Signed integer setting value.
    Integer(i64),
    /// Finite floating-point setting value.
    Number(f64),
    /// Text setting value.
    Text(String),
}

impl PartialEq for TwinSettingValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Integer(a), Self::Integer(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => a.to_bits() == b.to_bits(),
            (Self::Text(a), Self::Text(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for TwinSettingValue {}

/// The `[journal]` section of `twin.toml`.
///
/// The edit journal always records in memory — undo, replication and the
/// history panel read it live. This section governs only whether it is
/// **written to and read from `<twin>/history/journal.json`**.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct JournalManifest {
    /// Persist this Twin's edit history across sessions.
    ///
    /// **Off by default.** A journal file is a continuously-growing record
    /// of every authored edit; a Twin gets one only when its author asks
    /// for one, so merely opening a folder never starts writing into it.
    ///
    /// The flag is a single switch over both directions: off means the
    /// journal is neither loaded at open nor saved, so a session's history
    /// is always exactly what that session did. (Loading without saving
    /// would show a history that silently stops growing.)
    #[serde(default)]
    pub persist: bool,
}

/// One Twin-approved native hook provider (`[[native_plugins]]`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NativePluginManifest {
    /// Stable provider identity reported by the library descriptor.
    pub id: String,
    /// Twin-relative shared-library path.
    pub path: PathBuf,
    /// Whether this entry participates in the active Twin load.
    #[serde(default = "default_native_plugin_enabled")]
    pub enabled: bool,
}

impl NativePluginManifest {
    /// Validate the authored entry and resolve its path without touching disk.
    pub fn resolve(&self, twin_root: &Path) -> Result<PathBuf, String> {
        if self.id.is_empty() || self.id.chars().any(char::is_whitespace) {
            return Err("native plugin id must be non-empty and contain no whitespace".into());
        }
        let spelling = self
            .path
            .to_str()
            .ok_or_else(|| format!("native plugin `{}` path must be valid Unicode", self.id))?;
        let relative = spelling.replace('\\', "/");
        if relative.contains(':') || !crate::is_safe_relative_path(Path::new(&relative)) {
            return Err(format!(
                "native plugin `{}` path must be a non-empty Twin-relative path without a root, volume, or parent traversal",
                self.id
            ));
        }
        Ok(twin_root.join(relative))
    }
}

fn default_native_plugin_enabled() -> bool {
    true
}

/// The `[modelica]` section of `twin.toml`.
///
/// `paths` are Twin-relative Modelica search roots. A path may be `"."` to
/// make the Twin root the search root; the compiler still receives the same
/// standard source-root load operation used for every other Modelica library.
/// When omitted from the section, the Twin root is the declared search root.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelicaManifest {
    /// Twin-relative directories containing Modelica files or package roots.
    #[serde(default = "default_modelica_paths")]
    pub paths: Vec<PathBuf>,

    /// Additional Modelica libraries. Relative paths are resolved from the
    /// Twin root; `@bundled:source-bundle` names the application's packaged
    /// source bundle and is already owned by the generic source-root pipeline.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub externals: Vec<ModelicaExternal>,
}

impl Default for ModelicaManifest {
    fn default() -> Self {
        Self {
            paths: default_modelica_paths(),
            externals: Vec::new(),
        }
    }
}

fn default_modelica_paths() -> Vec<PathBuf> {
    vec![PathBuf::from(".")]
}

/// One entry in `[modelica].externals`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelicaExternal {
    /// Human-readable library name used in diagnostics and source-root ids.
    pub name: String,

    /// Absolute path, Twin-relative path, `twin://<dependency>/<directory>` of
    /// a used Twin, or a supported bundled-library identifier such as
    /// `@bundled:source-bundle`.
    pub path: PathBuf,
}

/// The `[usd]` section of `twin.toml`.
///
/// The Twin's `.usda` files are a referenceable asset library — not auto-loaded.
/// Full resolution rule in `docs/architecture/21-domain-usd.md`
/// § "Which stage opens".
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct UsdManifest {
    /// Entry-point USD stage — the one loaded as the active stage when
    /// the Twin opens. Path is **relative to the Twin root**. `None`
    /// means "no starting scene declared" (the Twin opens like a plain
    /// folder: files indexed, nothing auto-loaded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_scene: Option<String>,

    /// Which of this Twin's `.usda` files are **loadable scenes** — the ones a
    /// Scenarios menu offers, as opposed to the vessels, structures, looks and
    /// library layers that exist to be *referenced* by them.
    ///
    /// Glob patterns relative to the Twin root; `*` matches within a path
    /// segment, `**` across segments.
    ///
    /// **Why the Twin answers this.** The question used to be answered by a
    /// hardcoded `rel.starts_with("scenes/")` in the sandbox's menu — the engine
    /// library's own folder layout, applied to every project. A Twin that keeps
    /// its scenes anywhere else (this one's `sim/scenes/`) had *none* of them
    /// listed: you could have a Twin's scene on screen and not find it in the
    /// list of scenes you could load. Where a project keeps its scenes is the
    /// project's business, so the project states it.
    ///
    /// `None` falls back to the conventional layouts (`scenes/**`,
    /// `sim/scenes/**`) so existing Twins keep working undeclared — but a Twin
    /// that says so is the one that cannot be surprised by a reorganisation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scenes: Option<Vec<String>>,
}

/// The scene globs assumed for a Twin that declares none: the two layouts in
/// use across this workspace's twins. Kept as a fallback, not a rule — see
/// [`UsdManifest::scenes`].
pub const DEFAULT_SCENE_GLOBS: &[&str] = &["scenes/**", "sim/scenes/**"];

/// Match `path` (a `/`-separated Twin-relative path) against one glob, where
/// `*` matches within a segment and `**` matches across segments.
///
/// Deliberately tiny and dependency-free: this matches asset paths in a
/// manifest, not a filesystem — no character classes, no brace expansion, no
/// `.` special-casing.
pub fn glob_matches(glob: &str, path: &str) -> bool {
    fn seg_match(pat: &[&str], seg: &[&str]) -> bool {
        match pat.split_first() {
            None => seg.is_empty(),
            Some((&"**", rest)) => {
                // `**` is the tail-anything case: `scenes/**` matches everything
                // beneath `scenes/`, which is what an author means by it.
                if rest.is_empty() {
                    return true;
                }
                (0..=seg.len()).any(|i| seg_match(rest, &seg[i..]))
            }
            Some((p, rest)) => match seg.split_first() {
                Some((s, srest)) if star_match(p, s) => seg_match(rest, srest),
                _ => false,
            },
        }
    }
    /// `*` within one segment.
    fn star_match(pat: &str, s: &str) -> bool {
        match pat.split_once('*') {
            None => pat == s,
            Some((head, tail)) => {
                let Some(s) = s.strip_prefix(head) else {
                    return false;
                };
                (0..=s.len()).any(|k| star_match(tail, &s[k..]))
            }
        }
    }
    seg_match(
        &glob.split('/').collect::<Vec<_>>(),
        &path.split('/').collect::<Vec<_>>(),
    )
}

impl TwinManifest {
    /// Create a minimal manifest with a freshly-minted [`uuid`](Self::uuid)
    /// and the current schema `version`. Caller fills in `usd`
    /// / `description` / `default_perspective` as needed.
    ///
    /// Prefer this over a struct literal so the uuid invariant (present on
    /// newly-authored Twins) is upheld by construction.
    pub fn new(name: impl Into<String>) -> Self {
        TwinManifest {
            name: name.into(),
            description: None,
            version: "0.1.0".into(),
            uuid: Some(Uuid::new_v4()),
            default_perspective: None,
            dependencies: Vec::new(),
            usd: None,
            sysml: None,
            verification: None,
            components: Vec::new(),
            modelica: None,
            journal: None,
            native_plugins: Vec::new(),
            settings: BTreeMap::new(),
            requires: BTreeMap::new(),
            network: None,
            documents: BTreeMap::new(),
        }
    }

    /// Read a generic project-owned setting by key.
    pub fn setting(&self, key: &str) -> Option<&TwinSettingValue> {
        self.settings.get(key)
    }

    /// Set a generic project-owned setting. Returns whether the persisted
    /// value changed. Invalid keys and non-finite numbers fail at this owner.
    pub fn set_setting(
        &mut self,
        key: impl Into<String>,
        value: TwinSettingValue,
    ) -> Result<bool, String> {
        let key = key.into();
        validate_setting_key(&key)?;
        if let TwinSettingValue::Number(number) = &value {
            if !number.is_finite() {
                return Err(format!("setting `{key}` must be finite"));
            }
        }
        let changed = self.settings.get(&key) != Some(&value);
        self.settings.insert(key, value);
        Ok(changed)
    }

    /// Validate a generic setting key without modifying the manifest.
    pub fn validate_setting_key(key: &str) -> Result<(), String> {
        validate_setting_key(key)
    }

    /// Return this manifest's stable id, minting one in place if absent.
    ///
    /// Used by [`Twin::promote_to_twin`](crate::Twin::promote_to_twin) so a
    /// folder promoted to a Twin persists a uuid on first save. Idempotent:
    /// a second call returns the already-minted id.
    pub fn ensure_uuid(&mut self) -> Uuid {
        *self.uuid.get_or_insert_with(Uuid::new_v4)
    }

    /// Give the manifest file at `path` a UUID and return it. A file that has
    /// one is left alone. The UUID becomes the file's first entry; every other
    /// line, including comments, stays as it is.
    pub fn add_uuid_to_file(path: &Path) -> Result<Uuid, TwinError> {
        let io = |error| TwinError::Io {
            path: path.to_path_buf(),
            source: storage_io(error),
        };
        let handle = StorageHandle::File(path.to_path_buf());
        let bytes = FileStorage::new().read_sync(&handle).map_err(io)?;
        let text = String::from_utf8(bytes).map_err(|error| TwinError::Io {
            path: path.to_path_buf(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, error),
        })?;
        if let Some(uuid) = toml::from_str::<TwinManifest>(&text)?.uuid {
            return Ok(uuid);
        }
        let uuid = Uuid::new_v4();
        let first_entry: usize = text
            .split_inclusive('\n')
            .take_while(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
            .map(str::len)
            .sum();
        let (head, entries) = text.split_at(first_entry);
        let text = format!("{head}uuid = \"{uuid}\"\n{entries}");
        toml::from_str::<TwinManifest>(&text)?;
        FileStorage::new()
            .write_sync(&handle, text.as_bytes())
            .map_err(io)?;
        Ok(uuid)
    }

    /// Parse the text of a `twin.toml`.
    pub fn parse(text: &str) -> Result<Self, TwinError> {
        Ok(toml::from_str(text)?)
    }

    /// Read and parse `twin.toml` from disk.
    pub fn read(path: &Path) -> Result<Self, TwinError> {
        Self::read_with_diagnostics(path).map(|(manifest, _)| manifest)
    }

    /// Read and parse `twin.toml`, returning paths of fields this version does
    /// not understand. Unknown values are ignored and are not retained when
    /// the manifest is saved.
    pub fn read_with_diagnostics(path: &Path) -> Result<(Self, Vec<String>), TwinError> {
        let handle = StorageHandle::File(path.to_path_buf());
        let bytes = FileStorage::new()
            .read_sync(&handle)
            .map_err(|e| TwinError::Io {
                path: path.to_path_buf(),
                source: storage_io(e),
            })?;
        let text = String::from_utf8(bytes).map_err(|e| TwinError::Io {
            path: path.to_path_buf(),
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, e),
        })?;
        let deserializer = toml::de::Deserializer::parse(&text)?;
        let mut unknown_fields = BTreeSet::new();
        let manifest = serde_ignored::deserialize(deserializer, |field| {
            unknown_fields.insert(unknown_field_path(&field));
        })?;
        Ok((manifest, unknown_fields.into_iter().collect()))
    }

    /// Serialize and write this manifest to disk. Overwrites if present.
    pub fn write(&self, path: &Path) -> Result<(), TwinError> {
        let text = toml::to_string_pretty(self)?;
        let handle = StorageHandle::File(path.to_path_buf());
        FileStorage::new()
            .write_sync(&handle, text.as_bytes())
            .map_err(|e| TwinError::Io {
                path: path.to_path_buf(),
                source: storage_io(e),
            })
    }
}

/// The `[verification]` section of `twin.toml`.
///
/// A Twin may expose several verification cases over different scenes.  The
/// list is intentionally small and explicit so a missing or duplicate mapping
/// cannot silently select a different test.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct VerificationManifest {
    /// Qualified SysML verification name to scene/backend mappings.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cases: Vec<VerificationCase>,
}

/// One Twin-owned binding for a SysML verification case.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerificationCase {
    /// Qualified SysML verification-case name.
    pub name: String,
    /// Twin-relative USD scene used for the run.
    pub scene: PathBuf,
    /// Twin-relative Rhai observer attached to the scene.
    pub script: PathBuf,
    /// Optional verdict channel expected from the observer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict_channel: Option<String>,
}

/// One component-owned requirement and verification binding.
///
/// This is deliberately domain-neutral: a component may be a vehicle bus,
/// wheel station, sensor, ramp, or any other authored assembly.  Geometry and
/// thresholds remain in the component's SysML source; the manifest only
/// declares ownership and points to the qualified verification case.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ComponentManifest {
    /// Stable Twin-local component identifier.
    pub name: String,
    /// Twin-relative `.sysml` or `.kerml` requirement source owned by this component.
    pub requirements: PathBuf,
    /// Exact qualified SysML verification case implemented by the component's Rhai observer.
    pub verification: String,
    /// Optional composed USD prim path for the component's review/fixture root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usd_path: Option<String>,
}

/// The `[sysml]` section of `twin.toml`.
///
/// SysML documents remain ordinary Twin files. This section only records an
/// optional entry point and additional roots for source-set discovery; it does
/// not duplicate source text or semantic model state.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SysmlManifest {
    /// Twin-relative entry-point `.sysml` or `.kerml` source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<PathBuf>,

    /// Twin-relative directories containing SysML/KerML sources.
    #[serde(default = "default_sysml_paths")]
    pub paths: Vec<PathBuf>,
}

impl Default for SysmlManifest {
    fn default() -> Self {
        Self {
            root: None,
            paths: default_sysml_paths(),
        }
    }
}

fn default_sysml_paths() -> Vec<PathBuf> {
    vec![PathBuf::from(".")]
}

fn validate_setting_key(key: &str) -> Result<(), String> {
    if key.is_empty() || key.len() > 128 {
        return Err("setting key must be 1..=128 bytes".to_string());
    }
    if key.split('.').any(|segment| {
        segment.is_empty()
            || segment
                .bytes()
                .any(|byte| !(byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'))
    }) {
        return Err(format!(
            "setting key `{key}` must contain non-empty dot-separated ASCII name segments"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_minimal() {
        let manifest = TwinManifest {
            name: "demo".into(),
            description: None,
            version: "0.1.0".into(),
            uuid: None,
            default_perspective: None,
            dependencies: vec![],
            usd: None,
            sysml: None,
            verification: None,
            components: Vec::new(),
            modelica: None,
            journal: None,
            native_plugins: Vec::new(),
            settings: BTreeMap::new(),
            requires: BTreeMap::new(),
            network: None,
            documents: BTreeMap::new(),
        };
        let text = toml::to_string_pretty(&manifest).unwrap();
        let parsed: TwinManifest = toml::from_str(&text).unwrap();
        assert_eq!(parsed, manifest);
    }

    #[test]
    fn round_trip_full() {
        let manifest = TwinManifest {
            name: "lunar_base".into(),
            description: Some("a research outpost".into()),
            version: "0.1.0".into(),
            uuid: Some(Uuid::parse_str("550e8400-e29b-41d4-a716-446655440000").unwrap()),
            default_perspective: Some("simulate".into()),
            dependencies: vec![],
            usd: Some(UsdManifest {
                default_scene: Some("main_scene.usda".into()),
                scenes: Some(vec!["scenes/**".into()]),
            }),
            sysml: Some(SysmlManifest {
                root: Some("requirements/model.sysml".into()),
                paths: vec!["requirements".into()],
            }),
            verification: Some(VerificationManifest {
                cases: vec![VerificationCase {
                    name: "Example::VerifyExample".into(),
                    scene: "tests/example.usda".into(),
                    script: "scenarios/tests/example.rhai".into(),
                    verdict_channel: Some("EXAMPLE".into()),
                }],
            }),
            components: vec![ComponentManifest {
                name: "lander".into(),
                requirements: "requirements/model.sysml".into(),
                verification: "Example::VerifyExample".into(),
                usd_path: Some("/World/Lander".into()),
            }],
            modelica: Some(ModelicaManifest {
                paths: vec![".".into()],
                externals: vec![ModelicaExternal {
                    name: "source library".into(),
                    path: "@bundled:source-bundle".into(),
                }],
            }),
            journal: Some(JournalManifest { persist: true }),
            native_plugins: Vec::new(),
            settings: BTreeMap::from([
                ("ui.camera_status".into(), TwinSettingValue::Bool(true)),
                ("simulation.rate".into(), TwinSettingValue::Number(2.5)),
                ("mission.name".into(), TwinSettingValue::Text("demo".into())),
            ]),
            requires: BTreeMap::from([("engine".into(), "0.6.0".into())]),
            network: Some(NetworkManifest {
                fetch_hosts: vec!["api.open-meteo.com".into()],
                page_hosts: vec!["www.openstreetmap.org".into()],
            }),
            documents: BTreeMap::new(),
        };
        let text = toml::to_string_pretty(&manifest).unwrap();
        let parsed: TwinManifest = toml::from_str(&text).unwrap();
        assert_eq!(parsed, manifest);
    }

    #[test]
    fn disk_round_trip_via_storage() {
        // Exercises the `lunco-storage`-backed read/write path end-to-end.
        let manifest = TwinManifest {
            name: "disk_demo".into(),
            description: Some("written via FileStorage".into()),
            version: "0.1.0".into(),
            uuid: None,
            default_perspective: None,
            dependencies: vec![],
            usd: None,
            sysml: None,
            verification: None,
            components: Vec::new(),
            modelica: None,
            journal: None,
            native_plugins: Vec::new(),
            settings: BTreeMap::new(),
            requires: BTreeMap::new(),
            network: None,
            documents: BTreeMap::new(),
        };
        let temp = tempfile::tempdir().expect("temporary manifest directory");
        let path = temp.path().join("twin.toml");
        manifest.write(&path).expect("write via storage");
        let read_back = TwinManifest::read(&path).expect("read via storage");
        assert_eq!(read_back, manifest);
    }

    #[test]
    fn unknown_manifest_fields_are_reported_while_known_fields_load() {
        let text = r#"
name = "x"
version = "0.1.0"

[downloads]
suppress_missing_prompt = true

[usd]
default_scene = "main.usda"
future_option = true
"#;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("twin.toml");
        lunco_storage::write_file_sync(&path, text.as_bytes()).unwrap();

        let (manifest, unknown_fields) = TwinManifest::read_with_diagnostics(&path).unwrap();

        assert_eq!(manifest.name, "x");
        assert_eq!(
            manifest
                .usd
                .as_ref()
                .and_then(|usd| usd.default_scene.as_deref()),
            Some("main.usda")
        );
        assert_eq!(
            unknown_fields,
            vec!["downloads".to_string(), "usd.future_option".to_string()]
        );

        let invalid_path = temp.path().join("invalid.toml");
        lunco_storage::write_file_sync(&invalid_path, b"name = [not valid toml").unwrap();
        assert!(TwinManifest::read_with_diagnostics(&invalid_path).is_err());
    }

    #[test]
    fn omitted_optionals_round_trip_cleanly() {
        let text = r#"
name = "x"
version = "0.1.0"
"#;
        let parsed: TwinManifest = toml::from_str(text).unwrap();
        assert_eq!(parsed.description, None);
        assert_eq!(parsed.default_perspective, None);
        assert!(parsed.dependencies.is_empty());
        assert_eq!(parsed.usd, None);
        assert_eq!(parsed.modelica, None);
        assert_eq!(parsed.uuid, None);
        assert!(parsed.settings.is_empty());

        // Re-serializing should not add the optional keys with null/empty values.
        let out = toml::to_string_pretty(&parsed).unwrap();
        assert!(!out.contains("description"));
        assert!(!out.contains("default_perspective"));
        assert!(!out.contains("dependencies"));
        assert!(!out.contains("usd"));
        assert!(!out.contains("uuid"));
        assert!(!out.contains("settings"));
    }

    #[test]
    fn generic_settings_validate_and_update_without_schema_fields() {
        let mut manifest = TwinManifest::new("x");
        assert_eq!(manifest.setting("ui.camera_status"), None);
        assert!(
            manifest
                .set_setting("ui.camera_status", TwinSettingValue::Bool(true))
                .unwrap()
        );
        assert!(
            !manifest
                .set_setting("ui.camera_status", TwinSettingValue::Bool(true))
                .unwrap()
        );
        assert_eq!(
            manifest.setting("ui.camera_status"),
            Some(&TwinSettingValue::Bool(true))
        );
        assert!(
            manifest
                .set_setting("ui.bad key", TwinSettingValue::Bool(true))
                .is_err()
        );
        assert!(
            manifest
                .set_setting("ui.bad", TwinSettingValue::Number(f64::NAN))
                .is_err()
        );
    }

    #[test]
    fn usd_default_scene_parses() {
        let text = r#"
name = "rig"
version = "0.1.0"

[usd]
default_scene = "scenes/main.usda"
"#;
        let parsed: TwinManifest = toml::from_str(text).unwrap();
        assert_eq!(
            parsed.usd.unwrap().default_scene.as_deref(),
            Some("scenes/main.usda")
        );
    }

    #[test]
    fn modelica_package_paths_and_externals_parse() {
        let text = r#"
name = "package-twin"
version = "0.1.0"

[modelica]
paths = [".", "models"]
externals = [{ name = "Shared", path = "../shared-models" }]
"#;
        let parsed: TwinManifest = toml::from_str(text).unwrap();
        let modelica = parsed.modelica.expect("Modelica section");
        assert_eq!(
            modelica.paths,
            vec![PathBuf::from("."), PathBuf::from("models")]
        );
        assert_eq!(
            modelica.externals,
            vec![ModelicaExternal {
                name: "Shared".into(),
                path: "../shared-models".into(),
            }]
        );
    }

    #[test]
    fn modelica_section_defaults_to_the_twin_root() {
        let text = "name = \"package-twin\"\nversion = \"0.1.0\"\n\n[modelica]\n";
        let parsed: TwinManifest = toml::from_str(text).unwrap();
        assert_eq!(parsed.modelica.unwrap().paths, vec![PathBuf::from(".")]);
    }

    #[test]
    fn native_plugin_paths_are_twin_relative_and_enabled_by_default() {
        let text = r#"
name = "plugin-twin"
version = "0.1.0"

[[native_plugins]]
id = "chrono-terrain"
path = "plugins/libchrono_terrain.so"
"#;
        let parsed: TwinManifest = toml::from_str(text).unwrap();
        let plugin = &parsed.native_plugins[0];
        assert!(plugin.enabled);
        assert_eq!(
            plugin.resolve(Path::new("/twins/demo")).unwrap(),
            PathBuf::from("/twins/demo/plugins/libchrono_terrain.so")
        );
        for path in [
            "",
            "../escape.so",
            r"plugins\..\escape.dll",
            "/plugins/escape.so",
            r"\plugins\escape.dll",
            r"C:escape.dll",
            r"C:\plugins\escape.dll",
            r"\\server\share\escape.dll",
            r"\\?\C:\plugins\escape.dll",
            "plugins/provider.dll:stream",
        ] {
            assert!(
                NativePluginManifest {
                    id: "chrono-terrain".into(),
                    path: PathBuf::from(path),
                    enabled: true,
                }
                .resolve(Path::new("/twins/demo"))
                .is_err(),
                "{path:?} must not escape the Twin"
            );
        }
        assert_eq!(
            NativePluginManifest {
                id: "chrono-terrain".into(),
                path: PathBuf::from(r"plugins\провајдер with spaces.dll"),
                enabled: true,
            }
            .resolve(Path::new("/twins/demo"))
            .unwrap(),
            PathBuf::from("/twins/demo/plugins/провајдер with spaces.dll")
        );
    }

    #[test]
    fn uuid_round_trips_when_present() {
        let id = Uuid::new_v4();
        let text = format!(
            r#"
name = "tracked"
version = "0.1.0"
uuid = "{id}"
"#
        );
        let parsed: TwinManifest = toml::from_str(&text).unwrap();
        assert_eq!(parsed.uuid, Some(id));
        // Re-serialize keeps the key (it's `Some`).
        let out = toml::to_string_pretty(&parsed).unwrap();
        assert!(out.contains("uuid"));
    }

    #[test]
    fn network_hosts_are_bare_host_names() {
        for host in ["api.open-meteo.com", "localhost", "a-1.example"] {
            assert!(NetworkManifest::is_host_name(host), "{host}");
        }
        for host in [
            "",
            "https://api.open-meteo.com",
            "api.open-meteo.com/v1",
            "api.open-meteo.com:443",
            "user@example.com",
            "Example.com",
            "-a.example",
            "a..example",
            "*.example.com",
        ] {
            assert!(!NetworkManifest::is_host_name(host), "{host}");
        }
    }

    #[test]
    fn new_mints_uuid_and_current_schema_version() {
        let m = TwinManifest::new("fresh");
        assert_eq!(m.name, "fresh");
        assert_eq!(m.version, "0.1.0");
        assert!(m.uuid.is_some(), "new() must mint a uuid");
        // Two calls mint distinct ids.
        assert_ne!(TwinManifest::new("fresh").uuid, m.uuid);
    }

    #[test]
    fn a_uuid_is_added_to_the_file_without_touching_its_other_lines() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(crate::MANIFEST_FILENAME);
        let text = "# My rover\n\nname = \"x\" # keep\nversion = \"0.1.0\"\nlater = 1\n\n[usd]\ndefault_scene = \"a.usda\"\n";
        lunco_storage::write_file_sync(&path, text.as_bytes()).unwrap();
        let read = || {
            String::from_utf8(
                FileStorage::new()
                    .read_sync(&StorageHandle::File(path.clone()))
                    .unwrap(),
            )
            .unwrap()
        };

        let uuid = TwinManifest::add_uuid_to_file(&path).unwrap();
        let added = read();
        assert_eq!(TwinManifest::read(&path).unwrap().uuid, Some(uuid));
        assert_eq!(added.replace(&format!("uuid = \"{uuid}\"\n"), ""), text);

        assert_eq!(TwinManifest::add_uuid_to_file(&path).unwrap(), uuid);
        assert_eq!(read(), added);
    }

    #[test]
    fn ensure_uuid_is_idempotent() {
        let mut m = TwinManifest::new("x");
        let first = m.ensure_uuid();
        let second = m.ensure_uuid();
        assert_eq!(first, second, "ensure_uuid must not re-mint");
        // A manifest with no uuid gets one minted on first ensure.
        let mut bare = TwinManifest {
            name: "bare".into(),
            description: None,
            version: "0.1.0".into(),
            uuid: None,
            default_perspective: None,
            dependencies: vec![],
            usd: None,
            sysml: None,
            verification: None,
            components: Vec::new(),
            modelica: None,
            journal: None,
            native_plugins: Vec::new(),
            settings: BTreeMap::new(),
            requires: BTreeMap::new(),
            network: None,
            documents: BTreeMap::new(),
        };
        let minted = bare.ensure_uuid();
        assert!(bare.uuid == Some(minted));
    }

    #[test]
    fn scene_globs_match_both_conventional_layouts() {
        // The engine library's layout and this workspace's twins' layout.
        assert!(glob_matches("scenes/**", "scenes/tests/comms_demo.usda"));
        assert!(glob_matches("sim/scenes/**", "sim/scenes/traverse.usda"));
        // …and nothing else in the twin: a rover is referenced BY a scene, not
        // offered as one. This is the whole point of asking the twin.
        assert!(!glob_matches("sim/scenes/**", "sim/rovers/awful.usda"));
        assert!(!glob_matches("scenes/**", "vessels/rovers/skid_rover.usda"));
    }

    #[test]
    fn glob_star_stays_inside_one_segment() {
        assert!(glob_matches(
            "sim/scenes/*.usda",
            "sim/scenes/traverse.usda"
        ));
        // `*` must not eat the separator, or "scenes/*.usda" would claim every
        // nested file and the pattern would say less than the author meant.
        assert!(!glob_matches(
            "sim/scenes/*.usda",
            "sim/scenes/old/traverse.usda"
        ));
        assert!(glob_matches(
            "sim/scenes/**",
            "sim/scenes/old/traverse.usda"
        ));
        // Prefix/suffix around the star.
        assert!(glob_matches(
            "sim/scenes/traverse*.usda",
            "sim/scenes/traverse_apollo15.usda"
        ));
        assert!(!glob_matches(
            "sim/scenes/traverse*.usda",
            "sim/scenes/other.usda"
        ));
    }

    #[test]
    fn declared_scenes_round_trip_through_toml() {
        let text = "name = \"t\"\nversion = \"0.1.0\"\n\n[usd]\ndefault_scene = \"sim/scenes/traverse.usda\"\nscenes = [\"sim/scenes/*.usda\"]\n";
        let parsed: TwinManifest = toml::from_str(text).unwrap();
        let usd = parsed.usd.expect("[usd] section");
        assert_eq!(
            usd.scenes.as_deref(),
            Some(&["sim/scenes/*.usda".to_string()][..])
        );
    }

    #[test]
    fn a_twin_that_declares_nothing_still_finds_its_scenes() {
        // Undeclared is the existing state of every twin on disk; the fallback
        // is what keeps them working until they say so themselves.
        assert!(
            DEFAULT_SCENE_GLOBS
                .iter()
                .any(|g| glob_matches(g, "sim/scenes/traverse.usda"))
        );
        assert!(
            DEFAULT_SCENE_GLOBS
                .iter()
                .any(|g| glob_matches(g, "scenes/tests/link.usda"))
        );
        assert!(
            !DEFAULT_SCENE_GLOBS
                .iter()
                .any(|g| glob_matches(g, "models/rover.usda"))
        );
    }
}
