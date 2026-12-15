//! Domain-neutral text editor for files that do not have a richer editor.

use std::path::{Component, Path, PathBuf};

use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use egui;
use lunco_command_contracts::{Ack, Reject};
use lunco_core::{on_command, register_commands};
use lunco_doc_bevy::OpenFile;
use lunco_workbench_widgets::text_editor;

use lunco_workbench_core::commands::{CloseTab, OpenTab, OpenTabPreserveFocus};
use lunco_workbench_core::source::{
    OpenEphemeralSource, OpenSourceView, OpenTwinSource, SaveSourceText, is_source_only_text_path,
};
use lunco_workbench_core::tabs::{EditorTabId, EditorTabs, PendingTabCloses};
use lunco_workbench_core::{
    InstancePanel, PanelCtx, PanelId, PanelSlot, TabId, WorkbenchPanelAppExt,
};

const SOURCE_EDITOR_KIND: PanelId = PanelId("source_editor");
// Rich editors own `.mo` and USD layers for their native document workflows,
// but all authored text formats remain readable through the source viewer.
// USD is intentionally retained here for explicit OpenSourceView/OpenTwinSource
// requests; the generic OpenFile observer below claims only source-only text so
// it cannot race the USD document editor.
/// Text assets without a richer domain editor. These must stay on the source
/// viewer path even when a host's document registry happens to classify their
/// extension; otherwise a double-click can be consumed by a domain dispatcher
/// that has no editor for the file.
struct SourceEditorPanel;

impl InstancePanel for SourceEditorPanel {
    fn requires_instance_remap(&self) -> bool {
        true
    }

    fn kind(&self) -> PanelId {
        SOURCE_EDITOR_KIND
    }

    fn default_slot(&self) -> PanelSlot {
        PanelSlot::Center
    }

    fn title(&self, world: &World, instance: u64) -> String {
        world
            .get_resource::<EditorTabs<SourceTabState>>()
            .and_then(|tabs| tabs.get(instance))
            .map(|tab| {
                let name = tab
                    .state
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| tab.state.path.display().to_string());
                if tab.state.dirty {
                    format!("● {name}")
                } else if tab.pinned {
                    name
                } else {
                    format!("{name} (Preview)")
                }
            })
            .unwrap_or_else(|| "Source".into())
    }

    fn navigation_source(
        &self,
        world: &World,
        instance: u64,
    ) -> Option<lunco_workbench_core::navigation::NavigationSource> {
        let tab = world
            .get_resource::<EditorTabs<SourceTabState>>()?
            .get(instance)?;
        Some(lunco_workbench_core::navigation::NavigationSource {
            uri: tab
                .state
                .asset_uri
                .clone()
                .unwrap_or_else(|| tab.state.path.display().to_string()),
            mode: if tab.state.origin.is_some() {
                "Editing source"
            } else {
                "Read-only source"
            }
            .into(),
        })
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx, instance: u64) {
        let mut save = None;
        let error_color = ctx.resource_expect::<lunco_theme::Theme>().tokens.error;
        let rendered = ctx
            .resource_scope::<EditorTabs<SourceTabState>, _>(|_, tabs| {
                let Some(tab) = tabs.get_mut(instance) else {
                    return false;
                };
                let source = &mut tab.state;
                ui.horizontal_wrapped(|ui| {
                    let display_path = source
                        .origin
                        .as_ref()
                        .and_then(|origin| {
                            source
                                .path
                                .strip_prefix(&origin.twin_root)
                                .ok()
                                .map(|path| path.display().to_string())
                        })
                        .unwrap_or_else(|| source.path.display().to_string());
                    ui.label(egui::RichText::new(display_path).weak());
                    if let Some(origin) = &source.origin {
                        for (label, update) in [("Save", false), ("Save & Update", true)] {
                            if ui
                                .add_enabled(!source.saving, egui::Button::new(label))
                                .on_disabled_hover_text(
                                    "Saving — wait for the current save to finish",
                                )
                                .clicked()
                            {
                                source.saving = true;
                                save = Some(SaveSourceText {
                                    twin_root: origin.twin_root.to_string_lossy().into_owned(),
                                    relative_path: origin
                                        .relative_path
                                        .to_string_lossy()
                                        .into_owned(),
                                    text: source.text.clone(),
                                    update,
                                });
                            }
                        }
                    } else {
                        ui.label(egui::RichText::new("(read-only)").weak());
                    }
                    if source.loading || source.saving {
                        ui.spinner();
                    }
                });
                ui.separator();
                if let Some(error) = &source.error {
                    ui.colored_label(error_color, error);
                }
                if source.loading {
                    ui.label(egui::RichText::new("Loading…").weak().italics());
                } else if source.origin.is_some() {
                    let response = egui::ScrollArea::both()
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            ui.add(text_editor::code(&mut source.text).desired_width(f32::INFINITY))
                        })
                        .inner;
                    source.dirty |= response.changed();
                } else {
                    egui::ScrollArea::both()
                        .auto_shrink([false; 2])
                        .show(ui, |ui| {
                            ui.add(
                                text_editor::code(&mut source.text.as_str())
                                    .desired_width(f32::INFINITY)
                                    .interactive(false),
                            );
                        });
                }
                true
            })
            .unwrap_or(false);
        if let Some(command) = save {
            ctx.trigger(command);
        }
        if !rendered {
            ui.label("This editor tab is no longer available.");
        }
    }
}

