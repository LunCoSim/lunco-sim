//! Ordered, manifest-owned processing recipes and their portable artifact receipts.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{AssetEntry, ProcessConfig};

/// A recipe publishes one directory; individual steps own only scratch outputs.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineConfig {
    /// Additional raw downloads, keyed by the names used by steps.
    #[serde(default)]
    pub sources: BTreeMap<String, AssetEntry>,
    /// Authored code assets, relative to the owning Twin/engine root.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    /// Optional pure Rhai plan customization; uses the common hook interpreter.
    pub planner: Option<PipelineCallable>,
    /// Steps execute in declaration order, reading only earlier results or inputs. Empty when
    /// the recipe only publishes downloaded files in one directory.
    pub steps: Vec<PipelineStep>,
    /// The exact files that constitute the delivered product.
    pub artifacts: Vec<PipelineArtifact>,
}

/// A callable code asset in `files`, with an explicit function name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineCallable {
    /// Declared file name, whose bytes participate in the bake identity.
    pub source: String,
    /// Function to call with immutable recipe facts.
    pub entry: String,
}

/// One operation. Scalar fields not listed here override inherited process settings.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PipelineStep {
    /// Unique stable step name.
    pub id: String,
    /// `source`, a named raw/code input, or an earlier step id.
    pub input: String,
    /// Registered native operation or `external`.
    pub kind: String,
    /// Portable scratch-relative output filename or directory.
    pub output: String,
    /// Operation settings overriding the recipe's common process settings.
    #[serde(flatten)]
    pub parameters: BTreeMap<String, toml::Value>,
}

/// A validated file copied from a step output, or from a download, into the published directory.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineArtifact {
    /// Producing step id, `source`, or a named raw input that is published as it is.
    pub from: String,
    /// Optional file inside a directory-valued step output.
    pub source: Option<String>,
    /// Consumer-facing path relative to the final recipe directory.
    pub path: String,
    /// `dem`, `image`, or `file`.
    pub kind: String,
    /// Required image dimensions, when declared.
    pub dimensions: Option<[u32; 2]>,
}

/// Integrity record for one published file.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ArtifactDigest {
    /// Consumer-facing relative file path.
    pub path: String,
    /// SHA-256 of the published bytes.
    pub sha256: String,
}

/// Portable receipt shipped with an artifact bundle.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PipelineReceipt {
    /// Effective recipe and admitted input identity.
    pub key: String,
    /// Hash of the authored recipe, independent of machine-specific paths.
    pub declaration: String,
    /// Hashes of every admitted input and code asset.
    pub inputs: BTreeMap<String, String>,
    /// Resolved operation settings after inherited defaults and customization.
    pub steps: Vec<ExecutedStep>,
    /// Complete output integrity inventory.
    pub artifacts: Vec<ArtifactDigest>,
}

/// An executed step's portable recipe provenance.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ExecutedStep {
    /// Stable step identity.
    pub id: String,
    /// Input identity inside this recipe.
    pub input: String,
    /// Full native configuration that was actually executed.
    pub config: ProcessConfig,
}

/// Step kind that fills one prepared height map from others.
pub const DEM_MERGE: &str = "dem_merge";

/// The receipt is owned by the same transaction as its artifact files.
pub const RECEIPT: &str = ".pipeline.toml";

fn invalid(detail: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, detail.into())
}

fn name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

fn relative(value: &str) -> bool {
    lunco_assets_path::is_portable_relative_path(value)
        && !value
            .split('/')
            .any(|part| matches!(part, RECEIPT | ".bakekey" | ".work" | ".logs"))
}

fn code_name(value: &str) -> bool {
    value.split("::").all(name)
}

impl PipelineStep {
    /// Results this step reads besides `input`: a [`DEM_MERGE`] step's
    /// `fill_from`, best first.
    pub fn fill_from(&self) -> std::io::Result<Vec<&str>> {
        let Some(value) = self.parameters.get("fill_from") else {
            return Ok(Vec::new());
        };
        value
            .as_array()
            .and_then(|ids| ids.iter().map(toml::Value::as_str).collect())
            .ok_or_else(|| {
                invalid(format!(
                    "step '{}': fill_from must be a list of step ids",
                    self.id
                ))
            })
    }
}

