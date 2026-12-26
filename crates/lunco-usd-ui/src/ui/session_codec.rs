//! USD side of workbench document hot-exit (VSCode-style session restore).
//!
//! Open USD documents and their primary preview tabs are stored in the
//! Twin-local `.lunco/workspace.json`. Dirty buffers restore from that snapshot;
//! clean file-backed buffers refresh from disk during background preparation,
//! and a clean document whose file is gone leaves the session.
//!
//! The World that owns the documents recreates them: [`RestoreUsdDocument`]
//! carries the saved buffer under an identity reserved here, and the saved
//! previews open when [`UsdDocumentRestored`] names the open document.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use bevy::prelude::*;
use lunco_doc::{DocumentId, DocumentOrigin};
use lunco_doc_bevy::DocumentRegistry;
use lunco_usd_core::commands::{RestoreUsdDocument, UsdDocumentRestored};
use lunco_usd_document::document::{LayerId, UsdDocument};
use lunco_usd_viewport_core::{
    CloseUsdPreview, OpenUsdPreview, OpenUsdPreviewView, USD_PREVIEW_VIEW_PANEL_KIND, UsdPreviewId,
    UsdPreviewViewId, UsdPreviewViewSettings, UsdViewportState,
};
use lunco_workbench_core::commands::CloseTab;
use lunco_workbench_state::{
    DocumentSessionCodec, DocumentSnapshot, PreparedDocumentSnapshot, finalize_revision,
    revision_term,
};
use lunco_workspace::restored::{RestoredOrigin, RestoredOwner};
use lunco_workspace::{DocumentRuntimeOwner, TwinClosed, WorkspaceResource};

const KIND: &str = "usd";
const USD_VIEW_STATE_VERSION: u64 = 1;

/// Per-domain hot-exit codec for USD documents.
pub struct UsdSessionCodec;

#[derive(Resource, Default)]
struct UsdSessionRestoreRemaps(HashMap<u64, Vec<(u64, u64)>>);

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedUsdPreviewView {
    id: u64,
    settings: UsdPreviewViewSettings,
}

/// Saved previews of one document, under view identities already reserved.
struct SavedPreviews {
    edit_target: LayerId,
    /// The primary view first. Empty when the last view was closed.
    views: Vec<UsdPreviewViewId>,
}

/// A saved document sent for restoration and not answered yet.
struct PendingRestore {
    /// The owner of the state file that holds the document.
    owner: DocumentRuntimeOwner,
    /// The previews to open once the document is open.
    previews: Vec<SavedPreviews>,
}

/// Saved documents sent for restoration.
#[derive(Resource, Default)]
struct UsdSessionRestores {
    pending: HashMap<DocumentId, PendingRestore>,
    /// The owners of the documents that could not be opened.
    rejected: Vec<DocumentRuntimeOwner>,
}

/// Register the observers that finish a restore.
pub(super) fn register(app: &mut App) {
    app.init_resource::<UsdSessionRestores>()
        .add_observer(on_usd_document_restored)
        .add_observer(retire_restores_on_twin_closed);
}

fn retire_restores_on_twin_closed(
    trigger: On<TwinClosed>,
    mut restores: ResMut<UsdSessionRestores>,
) {
    let closed = DocumentRuntimeOwner::LocalTwin(trigger.event().twin);
    restores
        .pending
        .retain(|_, pending| pending.owner != closed);
    restores.rejected.retain(|owner| *owner != closed);
}

fn on_usd_document_restored(trigger: On<UsdDocumentRestored>, mut commands: Commands) {
    let UsdDocumentRestored { requested, result } = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        let mut restores = world.resource_mut::<UsdSessionRestores>();
        let Some(PendingRestore { owner, previews }) = restores.pending.remove(&requested) else {
            return;
        };
        if result.is_err() {
            restores.rejected.push(owner);
        }
        match result {
            Ok(doc) => {
                for preview in previews {
                    open_saved_previews(world, doc, preview);
                }
            }
            Err(message) => {
                for view in previews.into_iter().flat_map(|preview| preview.views) {
                    if let Some(mut viewport) = world.get_resource_mut::<UsdViewportState>() {
                        viewport.take_restore_settings(view);
                    }
                    world.trigger(CloseTab {
                        kind: USD_PREVIEW_VIEW_PANEL_KIND.to_owned(),
                        instance: view.0,
                    });
                }
                report_restore_failure(world, message);
            }
        }
    });
}