#[derive(Debug, Clone)]
struct SourceTabState {
    path: PathBuf,
    asset_uri: Option<String>,
    text: String,
    origin: Option<TwinSourceOrigin>,
    dirty: bool,
    loading: bool,
    saving: bool,
    error: Option<String>,
    request: u64,
}

#[derive(Debug, Clone)]
struct TwinSourceOrigin {
    twin_root: PathBuf,
    relative_path: PathBuf,
}

#[derive(Resource, Default)]
struct PendingSourceRequests {
    opens: Vec<SourceOpenRequest>,
    saves: Vec<SaveSourceText>,
}

enum SourceOpenRequest {
    Path(String),
    Asset(String),
    Inline {
        uri: String,
        text: String,
    },
    Twin {
        root: PathBuf,
        relative: PathBuf,
        pinned: bool,
        focus: bool,
    },
}

#[derive(Resource, Default)]
struct PendingSourceReads {
    next_request: u64,
    tasks: Vec<PendingSourceRead>,
}

struct PendingSourceRead {
    tab: EditorTabId,
    request: u64,
    #[cfg(not(target_arch = "wasm32"))]
    task: Task<Result<String, String>>,
    #[cfg(target_arch = "wasm32")]
    result: crossbeam_channel::Receiver<Result<String, String>>,
}

#[derive(Resource, Default)]
struct PendingSourceWrites {
    tasks: Vec<PendingSourceWrite>,
}

struct PendingSourceWrite {
    tab: Option<EditorTabId>,
    path: PathBuf,
    saved_text: String,
    update: bool,
    #[cfg(not(target_arch = "wasm32"))]
    task: Task<Result<(), String>>,
    #[cfg(target_arch = "wasm32")]
    result: crossbeam_channel::Receiver<Result<(), String>>,
}

#[on_command(OpenFile)]
fn on_open_file_for_text(trigger: On<OpenFile>, mut pending: ResMut<PendingSourceRequests>) {
    let path = trigger.event().path.clone();
    // `.usda` remains a supported text view, but its generic OpenFile action
    // belongs to the USD document domain. Source text for USD is requested
    // explicitly through OpenSourceView/OpenTwinSource.
    if is_source_only_text_path(Path::new(&path)) {
        pending.opens.push(SourceOpenRequest::Path(path));
    }
}

#[on_command(OpenSourceView)]
fn on_open_source_view(trigger: On<OpenSourceView>, mut pending: ResMut<PendingSourceRequests>) {
    pending
        .opens
        .push(SourceOpenRequest::Asset(trigger.event().asset_path.clone()));
}

#[on_command(OpenEphemeralSource)]
fn on_open_ephemeral_source(
    trigger: On<OpenEphemeralSource>,
    mut pending: ResMut<PendingSourceRequests>,
) {
    pending.opens.push(SourceOpenRequest::Inline {
        uri: trigger.event().uri.clone(),
        text: trigger.event().text.clone(),
    });
}

#[on_command(OpenTwinSource)]
fn on_open_twin_source(trigger: On<OpenTwinSource>, mut pending: ResMut<PendingSourceRequests>) {
    pending.opens.push(SourceOpenRequest::Twin {
        root: PathBuf::from(&trigger.event().twin_root),
        relative: PathBuf::from(&trigger.event().relative_path),
        pinned: trigger.event().pinned,
        focus: trigger.event().focus.unwrap_or(true),
    });
}

