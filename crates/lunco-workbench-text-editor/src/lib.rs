//! Domain-neutral text editor for files that do not have a richer editor.
//!
//! A file is a tab of the instance panel `source_editor`; the page inside it is
//! `assets/ui/source_editor.html`, and each tab has a text of its own.

use std::path::{Component, Path, PathBuf};

use bevy::prelude::*;
use bevy::tasks::{AsyncComputeTaskPool, Task, block_on, futures_lite::future};
use egui;
use lunco_command_contracts::{Ack, Reject};
use lunco_core::{on_command, register_commands};
use lunco_doc_bevy::OpenFile;
use lunco_exposure_core::EngineExposures;
use lunco_ui::{CodeOptions, RuntimeUiCodeText, RuntimeUiCodeTexts, tab_page};

use lunco_workbench_core::app_close::{AppCloseBlocker, AppCloseGuards};
use lunco_workbench_core::commands::{CloseTab, OpenTab, OpenTabPreserveFocus};
use lunco_workbench_core::source::{
    OpenEphemeralSource, OpenSourceView, OpenTwinSource, SaveSourceText, UnsavedSources,
    is_source_only_text_path,
};
use lunco_workbench_core::tabs::{EditorTabId, EditorTabs, PendingTabCloses};
use lunco_workbench_core::{
    InstancePanel, PanelCtx, PanelId, PanelSlot, TabId, WorkbenchPanelAppExt,
};

/// Panel kind, surface id, exposure namespace and start of the names of its texts.
const SOURCE_EDITOR: &str = "source_editor";
const SOURCE_EDITOR_KIND: PanelId = PanelId(SOURCE_EDITOR);

fn text_name(tab: EditorTabId) -> String {
    format!("{SOURCE_EDITOR}.{tab}")
}

/// Write the text of a source tab to its file inside the Twin.
#[lunco_core::Command(default, window)]
pub struct SaveSourceTab {
    /// The tab; 0 for the one that is shown.
    pub tab: u64,
    /// Load the file again after it is written.
    pub update: bool,
}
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

    fn shows_retained_body(&self, _world: &World, _instance: u64) -> bool {
        true
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx, instance: u64) {
        let known = ctx
            .resource::<EditorTabs<SourceTabState>>()
            .is_some_and(|tabs| tabs.get(instance).is_some());
        if !known {
            ui.label("This editor tab is no longer available.");
            return;
        }
        let backdrop = tab_page::reserve_backdrop(ui);
        let body = ui.clip_rect();
        let worked_in = ui.input(|input| {
            let at = input.pointer.interact_pos();
            input.pointer.any_pressed() && at.is_some_and(|at| body.contains(at))
        });
        tab_page::leave_room(ui, ctx, SOURCE_EDITOR, instance, worked_in, backdrop);
    }
}

/// Keep the texts of the tabs and note what was typed.
fn sync_texts(mut tabs: ResMut<EditorTabs<SourceTabState>>, mut texts: ResMut<RuntimeUiCodeTexts>) {
    let open: Vec<String> = tabs.iter().map(|(tab, _)| text_name(tab)).collect();
    texts.retain(|name| {
        let ours = name.strip_prefix(SOURCE_EDITOR);
        !ours.is_some_and(|rest| rest.starts_with('.')) || open.iter().any(|open| open == name)
    });
    let mut typed = Vec::new();
    for (tab, editor) in tabs.iter() {
        let name = text_name(tab);
        match texts.get(&name) {
            Some(text) if text.revision() != editor.state.revision => {
                typed.push((tab, text.revision(), text.text() != editor.state.saved));
            }
            Some(_) => {}
            None if editor.state.loading => {}
            None => {
                let options = CodeOptions {
                    read_only: editor.state.origin.is_none(),
                    ..default()
                };
                let text = RuntimeUiCodeText::new(&editor.state.saved, options);
                typed.push((tab, text.revision(), false));
                texts.open(&name, text);
            }
        }
    }
    for (tab, revision, dirty) in typed {
        if let Some(editor) = tabs.get_mut(tab) {
            editor.state.revision = revision;
            editor.state.dirty = dirty;
        }
    }
}