impl PipelineConfig {
    /// Validate topology and ownership before downloading or running any code.
    pub fn validate(&self) -> std::io::Result<()> {
        if self.artifacts.is_empty() {
            return Err(invalid("pipeline requires declared artifacts"));
        }
        let mut available = BTreeSet::from(["source".to_owned()]);
        let mut destinations = BTreeSet::new();
        for (id, source) in &self.sources {
            if !name(id) || !available.insert(id.clone()) || source.process.is_some() {
                return Err(invalid(format!(
                    "invalid or duplicate raw pipeline input '{id}'"
                )));
            }
            if let Some(dest) = &source.dest {
                if !relative(dest) || !destinations.insert(dest.clone()) {
                    return Err(invalid(format!(
                        "invalid or duplicate pipeline source destination '{dest}'"
                    )));
                }
            }
        }
        // An artifact may be a downloaded file as it is, but not a code input.
        let inputs = available.clone();
        for (id, path) in &self.files {
            let valid_path = lunco_assets_core::parse_lunco_uri(path)
                .map(relative)
                .unwrap_or_else(|| relative(path));
            if !code_name(id) || !available.insert(id.clone()) || !valid_path {
                return Err(invalid(format!("invalid pipeline code input '{id}'")));
            }
        }
        if let Some(planner) = &self.planner {
            if !self.files.contains_key(&planner.source) || !name(&planner.entry) {
                return Err(invalid(
                    "pipeline planner requires a declared code input and entry",
                ));
            }
        }
        let mut steps = BTreeSet::new();
        let mut outputs: Vec<PathBuf> = Vec::new();
        for step in &self.steps {
            if !name(&step.id)
                || !available.contains(&step.input)
                || !available.insert(step.id.clone())
                || !relative(&step.output)
                || step.kind == "pipeline"
                || step.parameters.contains_key("pipeline")
                || step.parameters.contains_key("output_root")
                || step.output == "inputs"
                || step.output.starts_with("inputs/")
            {
                return Err(invalid(format!(
                    "invalid pipeline step '{}' (input must precede its consumer)",
                    step.id
                )));
            }
            let fill_from = step.fill_from()?;
            if (step.kind == DEM_MERGE) == fill_from.is_empty()
                || fill_from.iter().any(|id| !steps.contains(*id))
            {
                return Err(invalid(format!(
                    "step '{}': a dem_merge step, and no other, names earlier steps in fill_from",
                    step.id
                )));
            }
            let output = PathBuf::from(&step.output);
            if outputs
                .iter()
                .any(|other| output.starts_with(other) || other.starts_with(&output))
            {
                return Err(invalid(format!(
                    "pipeline scratch output '{}' overlaps another step",
                    step.output
                )));
            }
            outputs.push(output);
            steps.insert(step.id.clone());
        }
        let mut artifacts: Vec<PathBuf> = Vec::new();
        for artifact in &self.artifacts {
            let path = PathBuf::from(&artifact.path);
            if !(steps.contains(&artifact.from) || inputs.contains(&artifact.from))
                || !relative(&artifact.path)
                || artifact
                    .source
                    .as_deref()
                    .is_some_and(|source| !relative(source))
                || !matches!(
                    artifact.kind.as_str(),
                    "dem" | "image" | "timeseries" | "file"
                )
                || artifact.dimensions.is_some_and(|[w, h]| w == 0 || h == 0)
                || artifacts
                    .iter()
                    .any(|other| path.starts_with(other) || other.starts_with(&path))
            {
                return Err(invalid(format!(
                    "invalid or overlapping pipeline artifact '{}'",
                    artifact.path
                )));
            }
            artifacts.push(path);
        }
        Ok(())
    }