/// Admit a save only for a safe path inside an open Twin; the write itself
/// completes asynchronously and reports a failure to Recent Events.
#[on_command(SaveSourceText)]
fn on_save_source_text(
    trigger: On<SaveSourceText>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    mut pending: ResMut<PendingSourceRequests>,
) -> Result<Ack, Reject> {
    let command = trigger.event();
    let relative = Path::new(&command.relative_path);
    if !safe_relative_path(relative) {
        return Err(Reject::InvalidOp(format!(
            "SaveSourceText path `{}` must be relative inside the Twin",
            command.relative_path
        )));
    }
    let root = Path::new(&command.twin_root);
    let open = workspace.is_some_and(|workspace| {
        workspace
            .twins()
            .any(|(_, twin)| twin.root.as_path() == root)
    });
    if !open {
        return Err(Reject::InvalidOp(format!(
            "SaveSourceText root `{}` is not an open Twin",
            command.twin_root
        )));
    }
    pending.saves.push(command.clone());
    Ok(Ack::default())
}

fn drain_pending_source_requests(world: &mut World) {
    let (opens, saves) = {
        let mut pending = world.resource_mut::<PendingSourceRequests>();
        (
            std::mem::take(&mut pending.opens),
            std::mem::take(&mut pending.saves),
        )
    };

    for request in opens {
        match request {
            SourceOpenRequest::Path(path) if !path.starts_with("mem://") => {
                open_path(world, PathBuf::from(path), None, None, false, true);
            }
            SourceOpenRequest::Path(_) => {}
            SourceOpenRequest::Asset(asset_path) => {
                let asset = {
                    let Some(manifest) =
                        world.get_resource::<lunco_assets_runtime::discovery::AssetManifest>()
                    else {
                        continue;
                    };
                    let Some(roots) =
                        world.get_resource::<lunco_assets_core::twin_source::TwinRoots>()
                    else {
                        continue;
                    };
                    lunco_assets_runtime::discovery::resolve_asset(manifest, roots, &asset_path)
                };
                match asset {
                    Ok(Some(asset)) => {
                        let path = asset.abs_path.clone();
                        open_path(world, path, None, Some(asset), false, true);
                    }
                    Ok(None) => {
                        warn!("[SourceEditor] rejected unregistered asset path: {asset_path}");
                    }
                    Err(error) => {
                        error!(
                            "[SourceEditor] asset registry unavailable for `{asset_path}`: {error}"
                        );
                    }
                }
            }
            SourceOpenRequest::Inline { uri, text } => open_inline(world, uri, text),
            SourceOpenRequest::Twin {
                root,
                relative,
                pinned,
                focus,
            } => {
                let Some((root, relative, path)) = resolve_twin_file(world, &root, &relative)
                else {
                    warn!(
                        "[SourceEditor] rejected path outside an open Twin: {}",
                        relative.display()
                    );
                    continue;
                };
                open_path(
                    world,
                    path,
                    Some(TwinSourceOrigin {
                        twin_root: root,
                        relative_path: relative,
                    }),
                    None,
                    pinned,
                    focus,
                );
            }
        }
    }

    for command in saves {
        start_write(world, command);
    }
}

/// Retire source-editor state owned by a Twin as soon as that Twin closes.
///
/// `EditorTabs` is intentionally workspace-global so a tab can survive a
/// preview replacement. A Twin-backed source tab is different: its root is
/// part of the file identity, so retaining it after `TwinClosed` would leave
/// an old file editable and visible as the current document. Dropping the tab
/// also drops its pending read/write handles, which is the cancellation
/// boundary for the source viewer.
fn close_source_state_on_twin_closed(
    trigger: On<lunco_workspace::TwinClosed>,
    mut tabs: ResMut<EditorTabs<SourceTabState>>,
    mut pending_requests: ResMut<PendingSourceRequests>,
    mut pending_reads: ResMut<PendingSourceReads>,
    mut pending_writes: ResMut<PendingSourceWrites>,
    mut commands: Commands,
) {
    let closed_root = &trigger.event().root;
    let closed_tabs: Vec<EditorTabId> = tabs
        .iter()
        .filter_map(|(id, tab)| source_tab_belongs_to_root(&tab.state, closed_root).then_some(id))
        .collect();

    for tab in &closed_tabs {
        if tabs.close(*tab).is_some() {
            commands.trigger(CloseTab {
                kind: SOURCE_EDITOR_KIND.as_str().to_owned(),
                instance: *tab,
            });
        }
    }

    pending_requests.opens.retain(|request| match request {
        SourceOpenRequest::Twin { root, .. } => root != closed_root,
        SourceOpenRequest::Path(path) => !Path::new(path).starts_with(closed_root),
        _ => true,
    });
    pending_requests
        .saves
        .retain(|save| Path::new(&save.twin_root) != closed_root.as_path());
    pending_reads
        .tasks
        .retain(|read| !closed_tabs.contains(&read.tab));
    pending_writes
        .tasks
        .retain(|write| write.tab.is_none_or(|tab| !closed_tabs.contains(&tab)));
}

