//! `ExportScene`: one scene of the active Twin as a zip archive other USD tools
//! can open.
//!
//! The archive holds the saved scene and every file it names, wherever that
//! file is stored, with relative asset paths; see
//! [`lunco_usd_compose::scene_export`]. The workspace's [`ExportTasks`] pack it.
//! Its result is a `scene.exported` event, with a `SCENE_EXPORT_INCOMPLETE`
//! warning beside it that names each file missing from the archive, or a
//! `SCENE_EXPORT_FAILED` warning.

use std::path::Path;

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{on_command, register_commands};
use lunco_usd_core::commands::ExportScene;
use lunco_workspace::WorkspaceResource;
use lunco_workspace::export::{ExportTasks, export_destination};
#[cfg(not(target_arch = "wasm32"))]
use {
    lunco_telemetry_core::{TelemetryEvent, TelemetryValue},
    lunco_usd_compose::scene_export::ExportedScene,
    lunco_workspace::export::{export_finished, export_warning, strings},
    std::collections::BTreeMap,
};

pub(crate) fn install(app: &mut App) {
    register_all_commands(app);
}

register_commands!(on_export_scene);

/// Pack `scene` of the Twin at `root` into `archive`. Entries sit under
/// `folder/`.
#[cfg(not(target_arch = "wasm32"))]
fn pack_scene(
    roots: &lunco_assets_core::TwinRoots,
    root: &Path,
    scene: &str,
    folder: &str,
    archive: &Path,
) -> Result<ExportedScene, String> {
    use std::io::Write as _;

    let authority = roots
        .authority_for_root(root)
        .map_err(|error| error.to_string())?
        .ok_or("the Twin is not mounted")?;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut export = lunco_usd_compose::scene_export::export_scene(
        roots,
        &authority,
        scene,
        None,
        lunco_usd_compose::recipe::StageClosureLimits::default(),
        &mut |path, bytes| {
            zip.start_file(format!("{folder}/{path}").as_str(), options)
                .and_then(|()| zip.write_all(bytes).map_err(Into::into))
                .map_err(|error| error.to_string())
        },
    )
    .map_err(|error| format!("{error:#}"))?;
    let bytes = zip
        .finish()
        .map_err(|error| error.to_string())?
        .into_inner();
    lunco_storage::write_file_sync(archive, &bytes)
        .map_err(|error| format!("{}: {error}", archive.display()))?;
    export.scene = format!("{folder}/{}", export.scene);
    for path in &mut export.files {
        *path = format!("{folder}/{path}");
    }
    Ok(export)
}

/// The finished export, and a warning naming each missing file: a scene
/// without them is still an archive other tools open.
#[cfg(not(target_arch = "wasm32"))]
fn scene_exported(twin: &str, archive: &Path, export: ExportedScene) -> Vec<TelemetryEvent> {
    let unresolved: Vec<String> = export.unresolved.iter().map(ToString::to_string).collect();
    let warning = (!unresolved.is_empty()).then(|| {
        export_warning(
            "SCENE_EXPORT_INCOMPLETE",
            format!(
                "The archive of scene `{}` lacks {}",
                export.scene,
                unresolved.join("; ")
            ),
        )
    });
    let notice = format!(
        "Exported scene `{}` to {} ({} files)",
        export.scene,
        archive.display(),
        export.files.len()
    );
    let finished = export_finished(
        "scene.exported",
        BTreeMap::from([
            ("twin".into(), TelemetryValue::String(twin.to_owned())),
            (
                "path".into(),
                TelemetryValue::String(archive.display().to_string()),
            ),
            ("scene".into(), TelemetryValue::String(export.scene)),
            ("included".into(), strings(export.files)),
            ("unresolved".into(), strings(unresolved)),
            ("notice".into(), TelemetryValue::String(notice)),
        ]),
    );
    std::iter::once(finished).chain(warning).collect()
}

#[on_command(ExportScene)]
fn on_export_scene(
    trigger: On<ExportScene>,
    workspace: Option<Res<WorkspaceResource>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    exports: Option<ResMut<ExportTasks>>,
) -> Result<Ack, String> {
    let event = trigger.event();
    let (Some(workspace), Some(mut exports)) = (workspace, exports) else {
        return Err("Export needs a workspace".into());
    };
    let twin = workspace
        .active_twin
        .and_then(|id| workspace.twin(id))
        .ok_or("Export needs an open Twin")?;
    let scene = if event.scene.is_empty() {
        twin.manifest
            .as_ref()
            .and_then(|manifest| manifest.usd.as_ref())
            .and_then(|usd| usd.default_scene.clone())
            .ok_or("Export needs a `scene`: the Twin declares no default scene")?
    } else {
        event.scene.clone()
    };
    let scene = lunco_assets_path::slashed(scene);
    if !lunco_assets_path::is_safe_relative_path(&scene)
        || !lunco_usd_compose::is_usd_layer(Path::new(&scene))
    {
        return Err(format!(
            "Export scene `{scene}` must be a Twin-relative .usd, .usda or .usdc file"
        ));
    }
    if event.path.is_empty() {
        // The windowed workbench asks for a destination and calls again.
        return Ok(Ack::new(OpId::new()));
    }
    let archive = export_destination(&event.path, event.replace)?;
    let roots = roots.ok_or("Export needs the Twin asset source")?;
    let roots = lunco_assets_core::TwinRoots::clone(&roots);
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (archive, roots, &mut exports);
        Err("Exporting a scene for other tools needs native files".into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let name = twin.display_name();
        let root = twin.root.clone();
        let folder = Path::new(&scene)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or("Export scene has no file name")?
            .to_owned();
        exports.spawn(
            move || match pack_scene(&roots, &root, &scene, &folder, &archive) {
                Ok(export) => scene_exported(&name, &archive, export),
                Err(error) => vec![export_warning(
                    "SCENE_EXPORT_FAILED",
                    format!("Export of scene `{scene}` failed: {error}"),
                )],
            },
        );
        Ok(Ack::new(OpId::new()))
    }
}