    /// Decode an explicitly lowered operation. Parameter inheritance and order
    /// are chosen by the application policy before this contract is admitted.
    pub fn operation_config(&self, step: &PipelineStep) -> std::io::Result<ProcessConfig> {
        let mut table = toml::Table::from_iter(step.parameters.clone());
        table.insert("kind".into(), step.kind.clone().into());
        table.insert("output".into(), step.output.clone().into());
        table.insert("output_root".into(), "cache".into());
        table
            .try_into()
            .map_err(|e| invalid(format!("step '{}': {e}", step.id)))
    }
}

/// Hash bytes without exposing machine-local source paths in artifact identity.
pub fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The authored declaration identity, including the processor version.
pub fn declaration_key(config: &ProcessConfig) -> std::io::Result<String> {
    let mut bytes = toml::to_string(config)
        .map_err(|e| invalid(e.to_string()))?
        .into_bytes();
    bytes.extend(crate::PROCESS_PIPELINE_VERSION.to_le_bytes());
    Ok(digest(&bytes))
}

/// Whether an artifact recorded with this declaration was prepared the way
/// `config` asks for now.
pub(crate) fn declaration_matches(config: &ProcessConfig, recorded: &str) -> bool {
    declaration_key(config).is_ok_and(|key| key == recorded)
}

/// A setting that an artifact was prepared with and its manifest now declares
/// differently. A side without a value does not have the setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingChange {
    /// The step and the name of the setting, such as `crop.window_m`.
    pub setting: String,
    /// The recorded value.
    pub prepared: Option<String>,
    /// The value the manifest declares.
    pub declared: Option<String>,
}

impl std::fmt::Display for SettingChange {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let value = |value: &Option<String>| value.clone().unwrap_or_else(|| "not set".to_owned());
        write!(
            formatter,
            "{} was {}, now {}",
            self.setting,
            value(&self.prepared),
            value(&self.declared)
        )
    }
}

/// The settings of a prepared bundle that differ from the manifest, or `None`
/// when it has no receipt or was prepared from this declaration. The list is
/// empty when the receipt does not tell what changed: a planner chose the
/// settings, or another version of the processor prepared the bundle.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn changed_settings(
    output: &Path,
    config: &ProcessConfig,
) -> Option<Vec<SettingChange>> {
    let recipe = config.pipeline.as_ref()?;
    let receipt = read_receipt(output)?;
    if declaration_matches(config, &receipt.declaration) {
        return None;
    }
    if recipe.planner.is_some() {
        return Some(Vec::new());
    }
    let settings = |input: &str, config: &ProcessConfig| {
        let mut settings: BTreeMap<String, String> = toml::Table::try_from(config)
            .unwrap_or_default()
            .into_iter()
            .map(|(name, value)| (name, value.to_string()))
            .collect();
        settings.insert("input".to_owned(), input.to_owned());
        settings
    };
    let mut prepared = BTreeMap::new();
    for step in &receipt.steps {
        for (name, value) in settings(&step.input, &step.config) {
            prepared.insert(format!("{}.{name}", step.id), value);
        }
    }
    let mut declared = BTreeMap::new();
    for step in &recipe.steps {
        for (name, value) in settings(&step.input, &recipe.operation_config(step).ok()?) {
            declared.insert(format!("{}.{name}", step.id), value);
        }
    }
    let names: BTreeSet<String> = prepared.keys().chain(declared.keys()).cloned().collect();
    Some(
        names
            .into_iter()
            .map(|setting| SettingChange {
                prepared: prepared.get(&setting).cloned(),
                declared: declared.get(&setting).cloned(),
                setting,
            })
            .filter(|change| change.prepared != change.declared)
            .collect(),
    )
}