fn source_tab_belongs_to_root(state: &SourceTabState, root: &Path) -> bool {
    state
        .origin
        .as_ref()
        .is_some_and(|origin| origin.twin_root.as_path() == root)
        || state.path.starts_with(root)
}

fn open_inline(world: &mut World, uri: String, text: String) {
    let path = PathBuf::from(&uri);
    let existing = world
        .resource::<EditorTabs<SourceTabState>>()
        .find(|state| state.path == path);
    let state = || SourceTabState {
        path: path.clone(),
        asset_uri: None,
        text: text.clone(),
        origin: None,
        dirty: false,
        loading: false,
        saving: false,
        error: None,
        request: 0,
    };
    let tab = existing.unwrap_or_else(|| {
        world
            .resource_mut::<EditorTabs<SourceTabState>>()
            .ensure_preview(|state| state.path == path, state)
            .0
    });
    world.trigger(OpenTab {
        kind: SOURCE_EDITOR_KIND.as_str().to_owned(),
        instance: tab,
    });
}

fn open_path(
    world: &mut World,
    path: PathBuf,
    origin: Option<TwinSourceOrigin>,
    asset: Option<lunco_assets_runtime::discovery::AssetFile>,
    pinned: bool,
    focus: bool,
) {
    let existing = world
        .resource::<EditorTabs<SourceTabState>>()
        .find(|state| state.path == path);
    if let Some(tab) = existing {
        if pinned {
            world.resource_mut::<EditorTabs<SourceTabState>>().pin(tab);
        }
        open_source_tab(world, tab, focus);
        return;
    }

    let state = || SourceTabState {
        path: path.clone(),
        asset_uri: asset
            .as_ref()
            .map(|asset| lunco_assets_core::engine_asset_uri(&asset.source_uri)),
        text: String::new(),
        origin,
        dirty: false,
        loading: true,
        saving: false,
        error: None,
        request: 0,
    };
    let (tab, evicted) = if pinned {
        (
            world
                .resource_mut::<EditorTabs<SourceTabState>>()
                .ensure_pinned(|state| state.path == path, state),
            None,
        )
    } else {
        world
            .resource_mut::<EditorTabs<SourceTabState>>()
            .ensure_preview(|state| state.path == path, state)
    };
    if let Some(evicted) = evicted {
        world
            .resource_mut::<EditorTabs<SourceTabState>>()
            .close(evicted);
        world.trigger(CloseTab {
            kind: SOURCE_EDITOR_KIND.as_str().to_owned(),
            instance: evicted,
        });
    }
    start_read(world, tab, path, asset);
    open_source_tab(world, tab, focus);
}

fn open_source_tab(world: &mut World, tab: EditorTabId, focus: bool) {
    if focus {
        world.trigger(OpenTab {
            kind: SOURCE_EDITOR_KIND.as_str().to_owned(),
            instance: tab,
        });
    } else {
        world.trigger(OpenTabPreserveFocus {
            kind: SOURCE_EDITOR_KIND,
            instance: tab,
            restore: None,
        });
    }
}