/// Put the caret of each tab on the line it was opened at.
fn go_to_lines(
    mut tabs: ResMut<EditorTabs<SourceTabState>>,
    mut texts: ResMut<RuntimeUiCodeTexts>,
) {
    let asked: Vec<(EditorTabId, u32)> = tabs
        .iter()
        .filter_map(|(tab, editor)| Some((tab, editor.state.line?)))
        .collect();
    for (tab, line) in asked {
        let Some(text) = texts.get_mut(&text_name(tab)) else {
            continue;
        };
        let place = text.place(line, 1);
        text.select(place, place);
        text.request_focus();
        if let Some(editor) = tabs.get_mut(tab) {
            editor.state.line = None;
        }
    }
}

/// Tell others which files have changes that were not saved.
fn note_unsaved(tabs: Res<EditorTabs<SourceTabState>>, mut unsaved: ResMut<UnsavedSources>) {
    let changed = tabs.iter().filter(|(_, tab)| tab.state.dirty);
    let paths = changed.map(|(_, tab)| tab.state.path.clone()).collect();
    unsaved.set_if_neq(UnsavedSources(paths));
}

/// Leaving the application would lose what was typed and not saved.
fn close_guard(world: &World) -> Option<AppCloseBlocker> {
    let path = world.resource::<UnsavedSources>().0.first()?;
    Some(AppCloseBlocker {
        message: format!(
            "{} has changes that are not saved. Save the file before closing.",
            path.display()
        ),
        reveal: |world| {
            let tabs = world.resource::<EditorTabs<SourceTabState>>();
            let unsaved = tabs.iter().find(|(_, tab)| tab.state.dirty);
            if let Some((tab, _)) = unsaved {
                open_source_tab(world, tab, true);
            }
        },
    })
}

/// Say which file the page shows and what can be done with it.
fn publish_source(world: &mut World) {
    let Some(shown) = tab_page::shown(world, SOURCE_EDITOR) else {
        return;
    };
    let tabs = world.resource::<EditorTabs<SourceTabState>>();
    let Some(source) = tabs.get(shown).map(|tab| tab.state.clone()) else {
        return;
    };
    let relative = source.origin.as_ref().and_then(|origin| {
        let path = source.path.strip_prefix(&origin.twin_root).ok()?;
        Some(path.display().to_string())
    });
    let (state, message) = match &source.error {
        _ if source.loading => ("loading", "Loading…"),
        _ if source.saving => ("saving", "Saving…"),
        Some(error) => ("failed", error.as_str()),
        None => ("ready", ""),
    };
    let editable = source.origin.is_some();
    // The text is there once its file is read.
    let mut text = text_name(shown);
    if world.resource::<RuntimeUiCodeTexts>().get(&text).is_none() {
        text.clear();
    }
    let mut exposures = world.resource_mut::<EngineExposures>();
    exposures.retain_across_scenes(SOURCE_EDITOR);
    let mut surface = exposures.writer(SOURCE_EDITOR);
    surface.property("tab", shown.to_string());
    surface.property("text", text);
    let path = relative.unwrap_or_else(|| source.path.display().to_string());
    surface.property("path", path);
    surface.property("state", state);
    surface.property("message", message);
    surface.property("read_only", !editable);
    surface.property("can_save", editable && !source.loading && !source.saving);
    surface.visible(true);
}

#[on_command(SaveSourceTab)]
fn on_save_source_tab(
    trigger: On<SaveSourceTab>,
    exposures: Res<EngineExposures>,
    texts: Res<RuntimeUiCodeTexts>,
    mut tabs: ResMut<EditorTabs<SourceTabState>>,
    mut commands: Commands,
) -> Result<Ack, Reject> {
    let refuse = |reason: &str| Reject::InvalidOp(reason.to_owned());
    let tab = match trigger.event().tab {
        0 => {
            let surface = exposures.surfaces.get(SOURCE_EDITOR);
            let surface = surface.filter(|surface| surface.visible);
            let tab = surface.and_then(|surface| surface.properties.get("tab"));
            let tab = tab.and_then(|tab| tab.render().parse().ok());
            tab.ok_or_else(|| refuse("no source tab is shown"))?
        }
        tab => tab,
    };
    let source = &mut tabs
        .get_mut(tab)
        .ok_or_else(|| Reject::InvalidOp(format!("there is no source tab {tab}")))?
        .state;
    let origin = source
        .origin
        .as_ref()
        .ok_or_else(|| refuse("the file is read-only"))?;
    if source.loading || source.saving {
        return Err(refuse("the file is still being read or written"));
    }
    let text = texts
        .get(&text_name(tab))
        .ok_or_else(|| refuse("the file has no text"))?;
    source.saving = true;
    commands.trigger(SaveSourceText {
        twin_root: origin.twin_root.to_string_lossy().into_owned(),
        relative_path: origin.relative_path.to_string_lossy().into_owned(),
        text: text.text(),
        update: trigger.event().update,
    });
    Ok(Ack::default())
}

