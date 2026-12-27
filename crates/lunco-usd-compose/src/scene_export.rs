//! One scene with every reference local, for USD tools without LunCoSim's
//! asset resolver.
//!
//! The scene and each layer it depends on are written with their asset paths
//! relative, beside the textures, meshes, shaders and programs they name. The
//! layer closure is the one a stage is composed from, so every variant is
//! followed, not only the selected one. A USDA layer keeps its text: only the
//! paths between `@` signs change. A crate layer is written again by openusd.
//!
//! A file of the Twin keeps its place, a library file goes below `lunco/`. A
//! file whose place is taken goes into a numbered folder.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use anyhow::{Result, anyhow};
use lunco_assets_core::{TwinReadScope, TwinRoots, asset_path};
use lunco_assets_path::PortablePathSet;
use openusd::ar::{ResolvedPath, UdimPath};
use openusd::sdf::{Layer, LayerRegistry, expr::is_expression};

use crate::recipe::{StageClosureLimits, StageLayerBytes};
use crate::{authored_dependencies, canonicalize_at, is_usd_layer, usda_literal};

/// The tile numbers a `<UDIM>` path stands for.
const UDIM_TILES: std::ops::RangeInclusive<u16> = 1001..=1100;

/// Mesh formats whose file names further files that USD does not see.
const FORMATS_WITH_COMPANIONS: [&str; 2] = ["gltf", "obj"];

/// A dependency that is missing from an export, by path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnresolvedAsset {
    /// Identity of the layer that names it.
    pub layer: String,
    /// Identity of the dependency, or the authored path when it has none.
    pub dependency: String,
    pub reason: String,
}

impl std::fmt::Display for UnresolvedAsset {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "`{}` referenced by `{}`: {}",
            self.dependency, self.layer, self.reason
        )
    }
}

/// What [`export_scene`] stored and what it could not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedScene {
    /// Path of the scene layer in the export.
    pub scene: String,
    /// Every stored path, sorted.
    pub files: Vec<String>,
    pub unresolved: Vec<UnresolvedAsset>,
}

/// Write the Twin-relative `scene` of the Twin mounted as `authority`, and
/// everything it names, through `store(path, bytes)`.
///
/// A layer that is present but malformed, outside its Twin or over `limits`
/// fails the export, as it fails loading the scene. A dependency that is absent
/// or unreadable keeps its authored path and is listed in
/// [`ExportedScene::unresolved`]. Reads files: call it from an I/O worker.
pub fn export_scene(
    roots: &TwinRoots,
    authority: &str,
    scene: &str,
    assets_root: Option<&Path>,
    limits: StageClosureLimits,
    store: &mut dyn FnMut(&str, &[u8]) -> Result<(), String>,
) -> Result<ExportedScene> {
    let scope = roots.read_scope(authority)?;
    let identity = roots.logical_identity_for_authority(authority)?;
    let scene_id = lunco_assets_core::twin_uri(identity, scene);
    let bytes = lunco_assets_core::read_asset_bytes_in_scope(
        &scene_id,
        assets_root,
        Some(&scope),
        limits.max_bytes,
    )
    .map_err(|error| anyhow!("cannot read scene `{scene}`: {error}"))?;
    let recipe =
        crate::recipe_from_bytes_with_roots(&scene_id, bytes, assets_root, Some(&scope), limits)?;

    let mut layers: Vec<(&String, &StageLayerBytes)> = recipe.bytes.iter().collect();
    // The scene is placed first, so nothing can take its place.
    layers.sort_by_key(|(id, _)| (**id != recipe.root_id, *id));

    let mut export = Export {
        sources: Sources {
            roots,
            scope: &scope,
            assets_root,
        },
        store,
        names: PortablePathSet::default(),
        placed: HashMap::new(),
        links: HashMap::new(),
        files: Vec::new(),
        unresolved: Vec::new(),
    };
    for (id, _) in &layers {
        export.place(id)?;
    }
    for (id, bytes) in &layers {
        let anchor = ResolvedPath::new(id.as_str());
        for authored in authored_dependencies(id, bytes)? {
            if is_expression(&authored) {
                export.unresolved(id, &authored, "a variable expression is not evaluated");
                continue;
            }
            let dependency = canonicalize_at(&authored, Some(&anchor))?;
            if recipe.bytes.contains_key(&dependency) {
                continue;
            }
            if is_usd_layer(Path::new(&dependency)) {
                export.unresolved(id, &dependency, "the layer was not found");
            } else if let Some(tiles) = UdimPath::parse(&authored) {
                export.collect_tiles(id, &authored, &dependency, &tiles)?;
            } else {
                export.collect(id, &authored, &dependency)?;
            }
        }
    }
    for (id, bytes) in &layers {
        export.store_layer(id, bytes)?;
    }
    export.files.sort();
    Ok(ExportedScene {
        scene: export.placed[&recipe.root_id].clone(),
        files: export.files,
        unresolved: export.unresolved,
    })
}