fn report_restore_failure(world: &mut World, message: String) {
    warn!("[UsdSession] {message}");
    world.trigger(lunco_core::RuntimeError {
        name: "usd-session-restore-failed".into(),
        message,
    });
}

/// Send `snapshot` to the World that owns the documents, for the reserved or
/// open identity `doc`.
fn send_restore(
    world: &mut World,
    doc: DocumentId,
    snapshot: &DocumentSnapshot,
    owner: &DocumentRuntimeOwner,
) -> Option<u64> {
    let (Some(origin), Some(restored_owner)) = (
        RestoredOrigin::of(&snapshot.origin),
        RestoredOwner::of(owner),
    ) else {
        report_restore_failure(
            world,
            format!(
                "Session document `{}` has a non-UTF-8 path or a replicated owner and is not restored",
                snapshot.title
            ),
        );
        return None;
    };
    world
        .get_resource_or_init::<UsdSessionRestores>()
        .pending
        .entry(doc)
        .or_insert_with(|| PendingRestore {
            owner: owner.clone(),
            previews: Vec::new(),
        });
    world.commands().trigger(RestoreUsdDocument {
        doc,
        source: snapshot.source.clone(),
        origin,
        owner: restored_owner,
        dirty: snapshot.dirty,
    });
    Some(doc.raw())
}

/// Open the saved previews of the open document `doc`.
fn open_saved_previews(world: &mut World, doc: DocumentId, saved: SavedPreviews) {
    let Some(mut viewport) = world.get_resource_mut::<UsdViewportState>() else {
        return;
    };
    let Some(primary) = saved.views.first().copied() else {
        viewport.suppress_auto_preview_for(doc);
        viewport.mark_preview_closed(doc);
        if let Some(preview) = viewport.preview_for_document(doc) {
            world.trigger(CloseUsdPreview { preview });
        }
        return;
    };
    let preview = viewport
        .preview_for_document(doc)
        .unwrap_or_else(|| UsdPreviewId::for_document(doc));
    // A preview that opened meanwhile keeps its primary view, and every saved
    // view joins it.
    let joins = viewport
        .session(preview)
        .is_some_and(|session| session.primary_view() != primary);
    if !joins {
        viewport.queue_restore_primary_view(preview, primary);
    }
    world.trigger(OpenUsdPreview {
        preview,
        doc_id: doc,
        edit_target: saved.edit_target,
    });
    for view in saved.views.into_iter().skip(usize::from(!joins)) {
        world.trigger(OpenUsdPreviewView { preview, view });
    }
}

