//! Bootstrap adapter for the application catalog policy. This runs before a
//! live World or Twin script exists. Only typed policy values and relative file
//! names cross this boundary.
use lunco_assets_datasets::{
    AssetCatalog, DatasetCatalogProvider, DatasetRegistry, DatasetRegistryPlugin, DatasetScope,
};
use lunco_hooks::{HookInvocation, HookValue};
use lunco_hooks_rhai::{RhaiHook, hook_to_dynamic};
use std::{
    io,
    path::{Path, PathBuf},
};

const POLICY_PATH: &str = "scripting/policy/dataset_catalog.rhai";

fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{POLICY_PATH}: {error}"),
    )
}

/// Compile a pure application bootstrap callable from its shipped asset source.
/// Native CLI tools share the same policy code as the interactive host.
#[cfg(not(target_arch = "wasm32"))]
pub fn bootstrap_hook(
    path: &str,
    entry: &str,
    id: &str,
) -> io::Result<std::sync::Arc<lunco_hooks::RegisteredHook>> {
    let relative = relative(path.to_owned())?;
    let source_path = contained(
        &lunco_assets_core::assets_dir_abs()?,
        &relative,
        lunco_storage::StorageEntryKind::File,
    )?;
    let source = lunco_storage::read_text_file_sync(&source_path)
        .map_err(|error| io::Error::other(format!("{path}: {error}")))?;
    let hook = RhaiHook::compile(&source, entry)
        .map_err(|error| io::Error::other(format!("{path}: {error}")))?;
    Ok(std::sync::Arc::new(lunco_hooks::RegisteredHook {
        id: id.to_owned(),
        backend: "rhai".into(),
        deterministic: false,
        hook: std::sync::Arc::new(hook),
    }))
}

fn policy() -> io::Result<std::sync::Arc<lunco_hooks::RegisteredHook>> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let path = contained(
            &lunco_assets_core::assets_dir_abs()?,
            &relative(POLICY_PATH.to_owned())?,
            lunco_storage::StorageEntryKind::File,
        )
        .map_err(invalid)?;
        let source = lunco_storage::read_text_file_sync(&path).map_err(invalid)?;
        let hook = RhaiHook::compile_with(&source, "dataset_catalog", |engine| {
            engine.set_max_expr_depths(64, 64);
        })
        .map_err(invalid)?;
        Ok(std::sync::Arc::new(lunco_hooks::RegisteredHook {
            id: "assets.catalog".into(),
            backend: "rhai".into(),
            deterministic: false,
            hook: std::sync::Arc::new(hook),
        }))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let source = include_str!("../../../assets/scripting/policy/dataset_catalog.rhai");
        let hook = RhaiHook::compile_with(source, "dataset_catalog", |engine| {
            engine.set_max_expr_depths(64, 64);
        })
        .map_err(invalid)?;
        Ok(std::sync::Arc::new(lunco_hooks::RegisteredHook {
            id: "assets.catalog".into(),
            backend: "rhai".into(),
            deterministic: false,
            hook: std::sync::Arc::new(hook),
        }))
    }
}

fn invoke<T: serde::de::DeserializeOwned>(operation: &str, facts: HookValue) -> io::Result<T> {
    let result = policy()?
        .invoke(&HookInvocation::unclassified(&[
            HookValue::str(operation),
            facts,
        ]))
        .map_err(invalid)?;
    rhai::serde::from_dynamic(&hook_to_dynamic(&result)).map_err(invalid)
}

fn relative(value: String) -> io::Result<PathBuf> {
    if !lunco_assets_path::is_portable_relative_path(&value) {
        return Err(invalid("policy returned an invalid portable catalog path"));
    }
    lunco_assets_path::relative_path(&value).ok_or_else(|| invalid("catalog path is not relative"))
}

#[cfg(not(target_arch = "wasm32"))]
fn contained(
    root: &Path,
    path: &Path,
    kind: lunco_storage::StorageEntryKind,
) -> io::Result<PathBuf> {
    let root = lunco_storage::canonicalize_file_path(root).map_err(io::Error::other)?;
    lunco_assets_core::resolve_native_asset(&[root.clone()], path, Some(kind))?
        .map(|(_, path)| path)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                root.join(path).display().to_string(),
            )
        })
}

/// Decode a policy-selected document to the native typed artifact contract.
pub fn decode(text: &str) -> io::Result<lunco_assets_datasets::AssetCatalog> {
    let assets = invoke("decode", HookValue::map([("text", HookValue::str(text))]))?;
    let catalog = lunco_assets_datasets::AssetCatalog { assets };
    catalog.validate()?;
    Ok(catalog)
}