/// Where the bytes of an asset identity come from.
struct Sources<'a> {
    roots: &'a TwinRoots,
    scope: &'a TwinReadScope,
    assets_root: Option<&'a Path>,
}

impl Sources<'_> {
    /// The identity an authored asset path names, given its identity beside the
    /// authoring layer: a bare path is searched as the running scene does.
    fn resolve(&self, authored: &str, beside_layer: &str) -> Result<String> {
        let Some(reference @ asset_path::AssetReference::Search { .. }) =
            asset_path::AssetReference::for_asset_value(beside_layer, authored)
        else {
            return Ok(beside_layer.to_owned());
        };
        let origin = asset_path::load_source_uri(beside_layer, Some(self.roots))?;
        let prepared = asset_path::PreparedAssetPaths::prepare_on_worker(
            [reference],
            Some(origin),
            Some(self.roots),
        );
        let resolved = prepared
            .search_resolution(beside_layer, authored)
            .ok_or_else(|| anyhow!("search path `{authored}` was not prepared"))?
            .clone()?;
        Ok(asset_path::source_uri(&resolved, Some(self.roots))?)
    }

    fn read(&self, id: &str) -> std::io::Result<Vec<u8>> {
        lunco_assets_core::read_asset_bytes_in_scope(
            id,
            self.assets_root,
            Some(self.scope),
            usize::MAX,
        )
    }
}

struct Export<'a> {
    sources: Sources<'a>,
    store: &'a mut dyn FnMut(&str, &[u8]) -> Result<(), String>,
    names: PortablePathSet,
    /// Place in the export of each source identity. A UDIM set is placed under
    /// its `<UDIM>` identity.
    placed: HashMap<String, String>,
    /// Place of the asset that `(layer, authored path)` names.
    links: HashMap<(String, String), String>,
    files: Vec<String>,
    unresolved: Vec<UnresolvedAsset>,
}