/// Resolve declared inputs through the shared asset owner on the processing worker.
#[cfg(not(target_arch = "wasm32"))]
pub fn input_paths(
    config: &PipelineConfig,
    source: &Path,
    owner: Option<&Path>,
) -> std::io::Result<BTreeMap<String, PathBuf>> {
    config.validate()?;
    let mut paths = BTreeMap::from([("source".to_owned(), source.to_path_buf())]);
    let local_cache_root = owner
        .map(lunco_assets_core::twin_cache_dir)
        .unwrap_or_else(lunco_assets_core::cache_dir);
    for (id, input) in &config.sources {
        let path = crate::source_cache_path(input, &local_cache_root)?;
        if !path.is_file() {
            return Err(invalid(format!(
                "pipeline input '{id}' must be an individual file; declare its data files explicitly"
            )));
        }
        paths.insert(id.clone(), path);
    }
    paths.extend(code_input_paths(config, owner)?);
    Ok(paths)
}

#[cfg(not(target_arch = "wasm32"))]
fn code_input_paths(
    config: &PipelineConfig,
    owner: Option<&Path>,
) -> std::io::Result<BTreeMap<String, PathBuf>> {
    let mut paths = BTreeMap::new();
    if config.files.is_empty() {
        return Ok(paths);
    }
    let code_root = owner
        .map(Path::to_path_buf)
        .map(Ok)
        .unwrap_or_else(lunco_assets_core::assets_dir_abs)?;
    let roots = if owner.is_some() {
        vec![code_root.clone()]
    } else {
        lunco_assets_core::engine_asset_read_roots(&code_root)
    };
    if !config.files.is_empty() {
        for (id, relative) in &config.files {
            let engine_relative = lunco_assets_core::parse_lunco_uri(relative);
            let code_roots = match engine_relative {
                Some(_) => {
                    lunco_assets_core::engine_asset_read_roots(&lunco_assets_core::assets_dir_abs()?)
                }
                None => roots.clone(),
            };
            let code_relative = engine_relative.unwrap_or(relative);
            let path = lunco_assets_core::resolve_native_asset(
                &code_roots,
                Path::new(code_relative),
                Some(lunco_storage::StorageEntryKind::File),
            )?
            .ok_or_else(|| invalid(format!("pipeline code input '{relative}' is missing")))?
            .1;
            paths.insert(id.clone(), path);
        }
    }
    Ok(paths)
}

/// Read the authoritative prepared recipe receipt.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_receipt(output: &Path) -> Option<PipelineReceipt> {
    let receipt: PipelineReceipt =
        toml::from_str(&std::fs::read_to_string(output.join(RECEIPT)).ok()?).ok()?;
    (receipt.key.len() == 64 && receipt.key.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(receipt)
}

/// Verify prepared-only delivery using pinned identities for absent raw inputs,
/// actual hashes for unpinned sources, and current code-asset hashes.
#[cfg(not(target_arch = "wasm32"))]
pub fn prepared_inputs_match(output: &Path, entry: &AssetEntry, owner: Option<&Path>) -> bool {
    let Some(recipe) = entry.process.as_ref().and_then(|p| p.pipeline.as_ref()) else {
        return false;
    };
    let Some(receipt) = read_receipt(output) else {
        return false;
    };
    let local_cache_root = owner
        .map(lunco_assets_core::twin_cache_dir)
        .unwrap_or_else(lunco_assets_core::cache_dir);
    let mut expected = match code_input_paths(recipe, owner).and_then(|paths| input_digests(&paths))
    {
        Ok(expected) => expected,
        Err(_) => return false,
    };
    for (id, source) in std::iter::once(("source", entry))
        .chain(recipe.sources.iter().map(|(id, spec)| (id.as_str(), spec)))
    {
        let digest = match source.sha256.as_deref().filter(|hash| !hash.is_empty()) {
            Some(pinned) if source.extract.is_none() && source.version.is_none() => {
                pinned.to_ascii_lowercase()
            }
            _ => match crate::source_cache_path(source, &local_cache_root)
                .and_then(|path| crate::file_digest(&path))
            {
                Ok(digest) => digest,
                Err(_) => return false,
            },
        };
        expected.insert(id.to_owned(), digest);
    }
    receipt.inputs == expected
}