/// Resolve the catalog selected by bootstrap policy for a Twin.
pub fn twin_catalog_path(root: &Path) -> io::Result<PathBuf> {
    let path = relative(invoke("twin_path", HookValue::Unit)?)?;
    #[cfg(not(target_arch = "wasm32"))]
    {
        contained(root, &path, lunco_storage::StorageEntryKind::File)
    }
    #[cfg(target_arch = "wasm32")]
    {
        Ok(root.join(path))
    }
}

/// Resolve the catalog directory selected by bootstrap policy for the engine.
#[cfg(not(target_arch = "wasm32"))]
pub fn engine_catalog_directory() -> io::Result<PathBuf> {
    contained(
        &lunco_assets_core::assets_dir_abs()?,
        &relative(invoke("engine_directory", HookValue::Unit)?)?,
        lunco_storage::StorageEntryKind::Directory,
    )
}

/// Resolve a single engine catalog group.
#[cfg(not(target_arch = "wasm32"))]
pub fn engine_catalog_path(group: &str) -> io::Result<PathBuf> {
    let name = relative(invoke(
        "engine_group_path",
        HookValue::map([("group", HookValue::str(group))]),
    )?)?;
    if name.components().count() != 1 {
        return Err(invalid("catalog group must select a single file"));
    }
    contained(
        &engine_catalog_directory()?,
        &name,
        lunco_storage::StorageEntryKind::File,
    )
}

/// Enumerate engine catalog groups in deterministic order.
#[cfg(not(target_arch = "wasm32"))]
pub fn engine_catalogs() -> io::Result<Vec<(String, PathBuf)>> {
    #[derive(serde::Deserialize)]
    struct Selection {
        group: String,
        file: String,
    }
    let root = engine_catalog_directory()?;
    let mut files = Vec::new();
    for path in lunco_storage::read_directory_sync(&root).map_err(io::Error::other)? {
        if lunco_storage::entry_kind_file_sync(&path).map_err(io::Error::other)?
            == lunco_storage::StorageEntryKind::File
        {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| invalid("catalog name is not UTF-8"))?;
            files.push(name.to_owned());
        }
    }
    files.sort();
    let selected: Vec<Selection> = invoke(
        "engine_entries",
        HookValue::map([(
            "files",
            HookValue::Array(files.iter().map(HookValue::str).collect()),
        )]),
    )?;
    let mut groups = std::collections::BTreeMap::new();
    for selection in selected {
        if !files.contains(&selection.file)
            || groups
                .insert(
                    selection.group,
                    contained(
                        &root,
                        &relative(selection.file)?,
                        lunco_storage::StorageEntryKind::File,
                    )?,
                )
                .is_some()
        {
            return Err(invalid(
                "catalog policy selected an unknown file or duplicate group",
            ));
        }
    }
    Ok(groups.into_iter().collect())
}

/// Load a policy-selected file through the shared storage owner.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_file(path: &Path) -> io::Result<AssetCatalog> {
    let text = lunco_storage::read_text_file_sync(path).map_err(|error| match error {
        lunco_storage::StorageError::NotFound => {
            io::Error::new(io::ErrorKind::NotFound, path.display().to_string())
        }
        error => invalid(format!("{}: {error}", path.display())),
    })?;
    decode(&text).map_err(|error| invalid(format!("{}: {error}", path.display())))
}

/// Load an explicitly requested Twin catalog for the CLI.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_twin(root: &Path) -> io::Result<AssetCatalog> {
    load_file(&twin_catalog_path(root)?)
}

/// Application bootstrap provider, shared by headless and interactive hosts.
pub struct RhaiCatalogProvider;
impl DatasetCatalogProvider for RhaiCatalogProvider {
    fn scan(
        &self,
        scope: &DatasetScope,
    ) -> Result<Vec<(String, Result<AssetCatalog, String>)>, String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            match scope {
                DatasetScope::Engine => engine_catalogs().map(|files| {
                    files
                        .into_iter()
                        .map(|(group, path)| {
                            let catalog = load_file(&path).map_err(|error| error.to_string());
                            (group, catalog)
                        })
                        .collect()
                }),
                DatasetScope::Twin {
                    root, display_name, ..
                } => match load_twin(root) {
                    Ok(catalog) => Ok(vec![(display_name.clone(), Ok(catalog))]),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
                    Err(error) => Err(error),
                },
            }
            .map_err(|error| error.to_string())
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = scope;
            Err("download catalog scanning requires the native host".into())
        }
    }
}

/// Install the read-side registry with the application's catalog provider.
pub fn registry_plugin() -> DatasetRegistryPlugin {
    DatasetRegistryPlugin::new(std::sync::Arc::new(RhaiCatalogProvider))
}