impl Export<'_> {
    fn unresolved(&mut self, layer: &str, dependency: &str, reason: impl ToString) {
        self.unresolved.push(UnresolvedAsset {
            layer: layer.to_owned(),
            dependency: dependency.to_owned(),
            reason: reason.to_string(),
        });
    }

    /// Reserve a place for one source.
    fn place(&mut self, id: &str) -> Result<String> {
        let preferred = preferred_place(id)?;
        let folder = self.reserve(std::slice::from_ref(&preferred))?;
        let place = format!("{folder}{preferred}");
        self.placed.insert(id.to_owned(), place.clone());
        Ok(place)
    }

    /// Reserve `names` together and return the folder they go into: none, or
    /// the first numbered one in which all of them are free.
    fn reserve(&mut self, names: &[String]) -> Result<String> {
        if let Some(name) = names
            .iter()
            .find(|name| !lunco_assets_path::is_portable_relative_path(name))
        {
            return Err(anyhow!(
                "`{name}` cannot be stored under the same name on every platform"
            ));
        }
        let mut number = 0usize;
        loop {
            let folder = if number == 0 {
                String::new()
            } else {
                format!("{number}/")
            };
            if names
                .iter()
                .all(|name| self.names.insert(&format!("{folder}{name}")).is_ok())
            {
                return Ok(folder);
            }
            number += 1;
        }
    }

    fn store(&mut self, place: &str, bytes: &[u8]) -> Result<()> {
        (self.store)(place, bytes).map_err(|error| anyhow!("{place}: {error}"))?;
        self.files.push(place.to_owned());
        Ok(())
    }

    fn link(&mut self, layer: &str, authored: &str, place: String) {
        self.links
            .insert((layer.to_owned(), authored.to_owned()), place);
    }

    /// Store the file that `layer` names as `authored`.
    fn collect(&mut self, layer: &str, authored: &str, beside_layer: &str) -> Result<()> {
        let id = match self.sources.resolve(authored, beside_layer) {
            Ok(id) => id,
            Err(error) => {
                self.unresolved(layer, beside_layer, error);
                return Ok(());
            }
        };
        if let Some(place) = self.placed.get(&id).cloned() {
            self.link(layer, authored, place);
            return Ok(());
        }
        let bytes = match self.sources.read(&id) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.unresolved(layer, &id, error);
                return Ok(());
            }
        };
        let place = self.place(&id)?;
        self.store(&place, &bytes)?;
        self.link(layer, authored, place);
        let extension = Path::new(&id)
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default();
        if FORMATS_WITH_COMPANIONS
            .iter()
            .any(|format| extension.eq_ignore_ascii_case(format))
        {
            self.unresolved(
                layer,
                &id,
                "the file is stored, but not the buffers, images or material libraries it may name",
            );
        }
        Ok(())
    }

    /// Store every tile of the UDIM set that `layer` names as `authored`.
    fn collect_tiles(
        &mut self,
        layer: &str,
        authored: &str,
        beside_layer: &str,
        tiles: &UdimPath,
    ) -> Result<()> {
        let Some(beside_tiles) = UdimPath::parse(beside_layer) else {
            return Err(anyhow!(
                "UDIM path `{authored}` lost its pattern in `{beside_layer}`"
            ));
        };
        let mut set: Option<String> = None;
        let mut found = Vec::new();
        for number in UDIM_TILES {
            let tile = self
                .sources
                .resolve(&tiles.tile(number), &beside_tiles.tile(number))
                .map_err(|error| std::io::Error::other(error.to_string()))
                .and_then(|id| Ok((self.sources.read(&id)?, id)));
            let (bytes, id) = match tile {
                Ok(tile) => tile,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    self.unresolved(layer, &beside_tiles.tile(number), error);
                    break;
                }
            };
            let pattern = beside_tiles
                .with_pattern(&id)
                .or_else(|| tiles.with_pattern(&id))
                .ok_or_else(|| anyhow!("UDIM tile `{id}` does not match `{authored}`"))?;
            if *set.get_or_insert_with(|| pattern.clone()) != pattern {
                self.unresolved(
                    layer,
                    &id,
                    "the tile is not in the folder of the first tile",
                );
                continue;
            }
            found.push((number, bytes));
        }
        let Some(set) = set else {
            self.unresolved(layer, beside_layer, "no tile was found");
            return Ok(());
        };
        let place = if let Some(place) = self.placed.get(&set) {
            place.clone()
        } else {
            let preferred = preferred_place(&set)?;
            let named = UdimPath::parse(&preferred)
                .ok_or_else(|| anyhow!("UDIM set `{set}` has no pattern"))?;
            let names: Vec<_> = found
                .iter()
                .map(|(number, _)| named.tile(*number))
                .collect();
            let folder = self.reserve(&names)?;
            for (name, (_, bytes)) in names.iter().zip(&found) {
                self.store(&format!("{folder}{name}"), bytes)?;
            }
            let place = format!("{folder}{preferred}");
            self.placed.insert(set, place.clone());
            place
        };
        self.link(layer, authored, place);
        Ok(())
    }

    /// Store a layer with each path that names a stored file leading to it.
    fn store_layer(&mut self, id: &str, bytes: &StageLayerBytes) -> Result<()> {
        let place = self.placed[id].clone();
        let anchor = ResolvedPath::new(id);
        let mut moved = BTreeMap::new();
        // A deleted reference is no dependency, but it must still name the
        // reference that another layer adds.
        for authored in asset_paths(id, bytes)? {
            let target = self
                .links
                .get(&(id.to_owned(), authored.clone()))
                .or_else(|| {
                    let named = canonicalize_at(&authored, Some(&anchor)).ok()?;
                    self.placed.get(&named)
                });
            if let Some(target) = target
                && !leads_to(&authored, &place, target)
            {
                let reference = lunco_assets_path::relative_reference(&place, target);
                moved.insert(authored, reference);
            }
        }
        let rewritten = rewrite_layer(id, bytes, &moved)?;
        self.store(&place, &rewritten)
    }
}