#[derive(Debug, Clone)]
struct SourceTabState {
    path: PathBuf,
    asset_uri: Option<String>,
    /// What the file holds.
    saved: String,
    /// Revision of the text that was looked at last.
    revision: u64,
    origin: Option<TwinSourceOrigin>,
    dirty: bool,
    loading: bool,
    saving: bool,
    error: Option<String>,
    request: u64,
    /// The line to go to as soon as there is text, counted from 1.
    line: Option<u32>,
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
        line: Option<u32>,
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
        line: trigger.event().line,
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
                line,
            } => {
                let Some((root, relative, path)) = resolve_twin_file(world, &root, &relative)
                else {
                    warn!(
                        "[SourceEditor] rejected path outside an open Twin: {}",
                        relative.display()
                    );
                    continue;
                };
                let tab = open_path(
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
                let mut tabs = world.resource_mut::<EditorTabs<SourceTabState>>();
                if let Some(tab) = tabs.get_mut(tab)
                    && line.is_some()
                {
                    tab.state.line = line;
                }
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
        saved: text.clone(),
        revision: 0,
        origin: None,
        dirty: false,
        loading: false,
        saving: false,
        error: None,
        request: 0,
        line: None,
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
) -> EditorTabId {
    let existing = world
        .resource::<EditorTabs<SourceTabState>>()
        .find(|state| state.path == path);
    if let Some(tab) = existing {
        if pinned {
            world.resource_mut::<EditorTabs<SourceTabState>>().pin(tab);
        }
        open_source_tab(world, tab, focus);
        return tab;
    }

    let state = || SourceTabState {
        path: path.clone(),
        asset_uri: asset
            .as_ref()
            .map(|asset| lunco_assets_core::engine_asset_uri(&asset.source_uri)),
        saved: String::new(),
        revision: 0,
        origin,
        dirty: false,
        loading: true,
        saving: false,
        error: None,
        request: 0,
        line: None,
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
    tab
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
                tab.state.saved = text;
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
        let texts = world.resource::<RuntimeUiCodeTexts>();
        let typed = write.tab.and_then(|tab| texts.get(&text_name(tab)));
        let typed = typed.map(RuntimeUiCodeText::text);
        if let Some(tab) = write.tab.and_then(|tab| {
            world
                .resource_mut::<EditorTabs<SourceTabState>>()
                .into_inner()
                .get_mut(tab)
        }) {
            tab.state.saving = false;
            match result {
                Ok(()) => {
                    tab.state.saved = write.saved_text;
                    // Typing went on while the file was written.
                    tab.state.dirty = typed.is_some_and(|typed| typed != tab.state.saved);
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
    on_save_source_text,
    on_save_source_tab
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
            .init_resource::<UnsavedSources>()
            .init_resource::<AppCloseGuards>()
            .add_observer(close_source_state_on_twin_closed)
            .add_systems(
                Update,
                (
                    drain_pending_source_requests,
                    drain_pending_source_reads,
                    drain_pending_source_writes,
                    drain_source_tab_closes,
                    sync_texts,
                    go_to_lines,
                    note_unsaved,
                    publish_source,
                )
                    .chain(),
            );
        app.world_mut()
            .resource_mut::<AppCloseGuards>()
            .register("source-editor", close_guard);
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
            saved: String::new(),
            revision: 0,
            origin: Some(TwinSourceOrigin {
                twin_root: PathBuf::from("/tmp/alpha"),
                relative_path: PathBuf::from("scripts/entry.rhai"),
            }),
            dirty: false,
            loading: false,
            saving: false,
            error: None,
            request: 0,
            line: None,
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
