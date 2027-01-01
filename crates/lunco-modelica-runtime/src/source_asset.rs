//! Modelica source as a Bevy `Asset`.
//!
//! Runtime source assets load through `AssetServer::load(...)`;
//! this keeps native and wasm source loading on one platform-portable path and
//! gives callers hot reload and `AssetEvent`s without coupling them to the
//! compiler worker.

use bevy::asset::{Asset, AssetLoader, LoadContext, io::Reader};
use bevy::prelude::*;
#[cfg(not(target_arch = "wasm32"))]
use bevy::tasks::AsyncComputeTaskPool;
use lunco_modelica_ast::ast_extract::{ModelInterface, parse_model_interface};

/// The text contents of a `.mo` file, surfaced as an asset.
#[derive(Asset, TypePath, Debug, Clone)]
pub struct ModelicaSource {
    /// Raw `.mo` text. UTF-8 (the loader rejects non-UTF-8 inputs).
    pub text: String,
    /// Interface facts prepared from this exact source revision.
    pub interface: ModelInterface,
}

impl ModelicaSource {
    fn prepare(text: String) -> Self {
        let interface = parse_model_interface(&text, "modelica-source-asset.mo");
        Self { text, interface }
    }
}

#[derive(Default, TypePath)]
pub struct ModelicaSourceLoader;

impl AssetLoader for ModelicaSourceLoader {
    type Asset = ModelicaSource;
    type Settings = ();
    type Error = anyhow::Error;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &Self::Settings,
        _load_context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        // The reader doubles its buffer as it fills, and the asset keeps the text.
        bytes.shrink_to_fit();
        let text = lunco_storage::decode_text(bytes)?;
        // Asset loaders run on Bevy's I/O pool. Native builds move CPU-heavy
        // parsing to the existing async-compute pool so a large Modelica file
        // cannot stall other asset I/O or the app schedule.
        #[cfg(not(target_arch = "wasm32"))]
        let source = AsyncComputeTaskPool::get()
            .spawn(async move { ModelicaSource::prepare(text) })
            .await;
        // Bevy's wasm task pools use the thread of their `App`. Keep this single
        // source-boundary parse shared by consumers; routing it through the
        // Modelica Web Worker remains necessary for fully non-blocking web loads.
        #[cfg(target_arch = "wasm32")]
        let source = ModelicaSource::prepare(text);
        Ok(source)
    }

    fn extensions(&self) -> &[&str] {
        &["mo"]
    }
}

/// Read UTF-8 source through the platform-portable storage backend.
pub fn read_text_sync(path: &std::path::Path) -> Result<String, String> {
    let bytes = lunco_storage::read_file_sync(path)
        .map_err(|e| format!("read failed `{}`: {e}", path.display()))?;
    let text = lunco_storage::decode_text(bytes)
        .map_err(|e| format!("non-utf8 text `{}`: {e}", path.display()))?;
    Ok(text)
}

/// Read a file against the immutable mount snapshot captured by its caller.
/// Native identity and bytes resolve on the caller's I/O task. Browser mounted
/// files use OPFS; private editor keys use WebStorage with Application lifetime.
pub async fn read_admitted_file(
    path: &std::path::Path,
    admission: lunco_workspace::FileDocumentAdmission,
) -> Result<(lunco_workspace::ResolvedFileDocument, String), String> {
    let (resolved, bytes) = admission.read(path).await?;
    let text =
        lunco_storage::decode_text(bytes).map_err(|error| format!("non-UTF-8 source: {error}"))?;
    Ok((resolved, text))
}

/// Registers the `.mo` asset type and loader.
pub struct ModelicaSourceAssetPlugin;

impl Plugin for ModelicaSourceAssetPlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<ModelicaSource>()
            .init_asset_loader::<ModelicaSourceLoader>();
    }
}

#[cfg(test)]
mod tests {
    use super::ModelicaSource;
    use std::collections::BTreeSet;

    #[test]
    fn prepared_source_keeps_text_and_derives_interface_once() {
        let source = ModelicaSource::prepare(
            concat!(
                "within Demo;\n",
                "model Rover\n",
                "  parameter Real mass = 12.0;\n",
                "  input Real drive;\n",
                "  input Real gain = 2.5;\n",
                "  output Real speed;\n",
                "equation\n",
                "  speed = gain * drive;\n",
                "end Rover;\n",
            )
            .to_string(),
        );

        assert!(source.text.starts_with("within Demo;"));
        assert_eq!(source.interface.model_name.as_deref(), Some("Rover"));
        assert_eq!(source.interface.within.as_deref(), Some("Demo"));
        assert_eq!(source.interface.parameters.get("mass"), Some(&12.0));
        assert!(source.interface.inputs.contains("drive"));
        assert_eq!(source.interface.input_defaults.get("gain"), Some(&2.5));
        assert!(!source.interface.input_defaults.contains_key("drive"));
        assert!(source.interface.outputs.contains("speed"));
    }

    #[test]
    fn prepared_package_model_requires_its_external_source_root() {
        let source = ModelicaSource::prepare(
            concat!(
                "within LunCo.Propulsion;\n",
                "model RCSJet\n",
                "  extends LunCo.Icons.RCSJet;\n",
                "  parameter Real exit_mach = supersonicExitMach(10.0, 1.2);\n",
                "end RCSJet;\n",
            )
            .to_string(),
        );

        let expected = BTreeSet::from(["LunCo".to_owned()]);
        assert_eq!(
            source.interface.required_source_roots, expected,
            "asset interface lost roots from its recovered AST: {:#?}",
            source.interface
        );
    }
}