/// Where a source goes when nothing else is there.
fn preferred_place(id: &str) -> Result<String> {
    let relative = |path: &str| {
        lunco_assets_path::relative_path(path)
            .map(lunco_assets_path::slashed)
            .ok_or_else(|| anyhow!("asset `{id}` has no path inside its source"))
    };
    if let Some((_, path)) = lunco_assets_core::parse_twin_uri(id) {
        return relative(path);
    }
    if let Some(path) = lunco_assets_core::parse_lunco_uri(id) {
        return Ok(format!("lunco/{}", relative(path)?));
    }
    let native = lunco_storage::file_uri_to_path(id)?
        .ok_or_else(|| anyhow!("asset `{id}` has no source"))?;
    let name = native
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("asset `{id}` has no file name"))?;
    Ok(format!("files/{name}"))
}

/// Whether stock OpenUSD follows `authored` in the layer at `layer` to `target`.
fn leads_to(authored: &str, layer: &str, target: &str) -> bool {
    !authored.contains('\\')
        && lunco_assets_path::is_layer_relative(authored)
        && lunco_assets_path::canonicalize(authored, layer) == target
}

/// Every asset path a layer authors, inactive list items included.
fn asset_paths(id: &str, bytes: &StageLayerBytes) -> Result<BTreeSet<String>> {
    let mut layer = Layer::from_bytes(id, bytes.asset_buffer())?;
    let mut paths = BTreeSet::new();
    openusd::usd_utils::modify_asset_paths(
        &mut layer,
        |path| {
            paths.insert(path.to_owned());
            path.to_owned()
        },
        true,
    )?;
    Ok(paths)
}

/// `bytes` with the asset paths of `moved` replaced. The result is read back:
/// its paths must be exactly the replaced ones.
fn rewrite_layer(
    id: &str,
    bytes: &StageLayerBytes,
    moved: &BTreeMap<String, String>,
) -> Result<Vec<u8>> {
    if moved.is_empty() {
        return Ok(bytes.to_vec());
    }
    let replaced = |path: &str| moved.get(path).map_or(path, String::as_str).to_owned();
    let is_text = bytes.trim_ascii_start().starts_with(openusd::usda::MAGIC);
    let rewritten = if is_text {
        rewrite_text(std::str::from_utf8(bytes)?, moved).into_bytes()
    } else {
        let mut layer = Layer::from_bytes(id, bytes.asset_buffer())?;
        openusd::usd_utils::modify_asset_paths(&mut layer, replaced, true)?;
        let format = LayerRegistry::find_by_extension("usdc")
            .ok_or_else(|| anyhow!("openusd has no crate format"))?;
        let written = format.write_bytes(layer.data())?;
        let content: &[u8] = written.bytes.as_ref();
        content.to_vec()
    };
    let expected: BTreeSet<_> = asset_paths(id, bytes)?
        .iter()
        .map(|path| replaced(path))
        .collect();
    let rewritten = StageLayerBytes::from(rewritten);
    let found = asset_paths(id, &rewritten)?;
    if found != expected {
        let differing: Vec<_> = expected.symmetric_difference(&found).cloned().collect();
        return Err(anyhow!(
            "layer `{id}` authors asset paths that cannot be replaced in its text: {}",
            differing.join(", ")
        ));
    }
    Ok(rewritten.to_vec())
}