impl DocumentSessionCodec for UsdSessionCodec {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn revision(&self, world: &World) -> u64 {
        let Some(reg) = world.get_resource::<DocumentRegistry<UsdDocument>>() else {
            return 0;
        };
        let mut acc = 0u64;
        let mut count = 0u64;
        for id in reg.ids() {
            if let Some(host) = reg.host(id) {
                let generation = host
                    .generation()
                    .wrapping_mul(2)
                    .wrapping_add(u64::from(host.document().is_dirty()));
                acc ^= revision_term(id.raw(), generation);
                count += 1;
            }
        }
        if let Some(viewport) = world.get_resource::<UsdViewportState>() {
            for session in viewport.sessions() {
                let edit_target_hash = session
                    .edit_target()
                    .as_str()
                    .bytes()
                    .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
                        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
                    });
                acc ^= revision_term(session.id().0, edit_target_hash);
                count += 1;
            }
            for view in viewport.views() {
                let settings = UsdPreviewViewSettings::capture(view);
                let quantize = |value: f32| (value * 64.0) as i64 as u64;
                let mut view_revision = quantize(settings.yaw)
                    ^ quantize(settings.pitch).rotate_left(7)
                    ^ quantize(settings.distance).rotate_left(13)
                    ^ quantize(settings.target[0]).rotate_left(19)
                    ^ quantize(settings.target[1]).rotate_left(29)
                    ^ quantize(settings.target[2]).rotate_left(37)
                    ^ quantize(settings.orthographic_scale).rotate_left(43)
                    ^ (settings.projection as u64).rotate_left(3)
                    ^ (settings.mode as u64).rotate_left(11)
                    ^ (settings.text_layer as u64).rotate_left(23)
                    ^ u64::from(settings.auto_frame).rotate_left(31);
                view_revision ^= view.preview().0.rotate_left(47);
                acc ^= revision_term(view.id().0, view_revision);
                count += 1;
            }
        }
        finalize_revision(acc, count)
    }

    fn capture(&self, world: &mut World) -> Vec<(u64, DocumentSnapshot)> {
        let Some(reg) = world.get_resource::<DocumentRegistry<UsdDocument>>() else {
            return Vec::new();
        };
        let viewport = world.get_resource::<UsdViewportState>();
        reg.ids()
            .collect::<Vec<_>>()
            .into_iter()
            .filter_map(|id| {
                reg.host(id).and_then(|host| {
                    let doc = host.document();
                    let source = match doc.source() {
                        Ok(source) => source,
                        Err(error) => {
                            bevy::log::error!("USD session snapshot failed: {error}");
                            return None;
                        }
                    };
                    let origin = doc.origin().clone();
                    let session = viewport.and_then(|viewport| {
                        viewport
                            .preview_for_document(id)
                            .and_then(|preview| viewport.session(preview))
                    });
                    let mut saved_views = session.map_or_else(Vec::new, |session| {
                        let mut views = viewport
                            .into_iter()
                            .flat_map(|viewport| viewport.views())
                            .filter(|view| view.preview() == session.id())
                            .map(|view| SavedUsdPreviewView {
                                id: view.id().0,
                                settings: UsdPreviewViewSettings::capture(view),
                            })
                            .collect::<Vec<_>>();
                        if !views.iter().any(|view| view.id == session.primary_view().0) {
                            views.push(SavedUsdPreviewView {
                                id: session.primary_view().0,
                                settings: UsdPreviewViewSettings::default(),
                            });
                        }
                        views
                    });
                    if let Some(session) = session {
                        saved_views.sort_unstable_by_key(|view| {
                            (view.id != session.primary_view().0, view.id)
                        });
                    }
                    Some((
                        id.raw(),
                        DocumentSnapshot {
                            kind: KIND.to_string(),
                            title: origin.display_name(),
                            source,
                            dirty: doc.is_dirty(),
                            origin,
                            id: id.raw(),
                            tab_instance: session
                                .map(|session| session.primary_view().0)
                                .unwrap_or(0),
                            view_state: session.map_or_else(
                                || {
                                    if viewport.is_some_and(|viewport| {
                                        viewport.preview_was_explicitly_closed(id)
                                    }) {
                                        serde_json::json!({
                                            "version": USD_VIEW_STATE_VERSION,
                                            "views": []
                                        })
                                    } else {
                                        serde_json::Value::Null
                                    }
                                },
                                |session| {
                                    serde_json::json!({
                                        "version": USD_VIEW_STATE_VERSION,
                                        "edit_target": session.edit_target().as_str(),
                                        "views": saved_views,
                                    })
                                },
                            ),
                        },
                    ))
                })
            })
            .collect()
    }

    fn prepare_restore(
        &self,
        world: &World,
        snapshot: DocumentSnapshot,
    ) -> Pin<Box<dyn Future<Output = PreparedDocumentSnapshot> + Send>> {
        let is_client = matches!(
            world.get_resource::<lunco_core_session::NetworkRole>(),
            Some(lunco_core_session::NetworkRole::Client)
        );
        let file_path = match &snapshot.origin {
            DocumentOrigin::File { path, .. } => Some(path.clone()),
            DocumentOrigin::Untitled { .. } | DocumentOrigin::Bundled { .. } => None,
        };
        Box::pin(async move {
            if is_client || snapshot.dirty {
                return PreparedDocumentSnapshot::new(snapshot);
            }
            let Some(path) = file_path else {
                return PreparedDocumentSnapshot::new(snapshot);
            };
            let bytes = match lunco_storage::read_file_sync(&path) {
                Err(lunco_storage::StorageError::NotFound) => {
                    return PreparedDocumentSnapshot::skipped(format!(
                        "{} no longer exists and had no unsaved edits; not reopening it",
                        path.display()
                    ));
                }
                read => read.map_err(|error| error.to_string()),
            };
            match bytes
                .and_then(|bytes| {
                    lunco_usd_document::document::PreparedUsdSource::from_bytes(bytes)
                })
                .and_then(|prepared| {
                    <UsdDocument as lunco_doc::PreparedFileBacked>::with_prepared_origin(
                        lunco_doc::DocumentId::new(snapshot.id),
                        prepared,
                        snapshot.origin.clone(),
                    )
                    .source()
                    .map_err(|error| error.to_string())
                }) {
                Ok(source) => {
                    let mut snapshot = snapshot;
                    snapshot.source = source;
                    PreparedDocumentSnapshot::new(snapshot)
                }
                Err(error) => {
                    let mut snapshot = snapshot;
                    snapshot.dirty = true;
                    PreparedDocumentSnapshot::with_warning(
                        snapshot,
                        format!(
                            "could not refresh clean USD session source {} from disk ({error}); preserving its saved buffer as dirty",
                            path.display()
                        ),
                    )
                }
            }
        })
    }

    fn restore(
        &self,
        world: &mut World,
        snapshot: &DocumentSnapshot,
        owner: &DocumentRuntimeOwner,
    ) -> Option<u64> {
        let doc = world
            .get_resource::<DocumentRegistry<UsdDocument>>()?
            .reserve_id();
        send_restore(world, doc, snapshot, owner)
    }

    fn restore_existing(
        &self,
        world: &mut World,
        snapshot: &DocumentSnapshot,
        live_id: u64,
        owner: &DocumentRuntimeOwner,
    ) -> Option<u64> {
        // A live unsaved buffer is newer than the saved one. A clean buffer
        // takes the saved unsaved work, whether the scene loader or this
        // restore reached the file first.
        let doc = DocumentId::new(live_id);
        let live_dirty = world
            .get_resource::<DocumentRegistry<UsdDocument>>()
            .and_then(|registry| registry.host(doc))
            .is_some_and(|host| host.document().is_dirty());
        if live_dirty || !snapshot.dirty || !matches!(snapshot.origin, DocumentOrigin::File { .. })
        {
            return Some(live_id);
        }
        send_restore(world, doc, snapshot, owner)
    }

    fn holds_unrestored(&self, world: &World) -> bool {
        let active = world
            .get_resource::<WorkspaceResource>()
            .and_then(|workspace| workspace.active_twin)
            .map_or(
                DocumentRuntimeOwner::Application,
                DocumentRuntimeOwner::LocalTwin,
            );
        world
            .get_resource::<UsdSessionRestores>()
            .is_some_and(|restores| {
                restores.rejected.contains(&active)
                    || restores
                        .pending
                        .values()
                        .any(|pending| pending.owner == active)
            })
    }

    fn apply_view_state(&self, world: &mut World, live_id: u64, snapshot: &DocumentSnapshot) {
        if world.get_resource::<UsdViewportState>().is_none() {
            return;
        }
        let doc = DocumentId::new(live_id);
        let restoring = world
            .get_resource::<UsdSessionRestores>()
            .is_some_and(|restores| restores.pending.contains_key(&doc));
        if !restoring
            && !world
                .get_resource::<DocumentRegistry<UsdDocument>>()
                .is_some_and(|registry| registry.contains(doc))
        {
            // The owner refused it.
            return;
        }
        let edit_target = snapshot
            .view_state
            .get("edit_target")
            .and_then(serde_json::Value::as_str)
            .map(LayerId::new)
            .unwrap_or_else(LayerId::root);
        let mut restore_default_view = snapshot.view_state.is_null();
        let view_values = if restore_default_view {
            Vec::new()
        } else {
            if snapshot
                .view_state
                .get("version")
                .and_then(serde_json::Value::as_u64)
                != Some(USD_VIEW_STATE_VERSION)
            {
                warn!("[WorkspaceState] unsupported USD view-state version");
                restore_default_view = true;
                Vec::new()
            } else if let Some(views) = snapshot
                .view_state
                .get("views")
                .and_then(serde_json::Value::as_array)
            {
                views.clone()
            } else {
                warn!("[WorkspaceState] USD view state is missing its views list");
                restore_default_view = true;
                Vec::new()
            }
        };
        let had_saved_view_records = !view_values.is_empty();
        let mut saved_views = Vec::new();
        for value in view_values {
            match serde_json::from_value::<SavedUsdPreviewView>(value) {
                Ok(view) if view.id != 0 => saved_views.push(view),
                Ok(_) => warn!("[WorkspaceState] skipping USD view with id 0"),
                Err(error) => warn!("[WorkspaceState] skipping invalid USD view state: {error}"),
            }
        }
        if had_saved_view_records && saved_views.is_empty() {
            restore_default_view = true;
        }
        if snapshot.tab_instance != 0
            && !saved_views
                .iter()
                .any(|view| view.id == snapshot.tab_instance)
        {
            saved_views.push(SavedUsdPreviewView {
                id: snapshot.tab_instance,
                settings: UsdPreviewViewSettings::default(),
            });
        }
        saved_views.sort_unstable_by_key(|view| (view.id != snapshot.tab_instance, view.id));
        saved_views.dedup_by_key(|view| view.id);
        let mut views = Vec::new();
        if !saved_views.is_empty() || restore_default_view {
            let mut viewport = world.resource_mut::<UsdViewportState>();
            let open_primary = viewport
                .preview_for_document(doc)
                .and_then(|preview| viewport.session(preview))
                .map(|session| session.primary_view());
            let mut remaps = Vec::new();
            let mut saved_views = saved_views.into_iter();
            // An unrecorded view opens with its defaults.
            let primary = saved_views.next();
            for (index, saved) in std::iter::once(primary)
                .chain(saved_views.map(Some))
                .enumerate()
            {
                let open = open_primary.filter(|_| index == 0);
                let Some(view) = open.or_else(|| viewport.reserve_view_id()) else {
                    warn!("[WorkspaceState] USD preview view identity space is exhausted");
                    return;
                };
                let settings = match saved {
                    Some(saved) => {
                        remaps.push((saved.id, view.0));
                        saved.settings
                    }
                    None => UsdPreviewViewSettings::default(),
                };
                viewport.queue_restore_settings(view, settings);
                views.push(view);
            }
            if !remaps.is_empty() {
                world
                    .get_resource_or_init::<UsdSessionRestoreRemaps>()
                    .0
                    .insert(live_id, remaps);
            }
        }
        let saved = SavedPreviews { edit_target, views };
        if let Some(pending) = world
            .get_resource_or_init::<UsdSessionRestores>()
            .pending
            .get_mut(&doc)
        {
            pending.previews.push(saved);
            return;
        }
        open_saved_previews(world, doc, saved);
    }

    fn owns_tab_instance(&self, snapshot: &DocumentSnapshot, instance: u64) -> bool {
        snapshot.tab_instance == instance
            || snapshot
                .view_state
                .get("views")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|views| {
                    views.iter().any(|view| {
                        view.get("id").and_then(serde_json::Value::as_u64) == Some(instance)
                    })
                })
    }

    fn instance_remaps(
        &self,
        world: &mut World,
        _snapshot: &DocumentSnapshot,
        live_id: u64,
    ) -> Vec<(u64, u64)> {
        let Some(mut remaps) = world.get_resource_mut::<UsdSessionRestoreRemaps>() else {
            return Vec::new();
        };
        remaps.0.remove(&live_id).unwrap_or_default()
    }

    fn dock_tab_kind(&self) -> Option<&'static str> {
        Some(USD_PREVIEW_VIEW_PANEL_KIND)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_usd_viewport_core::{
        UsdPreviewId, UsdPreviewSession, UsdPreviewView, UsdPreviewViewId, UsdViewportState,
    };

    fn snapshot(dirty: bool) -> DocumentSnapshot {
        DocumentSnapshot {
            kind: KIND.into(),
            origin: DocumentOrigin::File {
                path: std::path::PathBuf::from("/tmp/session-test/scene.usda"),
                writable: true,
            },
            title: "scene.usda".into(),
            source: "#usda 1.0\n".into(),
            dirty,
            id: 4,
            tab_instance: 17,
            view_state: serde_json::Value::Null,
        }
    }

    /// The window's codec beside the commands that own the documents.
    fn session_app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(lunco_usd_commands::UsdCommandsPlugin)
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .init_resource::<UsdViewportState>();
        register(&mut app);
        app
    }

    fn restore(app: &mut App, snapshot: &DocumentSnapshot) -> DocumentId {
        let id = UsdSessionCodec
            .restore(
                app.world_mut(),
                snapshot,
                &DocumentRuntimeOwner::Application,
            )
            .expect("the snapshot is sent for restoration");
        DocumentId::new(id)
    }

    #[derive(Resource, Default)]
    struct Sent(Vec<RestoreUsdDocument>);

    /// A window whose documents another World owns: its registry is a
    /// replica, and the restores it sends are answered later.
    fn window_app() -> App {
        let mut app = App::new();
        app.init_resource::<DocumentRegistry<UsdDocument>>()
            .init_resource::<UsdViewportState>()
            .init_resource::<Sent>()
            .add_observer(|event: On<RestoreUsdDocument>, mut sent: ResMut<Sent>| {
                sent.0.push(event.event().clone());
            });
        register(&mut app);
        app
    }

    #[test]
    fn a_window_opens_saved_previews_once_the_owner_names_the_document() {
        let mut app = window_app();
        let mut snapshot = snapshot(true);
        snapshot.view_state = serde_json::json!({
            "version": USD_VIEW_STATE_VERSION,
            "views": [{"id": 17, "settings": UsdPreviewViewSettings::default()}],
        });
        let reserved = restore(&mut app, &snapshot);
        UsdSessionCodec.apply_view_state(app.world_mut(), reserved.raw(), &snapshot);
        app.world_mut().flush();

        let sent = app.world().resource::<Sent>().0[0].clone();
        assert_eq!(sent.doc, reserved);
        assert_eq!(sent.source, snapshot.source);
        assert!(sent.dirty);
        // The window opened nothing itself and keeps the state file.
        let registry = app.world().resource::<DocumentRegistry<UsdDocument>>();
        assert_eq!(registry.ids().count(), 0);
        assert!(UsdSessionCodec.holds_unrestored(app.world()));

        // The scene had already opened the file under another identity.
        let open = DocumentId::fresh();
        app.world_mut().trigger(UsdDocumentRestored {
            requested: reserved,
            result: Ok(open),
        });
        app.world_mut().flush();
        assert!(!UsdSessionCodec.holds_unrestored(app.world()));
        let mut viewport = app.world_mut().resource_mut::<UsdViewportState>();
        assert_eq!(
            viewport.take_restore_primary_view(UsdPreviewId::for_document(open)),
            Some(UsdPreviewViewId(1))
        );
    }

    #[test]
    fn a_refused_restore_keeps_the_saved_state_file() {
        let mut app = window_app();
        let snapshot = snapshot(true);
        let reserved = restore(&mut app, &snapshot);
        UsdSessionCodec.apply_view_state(app.world_mut(), reserved.raw(), &snapshot);
        app.world_mut().trigger(UsdDocumentRestored {
            requested: reserved,
            result: Err("its Twin is closed".into()),
        });
        app.world_mut().flush();

        assert!(UsdSessionCodec.holds_unrestored(app.world()));
        assert!(
            app.world()
                .resource::<UsdViewportState>()
                .pending_restore_views()
                .is_empty()
        );
    }

    #[test]
    fn closing_a_twin_retires_only_the_restores_of_that_twin() {
        let mut app = window_app();
        let twin = lunco_workspace::TwinId::new(1);
        let other = lunco_workspace::TwinId::new(2);
        let mut workspace = WorkspaceResource::default();
        workspace.0.active_twin = Some(twin);
        app.insert_resource(workspace);
        UsdSessionCodec
            .restore(
                app.world_mut(),
                &snapshot(true),
                &DocumentRuntimeOwner::LocalTwin(twin),
            )
            .expect("the snapshot is sent for restoration");
        let close = |app: &mut App, twin: lunco_workspace::TwinId| {
            app.world_mut().trigger(TwinClosed {
                twin,
                root: std::path::PathBuf::from("/tmp/session-test"),
                was_active: false,
            });
        };

        close(&mut app, other);
        assert!(UsdSessionCodec.holds_unrestored(app.world()));
        close(&mut app, twin);
        assert!(!UsdSessionCodec.holds_unrestored(app.world()));
    }

    #[test]
    fn a_missing_file_drops_only_a_document_without_unsaved_edits() {
        let temp = tempfile::tempdir().expect("temporary session directory");
        let prepare = |name: &str, dirty: bool| {
            let mut saved = snapshot(dirty);
            saved.origin = DocumentOrigin::writable_file(temp.path().join(name));
            bevy::tasks::block_on(UsdSessionCodec.prepare_restore(&World::new(), saved))
        };

        let clean = prepare("gone.usda", false);
        assert!(clean.snapshot.is_none());
        assert!(clean.warning.is_some());

        let edited = prepare("gone.usda", true)
            .snapshot
            .expect("unsaved edits survive the loss of their file");
        assert!(edited.dirty);
        assert_eq!(edited.source, snapshot(true).source);

        std::fs::write(temp.path().join("broken.usda"), "not usd").unwrap();
        let broken = prepare("broken.usda", false);
        assert!(broken.warning.is_some());
        assert!(
            broken
                .snapshot
                .expect("the saved text outlives an unreadable file")
                .dirty
        );
    }

    #[test]
    fn restores_preview_tab_with_a_new_live_view_identity() {
        let mut app = session_app();
        let mut snapshot = snapshot(true);
        let mut second_settings = UsdPreviewViewSettings::default();
        second_settings.yaw = 1.25;
        snapshot.view_state = serde_json::json!({
            "version": USD_VIEW_STATE_VERSION,
            "edit_target": "@runtime@",
            "views": [
                {"id": 17, "settings": UsdPreviewViewSettings::default()},
                {"id": 18, "settings": second_settings},
            ],
        });
        let id = restore(&mut app, &snapshot).raw();

        UsdSessionCodec.apply_view_state(app.world_mut(), id, &snapshot);
        app.world_mut().flush();
        assert_eq!(
            UsdSessionCodec.instance_remaps(app.world_mut(), &snapshot, id),
            vec![(17, 1), (18, 2)]
        );
        assert_eq!(
            app.world_mut()
                .resource_mut::<UsdViewportState>()
                .take_restore_primary_view(UsdPreviewId::for_document(DocumentId::new(id))),
            Some(UsdPreviewViewId(1))
        );
        assert!(UsdSessionCodec.owns_tab_instance(&snapshot, 18));
        let mut pending = app
            .world()
            .resource::<UsdViewportState>()
            .pending_restore_views();
        pending.sort_unstable_by_key(|view| view.0);
        assert_eq!(pending, vec![UsdPreviewViewId(1), UsdPreviewViewId(2)]);
        assert_eq!(
            app.world()
                .resource::<DocumentRegistry<UsdDocument>>()
                .ids()
                .count(),
            1
        );
        assert_eq!(
            UsdSessionCodec.dock_tab_kind(),
            Some(USD_PREVIEW_VIEW_PANEL_KIND)
        );
    }

    #[test]
    fn restores_legacy_usd_session_with_a_single_default_preview() {
        let mut app = session_app();
        let mut snapshot = snapshot(true);
        snapshot.tab_instance = 0;
        snapshot.view_state = serde_json::Value::Null;
        let id = restore(&mut app, &snapshot).raw();

        UsdSessionCodec.apply_view_state(app.world_mut(), id, &snapshot);
        app.world_mut().flush();

        assert!(
            UsdSessionCodec
                .instance_remaps(app.world_mut(), &snapshot, id)
                .is_empty()
        );
        assert_eq!(
            app.world()
                .resource::<UsdViewportState>()
                .pending_restore_views(),
            vec![UsdPreviewViewId(1)]
        );
        assert_eq!(
            app.world()
                .resource::<DocumentRegistry<UsdDocument>>()
                .ids()
                .count(),
            1
        );
    }

    #[test]
    fn captures_an_explicit_empty_view_list_after_the_last_view_was_closed() {
        let mut app = App::new();
        app.init_resource::<DocumentRegistry<UsdDocument>>();
        app.init_resource::<UsdViewportState>();
        let doc = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>()
            .restore(
                "#usda 1.0\n".into(),
                DocumentOrigin::File {
                    path: std::path::PathBuf::from("/tmp/session-test/scene.usda"),
                    writable: true,
                },
            );
        app.world_mut()
            .resource_mut::<UsdViewportState>()
            .mark_preview_closed(doc);

        let snapshot = UsdSessionCodec
            .capture(app.world_mut())
            .into_iter()
            .find(|(id, _)| *id == doc.raw())
            .map(|(_, snapshot)| snapshot)
            .expect("USD document is captured");

        assert_eq!(snapshot.view_state["version"], 1);
        assert_eq!(snapshot.view_state["views"], serde_json::json!([]));
    }

    #[test]
    fn an_opening_document_without_a_preview_is_not_captured_as_explicitly_closed() {
        let mut app = App::new();
        app.init_resource::<DocumentRegistry<UsdDocument>>();
        app.init_resource::<UsdViewportState>();
        let doc = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>()
            .restore(
                "#usda 1.0\n".into(),
                DocumentOrigin::File {
                    path: std::path::PathBuf::from("/tmp/session-test/loading.usda"),
                    writable: true,
                },
            );

        let snapshot = UsdSessionCodec
            .capture(app.world_mut())
            .into_iter()
            .find(|(id, _)| *id == doc.raw())
            .map(|(_, snapshot)| snapshot)
            .expect("USD document is captured");

        assert!(snapshot.view_state.is_null());
    }

    #[test]
    fn restored_closed_preview_suppresses_automatic_reopen() {
        let mut app = session_app();
        let mut snapshot = snapshot(true);
        snapshot.tab_instance = 0;
        snapshot.view_state = serde_json::json!({
            "version": USD_VIEW_STATE_VERSION,
            "views": [],
        });
        let id = restore(&mut app, &snapshot).raw();

        UsdSessionCodec.apply_view_state(app.world_mut(), id, &snapshot);
        app.world_mut().flush();

        let mut viewport = app.world_mut().resource_mut::<UsdViewportState>();
        assert!(viewport.preview_was_explicitly_closed(DocumentId::new(id)));
        assert!(viewport.take_auto_preview_suppression(DocumentId::new(id)));
        assert!(!viewport.take_auto_preview_suppression(DocumentId::new(id)));
    }

    #[test]
    fn captures_usd_preview_as_a_restorable_dock_tab() {
        let mut app = App::new();
        app.init_resource::<DocumentRegistry<UsdDocument>>();
        app.init_resource::<UsdViewportState>();
        let doc = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>()
            .restore(
                "#usda 1.0\n".into(),
                DocumentOrigin::File {
                    path: std::path::PathBuf::from("/tmp/session-test/scene.usda"),
                    writable: true,
                },
            );
        let preview = UsdPreviewId::for_document(doc);
        let view = UsdPreviewViewId(17);
        app.world_mut()
            .resource_mut::<UsdViewportState>()
            .insert(UsdPreviewSession::new(
                preview,
                doc,
                LayerId::root(),
                Entity::PLACEHOLDER,
                lunco_usd_viewport_core::UsdPreviewStage::Mounted(Handle::default()),
                1,
                view,
            ));
        assert!(
            app.world_mut()
                .resource_mut::<UsdViewportState>()
                .insert_view(UsdPreviewView::new(
                    view,
                    preview,
                    Entity::PLACEHOLDER,
                    Entity::PLACEHOLDER,
                    Entity::PLACEHOLDER,
                ))
                .is_ok()
        );
        app.world_mut()
            .resource_mut::<UsdViewportState>()
            .view_mut(view)
            .expect("preview view was inserted")
            .orbit
            .yaw = 1.0;

        let snapshot = UsdSessionCodec
            .capture(app.world_mut())
            .into_iter()
            .find(|(id, _)| *id == doc.raw())
            .map(|(_, snapshot)| snapshot)
            .expect("USD document is captured");

        assert_eq!(snapshot.tab_instance, view.0);
        assert_eq!(snapshot.view_state["edit_target"], "@root@");
        assert_eq!(snapshot.view_state["views"][0]["settings"]["yaw"], 1.0);
    }

    #[test]
    fn view_changes_invalidate_the_workspace_snapshot() {
        let mut app = App::new();
        app.init_resource::<DocumentRegistry<UsdDocument>>();
        app.init_resource::<UsdViewportState>();
        let doc = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>()
            .restore(
                "#usda 1.0\n".into(),
                DocumentOrigin::File {
                    path: std::path::PathBuf::from("/tmp/session-test/scene.usda"),
                    writable: true,
                },
            );
        let preview = UsdPreviewId::for_document(doc);
        let view = UsdPreviewViewId(17);
        let mut state = app.world_mut().resource_mut::<UsdViewportState>();
        state.insert(UsdPreviewSession::new(
            preview,
            doc,
            LayerId::root(),
            Entity::PLACEHOLDER,
            lunco_usd_viewport_core::UsdPreviewStage::Mounted(Handle::default()),
            1,
            view,
        ));
        assert!(
            state
                .insert_view(UsdPreviewView::new(
                    view,
                    preview,
                    Entity::PLACEHOLDER,
                    Entity::PLACEHOLDER,
                    Entity::PLACEHOLDER,
                ))
                .is_ok()
        );

        let clean = UsdSessionCodec.revision(app.world());
        app.world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>()
            .host_mut(doc)
            .expect("USD document exists")
            .document_mut()
            .mark_restored_dirty();
        let dirty = UsdSessionCodec.revision(app.world());
        assert_ne!(clean, dirty);

        app.world_mut()
            .resource_mut::<UsdViewportState>()
            .session_mut(preview)
            .expect("preview session exists")
            .edit_target = LayerId::runtime();
        let edit_target_changed = UsdSessionCodec.revision(app.world());
        assert_ne!(dirty, edit_target_changed);

        app.world_mut()
            .resource_mut::<UsdViewportState>()
            .view_mut(view)
            .expect("preview view exists")
            .orbit
            .yaw += 0.1;
        assert_ne!(edit_target_changed, UsdSessionCodec.revision(app.world()));
    }
}