/// Read the same policy-selected Twin catalog before mounting asset routes.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_twin_asset_routes(
    scope: &DatasetScope,
) -> Result<Vec<lunco_assets_core::TwinAssetRoute>, String> {
    let DatasetScope::Twin { root, .. } = scope else {
        return Err("Twin asset routes require a Twin scope".into());
    };
    match load_twin(root) {
        Ok(catalog) => DatasetRegistry::catalog_asset_routes(&catalog, scope),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.to_string()),
    }
}

/// Read the declared asset owners of every Twin in `dependencies`.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_dependency_asset_routes(
    dependencies: &lunco_twin::TwinDependencies,
) -> Result<lunco_assets_core::TwinDependencyRoutes, String> {
    dependencies
        .twins()
        .iter()
        .map(|(root, twin)| {
            let name = &twin.manifest.name;
            let routes = read_twin_asset_routes(&DatasetScope::Twin {
                source_identity: lunco_assets_core::twin_source_identity(name, twin.manifest.uuid),
                authority: None,
                display_name: name.clone(),
                root: root.clone(),
            })
            .map_err(|error| format!("Twin `{name}`: {error}"))?;
            Ok((root.clone(), routes))
        })
        .collect()
}

/// The scope in which the Twin in `root` reads files outside a running
/// application: its own, and those of the Twins its `twin.toml` declares.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_twin_scope(
    source_identity: &str,
    root: &std::path::Path,
) -> Result<lunco_assets_core::TwinReadScope, String> {
    let routes = read_twin_asset_routes(&DatasetScope::Twin {
        source_identity: source_identity.to_owned(),
        authority: None,
        display_name: source_identity.to_owned(),
        root: root.to_path_buf(),
    })?;
    let dependencies = lunco_twin::TwinDependencies::read(root).map_err(|e| e.to_string())?;
    let dependency_routes = read_dependency_asset_routes(&dependencies)?;
    lunco_assets_core::TwinReadScope::declared_with_dependencies(
        source_identity,
        root,
        routes,
        &dependencies,
        dependency_routes,
    )
    .map_err(|error| error.to_string())
}