/// `text` with the content of each asset literal in `moved` replaced.
fn rewrite_text(text: &str, moved: &BTreeMap<String, String>) -> String {
    let bytes = text.as_bytes();
    let mut output = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < bytes.len() {
        let Some(literal) = usda_literal(bytes, at) else {
            at += 1;
            continue;
        };
        if let Some(path) = literal.asset_path
            && let Some(reference) = moved.get(&text[path])
        {
            let delimiter = if reference.contains('@') { "@@@" } else { "@" };
            output.push_str(&text[copied..at]);
            output.push_str(delimiter);
            output.push_str(reference);
            output.push_str(delimiter);
            copied = literal.end;
        }
        at = literal.end;
    }
    output.push_str(&text[copied..]);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        lunco_storage::write_file_sync(path, text.as_bytes()).unwrap();
    }

    /// Export `scene` of a Twin folder `twin` beside a library folder `library`.
    fn export(folder: &Path, scene: &str) -> (ExportedScene, BTreeMap<String, String>) {
        let roots = TwinRoots::default();
        let authority = roots
            .register_authority("fixture", folder.join("twin"))
            .unwrap();
        let mut stored = BTreeMap::new();
        let result = export_scene(
            &roots,
            &authority,
            scene,
            Some(&folder.join("library")),
            StageClosureLimits::default(),
            &mut |path, bytes| {
                let text = String::from_utf8(bytes.to_vec()).map_err(|error| error.to_string())?;
                match stored.insert(path.to_owned(), text) {
                    None => Ok(()),
                    Some(_) => Err("stored twice".to_owned()),
                }
            },
        )
        .unwrap();
        assert_eq!(result.files, stored.keys().cloned().collect::<Vec<_>>());
        (result, stored)
    }

    #[test]
    fn only_paths_change_and_every_dependency_is_stored() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        write(
            &folder.join("twin/scenes/main.usda"),
            r#"#usda 1.0
( # the sky: @lunco://not/a/path.usda@
    subLayers = [@lunco://sky.usda@ (offset = 2)]
    doc = 'keeps @lunco://sky.usda@ in "text"'
)
def Xform "Rover" (
    delete references = @lunco://old.usda@
    variants = { string wheel = "small" }
    prepend variantSets = "wheel"
) {
    asset[] maps = [@tex/a.png@, @../tex/b.png@, @@] /* @lunco://sky.usda@ */
    asset inputs:tiles = @twin:/tex/t.<UDIM>.png@
    asset inputs:map.timeSamples = { 0: @lunco://noise.png@, 1: @@@tex/a.png@@@ }
    variantSet "wheel" = {
        "small" (prepend payload = @twin://fixture/parts/small.usda@</Small>) {}
        "large" (prepend references = @lunco://large.usda@</Large>) {}
    }
}
"#,
        );
        write(
            &folder.join("twin/parts/small.usda"),
            "#usda 1.0\ndef Xform \"Small\" { asset map = @twin:/tex/b.png@ }\n",
        );
        for (name, text) in [
            ("a.png", "a"),
            ("b.png", "b"),
            ("t.1001.png", "1"),
            ("t.1012.png", "12"),
        ] {
            write(&folder.join("twin/tex").join(name), text);
        }
        write(&folder.join("library/sky.usda"), "#usda 1.0\n");
        write(
            &folder.join("library/large.usda"),
            "#usda 1.0\ndef Xform \"Large\" { asset map = @noise.png@ }\n",
        );
        write(&folder.join("library/noise.png"), "noise");

        let (result, stored) = export(folder, "scenes/main.usda");
        assert_eq!(result.unresolved, []);
        assert_eq!(result.scene, "scenes/main.usda");
        assert_eq!(
            result.files,
            [
                "lunco/large.usda",
                "lunco/noise.png",
                "lunco/sky.usda",
                "parts/small.usda",
                "scenes/main.usda",
                "tex/a.png",
                "tex/b.png",
                "tex/t.1001.png",
                "tex/t.1012.png",
            ]
        );
        // `tex/a.png` is a search path found at the Twin root; the deleted
        // reference names nothing that is stored.
        assert_eq!(
            stored["scenes/main.usda"],
            r#"#usda 1.0
( # the sky: @lunco://not/a/path.usda@
    subLayers = [@../lunco/sky.usda@ (offset = 2)]
    doc = 'keeps @lunco://sky.usda@ in "text"'
)
def Xform "Rover" (
    delete references = @lunco://old.usda@
    variants = { string wheel = "small" }
    prepend variantSets = "wheel"
) {
    asset[] maps = [@../tex/a.png@, @../tex/b.png@, @@] /* @lunco://sky.usda@ */
    asset inputs:tiles = @../tex/t.<UDIM>.png@
    asset inputs:map.timeSamples = { 0: @../lunco/noise.png@, 1: @../tex/a.png@ }
    variantSet "wheel" = {
        "small" (prepend payload = @../parts/small.usda@</Small>) {}
        "large" (prepend references = @../lunco/large.usda@</Large>) {}
    }
}
"#
        );
        assert!(stored["parts/small.usda"].contains("@../tex/b.png@"));
        assert!(stored["lunco/large.usda"].contains("@noise.png@"));
    }

    #[test]
    fn sources_that_want_one_place_are_both_kept() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        write(
            &folder.join("twin/main.usda"),
            "#usda 1.0\ndef Scope \"A\" { asset[] maps = [@lunco://map.png@, @lunco/map.png@] }\n",
        );
        write(&folder.join("twin/lunco/map.png"), "twin");
        write(&folder.join("library/map.png"), "library");
        let (result, stored) = export(folder, "main.usda");
        assert_eq!(result.unresolved, []);
        let text = &stored["main.usda"];
        let paths: Vec<_> = text.split('@').skip(1).step_by(2).collect();
        let content = |path: &str| stored[path.trim_start_matches("./")].as_str();
        assert_eq!([content(paths[0]), content(paths[1])], ["library", "twin"]);
    }

    #[test]
    fn missing_files_are_listed_and_keep_their_paths() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        let source = r#"#usda 1.0
def Xform "A" (references = @lunco://gone.usda@) {
    asset map = @twin:/gone.png@
    asset tiles = @gone.<UDIM>.png@
    asset web = @https://example.invalid/map.png@
}
"#;
        write(&folder.join("twin/main.usda"), source);
        lunco_storage::ensure_directory_sync(&folder.join("library")).unwrap();
        let (result, stored) = export(folder, "main.usda");
        assert_eq!(stored["main.usda"], source);
        let missing: Vec<_> = result
            .unresolved
            .iter()
            .map(|asset| asset.dependency.as_str())
            .collect();
        assert_eq!(
            missing,
            [
                "twin://fixture/gone.<UDIM>.png",
                "https://example.invalid/map.png",
                "lunco://gone.usda",
                "twin://fixture/gone.png",
            ]
        );
    }

    #[test]
    fn a_crate_layer_is_rewritten_in_its_own_format() {
        let source = b"#usda 1.0\ndef Xform \"A\" (references = @lunco://part.usda@) {}\n".to_vec();
        let text = Layer::from_bytes("a.usda", source).unwrap();
        let format = LayerRegistry::find_by_extension("usdc").unwrap();
        let written = format.write_bytes(text.data()).unwrap();
        let content: &[u8] = written.bytes.as_ref();
        let moved = BTreeMap::from([(
            "lunco://part.usda".to_owned(),
            "./lunco/part.usda".to_owned(),
        )]);
        let layer = StageLayerBytes::from(content.to_vec());
        let rewritten = StageLayerBytes::from(rewrite_layer("a.usdc", &layer, &moved).unwrap());
        assert!(!rewritten.starts_with(openusd::usda::MAGIC));
        assert_eq!(
            asset_paths("a.usdc", &rewritten).unwrap(),
            BTreeSet::from(["./lunco/part.usda".to_owned()])
        );
    }
}