/// Hash all actual admitted source/code bytes. Reused by bakes and readiness scans.
#[cfg(not(target_arch = "wasm32"))]
pub fn input_digests(
    paths: &BTreeMap<String, PathBuf>,
) -> std::io::Result<BTreeMap<String, String>> {
    use sha2::{Digest, Sha256};
    paths
        .iter()
        .map(|(id, path)| {
            let mut hash = Sha256::new();
            crate::manifest::hash_file_into(path, &mut hash).map_err(|error| {
                std::io::Error::new(
                    error.kind(),
                    format!(
                        "Fingerprint pipeline input '{id}' at '{}': {error}",
                        path.display()
                    ),
                )
            })?;
            Ok((
                id.clone(),
                hash.finalize()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
            ))
        })
        .collect()
}

/// Check a portable bundle against its manifest and complete output inventory.
#[cfg(not(target_arch = "wasm32"))]
pub fn bundle_present(path: &Path, config: &ProcessConfig) -> bool {
    let Some(pipeline) = &config.pipeline else {
        return false;
    };
    if pipeline.validate().is_err() {
        return false;
    }
    let Some(receipt) = read_receipt(path) else {
        return false;
    };
    if !declaration_matches(config, &receipt.declaration)
        || receipt.artifacts.len() != pipeline.artifacts.len()
    {
        return false;
    }
    pipeline.artifacts.iter().all(|artifact| {
        let Some(record) = receipt
            .artifacts
            .iter()
            .find(|record| record.path == artifact.path)
        else {
            return false;
        };
        lunco_assets_core::resolve_native_asset(
            &[path.to_path_buf()],
            Path::new(&artifact.path),
            Some(lunco_storage::StorageEntryKind::File),
        )
        .ok()
        .flatten()
        .is_some_and(|(_, file)| {
            std::fs::metadata(&file).is_ok_and(|m| m.len() > 0)
                && crate::file_digest(&file).is_ok_and(|hash| hash == record.sha256)
        })
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn recipe(steps: &str) -> ProcessConfig {
        toml::from_str(&format!(
            r#"
kind = "pipeline"
output = "dem.v1"
[pipeline]
artifacts = [{{from="crop", path="dem.tif", kind="dem"}}]
{steps}
"#
        ))
        .unwrap()
    }

    /// Record a bundle as the processor does.
    fn prepare(output: &Path, config: &ProcessConfig) {
        let recipe = config.pipeline.as_ref().unwrap();
        let receipt = PipelineReceipt {
            key: digest(b"key"),
            declaration: declaration_key(config).unwrap(),
            inputs: BTreeMap::new(),
            steps: recipe
                .steps
                .iter()
                .map(|step| ExecutedStep {
                    id: step.id.clone(),
                    input: step.input.clone(),
                    config: recipe.operation_config(step).unwrap(),
                })
                .collect(),
            artifacts: vec![ArtifactDigest {
                path: "dem.tif".into(),
                sha256: digest(b"dem"),
            }],
        };
        std::fs::write(output.join(RECEIPT), toml::to_string(&receipt).unwrap()).unwrap();
    }

    #[test]
    fn a_changed_recipe_names_each_setting_that_differs() {
        let folder = tempfile::tempdir().unwrap();
        let old = recipe(
            "[[pipeline.steps]]\nid = \"crop\"\ninput = \"source\"\nkind = \"dem\"\noutput = \"crop\"\nwindow_m = 4000.0\nfilter = \"cubic\"\n",
        );
        let new = recipe(
            "[[pipeline.steps]]\nid = \"crop\"\ninput = \"source\"\nkind = \"dem\"\noutput = \"crop\"\nwindow_m = 6000.0\ncenter_lat = -85.5\n",
        );
        assert_eq!(changed_settings(folder.path(), &new), None, "no receipt");
        prepare(folder.path(), &old);
        assert_eq!(changed_settings(folder.path(), &old), None);
        let changes: Vec<String> = changed_settings(folder.path(), &new)
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            changes,
            [
                "crop.center_lat was not set, now -85.5",
                "crop.filter was \"cubic\", now not set",
                "crop.window_m was 4000.0, now 6000.0",
            ]
        );
    }
}