/// Read policy-selected Twin routes from browser storage before mounting.
///
/// A page has no cache of prepared datasets: whoever delivers the Twin puts their
/// files into its folder, at the address that the scene uses. Only routes inside
/// the folder remain.
#[cfg(target_arch = "wasm32")]
pub async fn read_twin_asset_routes(
    scope: &DatasetScope,
) -> Result<Vec<lunco_assets_core::TwinAssetRoute>, String> {
    let DatasetScope::Twin { root, .. } = scope else {
        return Err("Twin asset routes require a Twin scope".into());
    };
    let path = twin_catalog_path(root).map_err(|error| error.to_string())?;
    let bytes = match lunco_storage::OpfsStorage::new()
        .read(&lunco_storage::StorageHandle::File(path.clone()))
        .await
    {
        Ok(bytes) => bytes,
        Err(lunco_storage::StorageError::NotFound) => return Ok(Vec::new()),
        Err(error) => {
            return Err(format!(
                "cannot read Twin catalog {}: {error}",
                path.display()
            ));
        }
    };
    let text = String::from_utf8(bytes)
        .map_err(|error| format!("Twin catalog {} is not UTF-8: {error}", path.display()))?;
    let catalog =
        decode(&text).map_err(|error| format!("Twin catalog {}: {error}", path.display()))?;
    let mut routes = DatasetRegistry::catalog_asset_routes(&catalog, scope)?;
    routes.retain(|route| route.storage() == lunco_assets_core::TwinAssetStorage::Twin);
    Ok(routes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A recipe whose merge step is written before the maps it reads.
    fn merge_recipe(kind: &str, fill_from: &str) -> io::Result<AssetCatalog> {
        decode(&format!(
            r#"
[site]
name = "Site"
url = "https://example.invalid/near"
[site.process]
kind = "pipeline"
output = "product"
[site.process.pipeline.sources.lola]
name = "Far"
url = "https://example.invalid/far"
[[site.process.pipeline.steps]]
id = "height"
kind = "{kind}"
input = "near"
{fill_from}
feather_m = 100
output = "height"
[[site.process.pipeline.steps]]
id = "near"
kind = "dem"
input = "source"
voids = "keep"
output = "near"
[[site.process.pipeline.steps]]
id = "far"
kind = "dem"
input = "lola"
output = "far"
[[site.process.pipeline.artifacts]]
from = "height"
path = "heightmap.tif"
kind = "dem"
"#
        ))
    }

    #[test]
    fn merge_step_waits_for_every_map_it_reads() {
        let catalog = merge_recipe("dem_merge", r#"fill_from = ["far"]"#).unwrap();
        let process = catalog.assets["site"].process.as_ref().unwrap();
        let steps = &process.pipeline.as_ref().unwrap().steps;
        let order: Vec<_> = steps.iter().map(|step| step.id.as_str()).collect();
        assert_eq!(order, ["near", "far", "height"]);
        assert_eq!(steps[2].fill_from().unwrap(), ["far"]);
    }

    #[test]
    fn misplaced_or_unknown_fill_from_is_refused() {
        assert!(merge_recipe("dem_merge", "").is_err());
        assert!(merge_recipe("dem_merge", r#"fill_from = "far""#).is_err());
        assert!(merge_recipe("dem_merge", r#"fill_from = ["lola"]"#).is_err());
        assert!(merge_recipe("dem_merge", r#"fill_from = ["nowhere"]"#).is_err());
        assert!(merge_recipe("dem", r#"fill_from = ["far"]"#).is_err());
    }

    #[test]
    fn typed_catalog_policy_decodes_nested_parameters_and_lowers_operations() {
        let catalog = decode(
            r#"
[fixture]
name = "Fixture"
url = "https://example.invalid/source"
[fixture.process]
kind = "pipeline"
output = "product"
center_lat = 12
[fixture.process.pipeline.sources.label]
name = "Label"
url = "https://example.invalid/label"
[[fixture.process.pipeline.steps]]
id = "step"
kind = "texture"
input = "source"
output = "image.png"
target_resolution = [4, 4]
[[fixture.process.pipeline.artifacts]]
from = "step"
path = "image.png"
kind = "image"
"#,
        )
        .unwrap();
        let entry = &catalog.assets["fixture"];
        assert!(
            entry
                .process
                .as_ref()
                .unwrap()
                .pipeline
                .as_ref()
                .unwrap()
                .sources
                .contains_key("label")
        );
        let recipe = entry.process.as_ref().unwrap().pipeline.as_ref().unwrap();
        assert_eq!(
            recipe.steps[0].parameters["target_resolution"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let operation = recipe.operation_config(&recipe.steps[0]).unwrap();
        assert_eq!(operation.center_lat, Some(12.0));
        assert_eq!(operation.target_resolution, Some([4, 4]));
    }

    #[test]
    fn policy_orders_forward_dependencies_and_rejects_cycles() {
        let source = r#"
[fixture]
name = "Fixture"
url = "https://example.invalid/source"
[fixture.process]
kind = "pipeline"
output = "product"
[[fixture.process.pipeline.steps]]
id = "second"
input = "first"
kind = "texture"
output = "second.png"
[[fixture.process.pipeline.steps]]
id = "first"
input = "source"
kind = "texture"
output = "first.png"
[[fixture.process.pipeline.artifacts]]
from = "second"
path = "image.png"
kind = "image"
"#;
        let catalog = decode(source).unwrap();
        let recipe = catalog.assets["fixture"]
            .process
            .as_ref()
            .unwrap()
            .pipeline
            .as_ref()
            .unwrap();
        assert_eq!(
            recipe
                .steps
                .iter()
                .map(|step| step.id.as_str())
                .collect::<Vec<_>>(),
            vec!["first", "second"]
        );
        assert!(decode(&source.replace("input = \"source\"", "input = \"second\"")).is_err());
    }

    #[test]
    fn package_only_inputs_require_bundle_targets_and_cannot_be_recommended() {
        let input =
            "[font]\nname='Font'\nurl='https://example.invalid/font.ttf'\npackage_only=true\n";
        assert!(decode(input).is_err());
        let valid = format!("{input}bundle=['desktop']\n");
        assert!(decode(&valid).unwrap().assets["font"].package_only);
        assert!(decode(&format!("{valid}recommended=true\n")).is_err());
    }

    #[test]
    fn relative_catalog_paths_are_validated_and_group_inventory_is_filtered() {
        #[derive(serde::Deserialize)]
        struct Selection {
            group: String,
            file: String,
        }
        let files = ["celestial.toml", "readme.txt", "modelica.toml"];
        let selected: Vec<Selection> = invoke(
            "engine_entries",
            HookValue::map([(
                "files",
                HookValue::Array(files.into_iter().map(HookValue::str).collect()),
            )]),
        )
        .unwrap();
        assert_eq!(
            selected
                .iter()
                .map(|s| (&*s.group, &*s.file))
                .collect::<Vec<_>>(),
            vec![
                ("celestial", "celestial.toml"),
                ("modelica", "modelica.toml")
            ]
        );
        assert!(relative("../outside".into()).is_err());
        assert!(relative("/outside".into()).is_err());
    }
}