fn start_read(
    world: &mut World,
    tab: EditorTabId,
    path: PathBuf,
    asset: Option<lunco_assets_runtime::discovery::AssetFile>,
) {
    let request = {
        let mut reads = world.resource_mut::<PendingSourceReads>();
        reads.next_request = reads.next_request.wrapping_add(1);
        reads.next_request
    };
    if let Some(editor) = world
        .resource_mut::<EditorTabs<SourceTabState>>()
        .get_mut(tab)
    {
        editor.state.request = request;
    }
    let settings = world.resource::<lunco_settings::DownloadSettings>().clone();

    #[cfg(not(target_arch = "wasm32"))]
    let task = AsyncComputeTaskPool::get().spawn(async move {
        if let Some(asset) = asset {
            lunco_assets_runtime::asset_read::read_asset_text(&asset, &settings).await
        } else {
            lunco_storage::read_file_sync(&path)
                .map_err(|error| format!("failed to read {}: {error:?}", path.display()))
                .and_then(|bytes| {
                    String::from_utf8(bytes)
                        .map_err(|error| format!("{}: not UTF-8 ({error})", path.display()))
                })
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    world
        .resource_mut::<PendingSourceReads>()
        .tasks
        .push(PendingSourceRead { tab, request, task });

    #[cfg(target_arch = "wasm32")]
    {
        let (tx, result) = crossbeam_channel::bounded(1);
        wasm_bindgen_futures::spawn_local(async move {
            let read = if let Some(asset) = asset {
                lunco_assets_runtime::asset_read::read_asset_text(&asset, &settings).await
            } else {
                lunco_storage::read_file_sync(&path)
                    .map_err(|error| format!("failed to read {}: {error:?}", path.display()))
                    .and_then(|bytes| {
                        String::from_utf8(bytes)
                            .map_err(|error| format!("{}: not UTF-8 ({error})", path.display()))
                    })
            };
            let _ = tx.send(read);
        });
        world
            .resource_mut::<PendingSourceReads>()
            .tasks
            .push(PendingSourceRead {
                tab,
                request,
                result,
            });
    }
}

fn drain_pending_source_reads(world: &mut World) {
    let tasks = std::mem::take(&mut world.resource_mut::<PendingSourceReads>().tasks);
    let mut pending = Vec::new();
    for mut read in tasks {
        #[cfg(not(target_arch = "wasm32"))]
        let result = block_on(future::poll_once(&mut read.task));
        #[cfg(target_arch = "wasm32")]
        let result = read.result.try_recv().ok();
        let Some(result) = result else {
            pending.push(read);
            continue;
        };
        let mut tabs = world.resource_mut::<EditorTabs<SourceTabState>>();
        let Some(tab) = tabs.get_mut(read.tab) else {
            continue;
        };
        if tab.state.request != read.request {
            continue;
        }
        tab.state.loading = false;
        match result {
            Ok(text) => {
                tab.state.text = text;
                tab.state.error = None;
            }
            Err(error) => {
                warn!("[SourceEditor] {error}");
                tab.state.error = Some(error);
            }
        }
    }
    world.resource_mut::<PendingSourceReads>().tasks = pending;
}

fn start_write(world: &mut World, command: SaveSourceText) {
    let root = PathBuf::from(&command.twin_root);
    let relative = PathBuf::from(&command.relative_path);
    let Some((_, _, path)) = resolve_twin_file(world, &root, &relative) else {
        report_write_failure(
            world,
            format!(
                "{} was not saved: its Twin closed before the write",
                root.join(&relative).display()
            ),
        );
        return;
    };
    // An open tab follows the write; without one the file is still written.
    let tab = world
        .resource::<EditorTabs<SourceTabState>>()
        .find(|state| state.path == path);
    let bytes = command.text.clone().into_bytes();
    #[cfg(not(target_arch = "wasm32"))]
    let task = {
        let path = path.clone();
        AsyncComputeTaskPool::get().spawn(async move {
            lunco_storage::write_file_sync(&path, &bytes)
                .map_err(|error| format!("failed to save {}: {error:?}", path.display()))
        })
    };
    #[cfg(not(target_arch = "wasm32"))]
    world
        .resource_mut::<PendingSourceWrites>()
        .tasks
        .push(PendingSourceWrite {
            tab,
            path,
            saved_text: command.text,
            update: command.update,
            task,
        });
    #[cfg(target_arch = "wasm32")]
    {
        let (tx, result) = crossbeam_channel::bounded(1);
        let path_for_task = path.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let saved = lunco_storage::write_file_sync(&path_for_task, &bytes)
                .map_err(|error| format!("failed to save {}: {error:?}", path_for_task.display()));
            let _ = tx.send(saved);
        });
        world
            .resource_mut::<PendingSourceWrites>()
            .tasks
            .push(PendingSourceWrite {
                tab,
                path,
                saved_text: command.text,
                update: command.update,
                result,
            });
    }
}

fn drain_pending_source_writes(world: &mut World) {
    let tasks = std::mem::take(&mut world.resource_mut::<PendingSourceWrites>().tasks);
    let mut pending = Vec::new();
    for mut write in tasks {
        #[cfg(not(target_arch = "wasm32"))]
        let result = block_on(future::poll_once(&mut write.task));
        #[cfg(target_arch = "wasm32")]
        let result = write.result.try_recv().ok();
        let Some(result) = result else {
            pending.push(write);
            continue;
        };
        let succeeded = result.is_ok();
        if let (Err(error), None) = (&result, write.tab) {
            report_write_failure(world, error.clone());
        }
        if let Some(tab) = write.tab.and_then(|tab| {
            world
                .resource_mut::<EditorTabs<SourceTabState>>()
                .into_inner()
                .get_mut(tab)
        }) {
            tab.state.saving = false;
            match result {
                Ok(()) => {
                    if tab.state.text == write.saved_text {
                        tab.state.dirty = false;
                    }
                    tab.state.error = None;
                }
                Err(error) => tab.state.error = Some(error),
            }
        }
        if succeeded && write.update {
            world.trigger(OpenFile {
                path: write.path.to_string_lossy().into_owned(),
            });
        }
    }
    world.resource_mut::<PendingSourceWrites>().tasks = pending;
}

/// Claim close requests for source-editor instances and leave every other
/// editor family's request in the shared workbench queue.
fn drain_source_tab_closes(world: &mut World) {
    let requested = world.resource_mut::<PendingTabCloses>().drain();
    let mut unclaimed = Vec::new();
    for tab in requested {
        let TabId::Instance { kind, instance } = tab else {
            unclaimed.push(tab);
            continue;
        };
        if kind != SOURCE_EDITOR_KIND {
            unclaimed.push(tab);
            continue;
        }
        let dirty = world
            .resource::<EditorTabs<SourceTabState>>()
            .get(instance)
            .is_some_and(|tab| tab.state.dirty);
        if dirty {
            if let Some(tab) = world
                .resource_mut::<EditorTabs<SourceTabState>>()
                .get_mut(instance)
            {
                tab.state.error = Some("Save the file before closing this tab.".into());
            }
            continue;
        }
        world
            .resource_mut::<EditorTabs<SourceTabState>>()
            .close(instance);
        world.trigger(CloseTab {
            kind: kind.as_str().to_owned(),
            instance,
        });
    }
    let mut pending = world.resource_mut::<PendingTabCloses>();
    for tab in unclaimed {
        pending.push(tab);
    }
}

/// A failed save with no tab to show it is a Recent Events error.
fn report_write_failure(world: &mut World, message: String) {
    warn!("[SourceEditor] {message}");
    if let Some(mut bus) = world.get_resource_mut::<lunco_status_core::status_bus::StatusBus>() {
        bus.push(
            "source-editor",
            lunco_status_core::status_bus::StatusLevel::Error,
            message,
        );
    }
}

fn safe_relative_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn resolve_twin_file(
    world: &World,
    requested_root: &Path,
    relative: &Path,
) -> Option<(PathBuf, PathBuf, PathBuf)> {
    if !safe_relative_path(relative) {
        return None;
    }
    let root = world
        .get_resource::<lunco_workspace::WorkspaceResource>()?
        .twins()
        .map(|(_, twin)| &twin.root)
        .find(|root| root.as_path() == requested_root)?
        .clone();
    Some((root.clone(), relative.to_path_buf(), root.join(relative)))
}

// Keep all typed source commands on the same registration path so API/Rhai
// discovery and the in-process observers cannot drift apart.
register_commands!(
    on_open_file_for_text,
    on_open_source_view,
    on_open_ephemeral_source,
    on_open_twin_source,
    on_save_source_text
);

/// Registers the generic source editor and its shared source-view commands.
///
/// This is a production capability rather than a shell module: any Workbench
/// host that provides the shared tab and workspace resources can install it.
pub struct TextEditorPlugin;

impl Plugin for TextEditorPlugin {
    fn build(&self, app: &mut App) {
        register_all_commands(app);
        app.init_resource::<EditorTabs<SourceTabState>>()
            .init_resource::<PendingTabCloses>()
            .init_resource::<PendingSourceRequests>()
            .init_resource::<PendingSourceReads>()
            .init_resource::<PendingSourceWrites>()
            .add_observer(close_source_state_on_twin_closed)
            .add_systems(
                Update,
                (
                    drain_pending_source_requests,
                    drain_pending_source_reads,
                    drain_pending_source_writes,
                    drain_source_tab_closes,
                )
                    .chain(),
            );
        app.register_instance_panel(SourceEditorPanel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twin_relative_paths_cannot_escape_the_root() {
        assert!(safe_relative_path(Path::new("models/rover.mo")));
        assert!(!safe_relative_path(Path::new("../outside.mo")));
        assert!(!safe_relative_path(Path::new("/absolute.mo")));
        assert!(!safe_relative_path(Path::new("")));
    }

    #[test]
    fn source_editor_is_a_center_instance_panel() {
        let panel = SourceEditorPanel;
        assert_eq!(panel.kind(), SOURCE_EDITOR_KIND);
        assert_eq!(panel.default_slot(), PanelSlot::Center);
    }

    #[test]
    fn rhai_and_wgsl_open_files_use_the_shared_text_viewer() {
        assert!(is_source_only_text_path(Path::new(
            "scripts/teleop_policy.rhai"
        )));
        assert!(is_source_only_text_path(Path::new(
            "shaders/terrain_layered.wesl"
        )));
        assert!(!is_source_only_text_path(Path::new("textures/ortho.png")));
    }

    #[test]
    fn lifecycle_retirement_covers_path_and_explicit_origin() {
        let state = SourceTabState {
            path: PathBuf::from("/tmp/alpha/scripts/entry.rhai"),
            asset_uri: None,
            text: String::new(),
            origin: Some(TwinSourceOrigin {
                twin_root: PathBuf::from("/tmp/alpha"),
                relative_path: PathBuf::from("scripts/entry.rhai"),
            }),
            dirty: false,
            loading: false,
            saving: false,
            error: None,
            request: 0,
        };
        let path_opened = SourceTabState {
            origin: None,
            ..state.clone()
        };

        assert!(source_tab_belongs_to_root(&state, Path::new("/tmp/alpha")));
        assert!(!source_tab_belongs_to_root(&state, Path::new("/tmp/beta")));
        assert!(source_tab_belongs_to_root(
            &path_opened,
            Path::new("/tmp/alpha")
        ));
        assert!(!source_tab_belongs_to_root(
            &path_opened,
            Path::new("/tmp/beta")
        ));
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .init_resource::<EditorTabs<SourceTabState>>()
            .init_resource::<PendingSourceRequests>()
            .init_resource::<PendingSourceReads>()
            .init_resource::<PendingSourceWrites>()
            .add_observer(close_source_state_on_twin_closed);
        let tab = app
            .world_mut()
            .resource_mut::<EditorTabs<SourceTabState>>()
            .ensure_pinned(|_| false, || path_opened.clone());
        app.world_mut()
            .resource_mut::<PendingSourceRequests>()
            .opens
            .extend([
                SourceOpenRequest::Path("/tmp/alpha/scripts/queued.rhai".into()),
                SourceOpenRequest::Path("/tmp/beta/scripts/queued.rhai".into()),
            ]);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let task = bevy::tasks::AsyncComputeTaskPool::get()
                .spawn(async { std::future::pending::<Result<String, String>>().await });
            app.world_mut()
                .resource_mut::<PendingSourceReads>()
                .tasks
                .push(PendingSourceRead {
                    tab,
                    request: 1,
                    task,
                });
        }
        app.world_mut().trigger(lunco_workspace::TwinClosed {
            twin: lunco_workspace::TwinId::new(1),
            root: "/tmp/alpha".into(),
            was_active: true,
        });
        app.world_mut().flush();
        assert!(
            app.world()
                .resource::<EditorTabs<SourceTabState>>()
                .get(tab)
                .is_none()
        );
        assert!(
            app.world()
                .resource::<PendingSourceReads>()
                .tasks
                .is_empty()
        );
        assert_eq!(
            app.world().resource::<PendingSourceRequests>().opens.len(),
            1
        );
    }
}
