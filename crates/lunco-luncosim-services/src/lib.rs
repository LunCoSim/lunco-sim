//! Application services for the production LunCoSim composition.
//!
//! This package owns lifecycle and integration services that are deliberately
//! outside the simulation substrate: startup Twin resolution, API/query
//! registration, networking, journal projection, persisted experiment
//! artifacts, and durable export of completed session-input captures. Keeping
//! these services here means application persistence does not rebuild the
//! generic simulation core.

use bevy::asset::AssetLoadFailedEvent;
#[cfg(feature = "networking")]
use bevy::asset::AssetServer;
use bevy::log::error;
#[cfg(feature = "networking")]
use bevy::log::info;
#[cfg(feature = "networking")]
use bevy::log::warn;
use bevy::prelude::*;

#[cfg(feature = "networking")]
use lunco_usd_bevy_runtime_core::scene::LoadScene;
use lunco_usd_bevy_scene::UsdPrimPath;
use lunco_usd_bevy_stage::UsdStageAsset;

mod start_scene;
mod twin_asset;
pub use twin_asset::OpenTwinAsset;

#[cfg(feature = "experiments")]
mod experiment_artifacts;
#[cfg(all(feature = "session-input-archive-export", not(target_arch = "wasm32")))]
mod session_input_archive;

/// Production application-service composition.
pub struct LunCoSimServicesPlugin {
    /// Whether this host owns the headless server lifecycle.
    pub headless: bool,
    /// Explicit startup scene supplied by the application boundary.
    pub startup_scene: Option<String>,
}

impl Default for LunCoSimServicesPlugin {
    fn default() -> Self {
        Self {
            headless: false,
            startup_scene: None,
        }
    }
}

impl Plugin for LunCoSimServicesPlugin {
    fn build(&self, app: &mut App) {
        twin_asset::register_all_commands(app);
        start_scene::register_all_commands(app);
        app.insert_resource(ScenePath(self.startup_scene.clone()))
            .add_systems(Startup, load_startup_scene_on_boot)
            .add_observer(startup_twin_scan_failguard)
            .add_observer(retire_startup_scene_guard)
            .add_systems(Update, startup_scene_failguard);

        #[cfg(all(feature = "session-input-archive-export", not(target_arch = "wasm32")))]
        session_input_archive::install(app);

        if self.headless && !app.is_plugin_added::<lunco_workspace::WorkspacePlugin>() {
            app.add_plugins(lunco_workspace::WorkspacePlugin);
        }
        // `twin.toml` `[requires] engine` is checked against this build.
        app.init_resource::<lunco_workspace::requirements_check::ComponentVersions>();
        app.world_mut()
            .resource_mut::<lunco_workspace::requirements_check::ComponentVersions>()
            .publish("engine", lunco_luncosim_core::PRODUCT_VERSION)
            .expect("the stamped product version is SemVer");

        #[cfg(feature = "api-transport")]
        {
            if !app.is_plugin_added::<lunco_workspace_api::WorkspaceApiQueriesPlugin>() {
                app.add_plugins(lunco_workspace_api::WorkspaceApiQueriesPlugin);
            }
            if !app.is_plugin_added::<lunco_modelica_api::ModelicaApiQueriesPlugin>() {
                app.add_plugins(lunco_modelica_api::ModelicaApiQueriesPlugin);
            }
            app.add_plugins(lunco_api_transport::LunCoApiPlugin::default());
        }

        #[cfg(feature = "experiments")]
        experiment_artifacts::install(app);

        #[cfg(feature = "networking")]
        {
            let (mode, configuration_error) = match lunco_networking::NetworkMode::resolve() {
                Ok(mode) => (mode, None),
                Err(error) => {
                    warn!("[net] startup rejected: {error}");
                    (None, Some(error.to_string()))
                }
            };
            info!("[net] networking mode: {mode:?}");
            app.add_plugins(lunco_networking::LunCoNetworkingPlugin { mode });
            if let Some(error) = configuration_error {
                app.world_mut()
                    .resource_mut::<lunco_core_session::NetStatus>()
                    .last_error = error;
            }
            #[cfg(not(target_arch = "wasm32"))]
            app.add_plugins(lunco_sign_in::SignInPlugin);
            app.add_plugins(lunco_networking_core::prediction::NetcodePredictionPlugin);
            app.add_systems(Update, load_ready_scenario);
            app.add_systems(Update, replay_scenario_journal);
            app.add_systems(Update, replay_scenario_journal_modelica);
            #[cfg(feature = "experiments")]
            app.add_systems(
                Update,
                replay_scenario_journal_experiment
                    .after(lunco_networking_sync::sync::drain_sync_inbox),
            );
            app.add_systems(Update, replay_scenario_journal_shader);
            app.add_systems(Update, replay_scenario_journal_obstacle);
            app.init_resource::<lunco_networking_sync::sync::PendingRunStatus>();
            app.init_resource::<lunco_networking_sync::sync::RequestManifestRebuild>();
            #[cfg(feature = "experiments")]
            app.add_systems(
                Update,
                (
                    broadcast_run_status,
                    apply_run_status.after(replay_scenario_journal_experiment),
                )
                    .run_if(resource_exists::<lunco_experiments::ExperimentRegistry>),
            );
        }
    }
}

/// The folder of the host's Twin inside the mount. A manifest whose scene uses
/// files outside the Twin is rooted above it, so its entry scene is longer than
/// the same scene's path inside the Twin.
#[cfg(feature = "networking")]
fn twin_prefix<'a>(mounted_scene: &'a str, twin_scene: Option<&str>) -> &'a str {
    twin_scene
        .and_then(|twin_scene| mounted_scene.strip_suffix(twin_scene))
        .filter(|prefix| prefix.is_empty() || prefix.ends_with('/'))
        .unwrap_or_default()
}

#[cfg(feature = "networking")]
fn load_ready_scenario(
    role: Res<lunco_core_session::NetworkRole>,
    connection: Res<lunco_core_session::ClientConnection>,
    mut replica: ResMut<lunco_core_session::ReplicatedScene>,
    mut mirror: ResMut<lunco_networking_sync::journal_plane::ReplicatedJournal>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
    remote: Res<lunco_networking_sync::scenario_sync::RemoteScenarioManifest>,
    downloads: Res<lunco_networking_sync::scenario_sync::AssetDownloads>,
    // Downloaded scenarios use the same logical source identity as the host,
    // with a load authority assigned to this peer's mount lifetime.
    twins: Res<lunco_assets_core::twin_source::TwinRoots>,
    // Last scenario revision we triggered a load for — reload only on change.
    mut last_loaded: Local<Option<lunco_networking_sync::scenario_sync::RemoteScenarioManifest>>,
    mut commands: Commands,
) {
    if !remote.is_live(*role, connection.0) {
        return;
    }
    let Some(m) = remote.manifest.as_ref() else {
        return;
    };
    let Some(scene) = m.default_scene.as_deref() else {
        return; // scenario advertises no entry scene → nothing to auto-load
    };
    let (Some(connection), Some(host_twin)) = (connection.0, remote.host_twin) else {
        return;
    };
    if last_loaded.as_ref() == Some(&*remote) || !downloads.all_cached(m) {
        return;
    }
    let mount = match lunco_networking_sync::scenario_sync::mount_scenario_twin(
        &twins,
        &m.scenario_id,
        &m.revision,
        &m.name,
        scene,
    ) {
        Ok(mount) => mount,
        Err(error) => {
            lunco_core::trigger_runtime_error(
                &mut commands,
                "scenario-twin-mount-failed",
                format!("could not mount downloaded scenario Twin: {error}"),
            );
            *last_loaded = Some(remote.clone());
            return;
        }
    };
    if let Some(journal) = journal.as_ref() {
        mirror.admit_local_tail(
            lunco_core_session::ReplicationScope::Twin(host_twin),
            connection,
            journal,
        );
    }
    let owns_mount = mount.owns_mount
        || replica.0.as_ref().is_some_and(|old| {
            old.owns_mount
                && old.connection == connection
                && old.host_twin == host_twin
                && old.authority == mount.authority
                && old.root == mount.root
        });
    replica.0 = Some(lunco_core_session::ReplicatedSceneOwner {
        connection,
        host_twin,
        authority: mount.authority,
        root: mount.root,
        owns_mount,
    });
    #[cfg(feature = "experiments")]
    if let Some(owner) = replica.0.as_ref()
        && m.assets.iter().any(|asset| {
            lunco_networking_sync::scenario_sync::safe_rel_path(&asset.path).is_some_and(
                |relative| {
                    relative.parent() == Some(std::path::Path::new("results"))
                        && relative
                            .extension()
                            .and_then(|extension| extension.to_str())
                            == Some("json")
                },
            )
        })
    {
        commands.trigger(experiment_artifacts::MaterializedArtifacts {
            runtime: lunco_workspace::DocumentRuntimeOwner::Replicated(
                lunco_workspace::ReplicationOwner::Twin {
                    scene: owner.clone(),
                },
            ),
            root: owner.root.clone(),
        });
    }
    if let Some(owner) = replica.0.as_ref() {
        commands.trigger(lunco_core_session::ReplicatedSceneMounted {
            scene: owner.clone(),
            twin_prefix: twin_prefix(scene, m.twin_scene.as_deref()).to_owned(),
            files: m.assets.iter().map(|asset| asset.path.clone()).collect(),
        });
    }
    info!("[net] scenario fully cached; loading entry scene (read-only): {scene}");
    commands.trigger(LoadScene {
        path: mount.source_uri,
        root_prim: String::new(),
    });
    *last_loaded = Some(remote.clone());
}

/// Scenario distribution Layer B: replay peers' live authored edits onto the
/// local scene. The journal plane converges every peer's journal
/// (`append_remote` + merge, bidirectional); this projects the merged Op entries
/// onto the local USD scene so *other* peers' edits become visible. Runs on
/// **both** roles now (full bidirectional collaboration):
///
/// - **Client** — projects entries AFTER the manifest's `journal_head` (the
///   downloaded snapshot's base — so history baked into the files isn't
///   double-applied), authored by another peer.
/// - **Host** — projects entries AFTER the head its own scenario manifest
///   advertises (see below); the `author != me` filter then selects only
///   client-authored edits (its own are already applied at author time), so the
///   host *sees* clients' edits.
///
/// Both roles therefore share ONE invariant: *the files on disk already reflect
/// history up to `journal_head`; replay only what came after.* The host used to
/// pass `base = None` (replay the whole log, trusting `author != me` to drop its
/// own edits). That holds only while the host's local author id equals the id
/// that wrote the journal. A twin authored anywhere else — another machine, an
/// earlier session, a downloaded twin, or merely a different `LUNCO_PEER_ID`
/// (which `scripts/run_host_client.sh` sets) — looks entirely foreign, so the
/// host re-applied its whole saved history on top of files that already contained
/// it: prims re-added, rovers churned. (Historically this also double-despawned a
/// wheel joint whose bodies were already gone and tripped avian's
/// `assert!(island.joint_count > 0)`; that is now structurally impossible — every
/// synthesized joint is owned by its chassis via `ChildOf`, so it dies exactly
/// once with the rover subtree. See `setup_physical_wheel`.)
///
/// The head is sampled ONCE, not read every frame: a mid-session manifest rebuild
/// advances `journal_head`, which would move the base past client entries this
/// frame has not projected yet.
///
/// Each entry applies once, without re-recording (`replay_op`). The
/// assembly-crate bridge: the only place that sees the wire state
/// (`RemoteScenarioManifest`), the journal, AND the USD registry.
///
/// Single active scene doc for now — multi-doc needs stable cross-peer
/// `DocumentId` mapping (a follow-up); `scene_ops_after` selects by author, not
/// by the entry's peer-local `doc` id, which single-scene makes irrelevant.
#[cfg(feature = "networking")]
fn replay_scenario_journal(
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    application: Res<lunco_networking_sync::scope::ApplicationJournalBinding>,
    connection: Res<lunco_core_session::ClientConnection>,
    scene: Res<lunco_core_session::ReplicatedScene>,
    replicated_journal: Res<lunco_networking_sync::journal_plane::ReplicatedJournal>,
    mut replay_owner: Local<Option<(lunco_core_session::ReplicationScope, Option<Entity>)>>,
    role: Res<lunco_core_session::NetworkRole>,
    remote: Res<lunco_networking_sync::scenario_sync::RemoteScenarioManifest>,
    // Host-side only (inserted by `setup_host`) — the manifest this host serves.
    local_scenario: Option<Res<lunco_networking_sync::scenario_sync::ScenarioManifestResource>>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
    mut registry: ResMut<
        lunco_doc_bevy::DocumentRegistry<lunco_usd_document::document::UsdDocument>,
    >,
    // Entry ids already projected onto the scene (once-per-entry guard).
    mut applied: Local<std::collections::HashSet<lunco_twin_journal::EntryId>>,
    // The host's replay base, latched the first frame its manifest exists.
    mut host_base: Local<Option<Option<lunco_twin_journal::EntryId>>>,
) {
    let scope = if role.is_host() {
        facts.host_scene_scope()
    } else {
        facts.client_scope(connection.0, scene.0.as_ref(), remote.host_twin)
    };
    let Some(scope) = scope else {
        return;
    };
    let owner = (scope, if role.is_host() { None } else { connection.0 });
    let owner_changed = *replay_owner != Some(owner);
    if owner_changed {
        applied.clear();
        *replay_owner = Some(owner);
        *host_base = None;
    }
    let journal = if *role == lunco_core_session::NetworkRole::Client
        && matches!(scope, lunco_core_session::ReplicationScope::Twin(_))
    {
        replicated_journal.for_owner(scope, connection.0)
    } else {
        journal.map(|journal| journal.clone())
    };
    let Some(journal) = journal else {
        return;
    };
    // Base head: the state the on-disk files already reflect. The host reads it
    // off the manifest it built (deferring until that build lands); a client
    // bases on the downloaded snapshot's head, or waits if no scenario is loaded.
    if role.is_host() && facts.host_journal_scope(&journal, &application) != Some(scope) {
        return;
    }
    let base: Option<lunco_twin_journal::EntryId> = if role.is_host() {
        if host_base.is_none() {
            let Some(scenario) = local_scenario.as_ref() else {
                return; // no host manifest resource → nothing to base on yet
            };
            let Some(manifest) = scenario.manifest.as_ref() else {
                return; // manifest build still in flight → defer, don't replay history
            };
            *host_base = Some(lunco_networking_sync::scenario_sync::manifest_journal_head(
                Some(manifest),
            ));
        }
        host_base.as_ref().and_then(Clone::clone)
    } else {
        let Some(manifest) = remote.manifest.as_ref() else {
            return;
        };
        lunco_networking_sync::scenario_sync::manifest_journal_head(Some(manifest))
    };
    // Single active scene doc (scenario consume is single-scene for now).
    let docs: Vec<_> = registry.ids().collect();
    let [doc] = docs.as_slice() else {
        return;
    };
    let doc = *doc;
    let me = journal.local_author();
    let pending = lunco_networking_sync::journal_plane::scene_ops_after(
        &journal,
        base.as_ref(),
        &me,
        &applied,
    );
    for (id, op) in pending {
        registry.replay_op(doc, &op);
        applied.insert(id);
    }
}

/// Scenario distribution Layer B for **Modelica** — the parallel of
/// [`replay_scenario_journal`] for the model domain. The journal plane, its merge,
/// and the strategy-honoring op selector are all domain-generic; only this consume
/// leg is per-domain. Selects the merged, not-yet-applied `Modelica` op entries via
/// [`domain_ops_after`](lunco_networking_sync::journal_plane::domain_ops_after)
/// (`DomainKind::Modelica`) — so a scripted merge policy reorders Modelica replay
/// identically to USD — and applies each through the generic Modelica document
/// registry's `replay_op`
/// (no re-recording).
///
/// Resources are `Option`: the Modelica registry / journal aren't present in every
/// app configuration (a pure-USD headless build), so this no-ops when either is
/// absent. Single active model for now — the same cross-peer `DocumentId` limitation
/// the USD leg documents (selection is by author, which one open model makes
/// sufficient); with more than one open model it defers rather than misroute.
#[cfg(feature = "networking")]
fn replay_scenario_journal_modelica(
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    application: Res<lunco_networking_sync::scope::ApplicationJournalBinding>,
    connection: Res<lunco_core_session::ClientConnection>,
    scene: Res<lunco_core_session::ReplicatedScene>,
    replicated_journal: Res<lunco_networking_sync::journal_plane::ReplicatedJournal>,
    mut replay_owner: Local<Option<(lunco_core_session::ReplicationScope, Option<Entity>)>>,
    role: Res<lunco_core_session::NetworkRole>,
    remote: Res<lunco_networking_sync::scenario_sync::RemoteScenarioManifest>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
    registry: Option<
        ResMut<lunco_doc_bevy::DocumentRegistry<lunco_modelica_document::ModelicaDocument>>,
    >,
    // Modelica-domain entry ids already projected (its own once-per-entry guard,
    // independent of the USD driver's applied-set).
    mut applied: Local<std::collections::HashSet<lunco_twin_journal::EntryId>>,
) {
    let scope = if role.is_host() {
        facts.host_scene_scope()
    } else {
        facts.client_scope(connection.0, scene.0.as_ref(), remote.host_twin)
    };
    let Some(scope) = scope else {
        return;
    };
    let owner = (scope, if role.is_host() { None } else { connection.0 });
    let owner_changed = *replay_owner != Some(owner);
    if owner_changed {
        applied.clear();
        *replay_owner = Some(owner);
    }
    let journal = if *role == lunco_core_session::NetworkRole::Client
        && matches!(scope, lunco_core_session::ReplicationScope::Twin(_))
    {
        replicated_journal.for_owner(scope, connection.0)
    } else {
        journal.map(|journal| journal.clone())
    };
    let (Some(journal), Some(mut registry)) = (journal, registry) else {
        return;
    };
    if role.is_host() && facts.host_journal_scope(&journal, &application) != Some(scope) {
        return;
    }
    let base: Option<lunco_twin_journal::EntryId> = if role.is_host() {
        None
    } else {
        let Some(manifest) = remote.manifest.as_ref() else {
            return;
        };
        lunco_networking_sync::scenario_sync::manifest_journal_head(Some(manifest))
    };
    // Single active Modelica model (see doc note); >1 open model → defer.
    let docs: Vec<_> = registry.iter().map(|(id, _)| id).collect();
    let [doc] = docs.as_slice() else {
        return;
    };
    let doc = *doc;
    let me = journal.local_author();
    let pending = lunco_networking_sync::journal_plane::domain_ops_after(
        &journal,
        base.as_ref(),
        &me,
        &applied,
        lunco_twin_journal::DomainKind::Modelica,
    );
    for (id, op) in pending {
        registry.replay_op(doc, &op);
        applied.insert(id);
    }
}

/// Per-domain journal consume leg for `DomainKind::Experiment` — projects a
/// peer's journaled experiment *definitions* (create / rename / bounds / params
/// / delete) onto the local `ExperimentRegistry`. Unlike the script/modelica
/// legs there is **no single-doc limitation**: every `ExperimentOp` carries its
/// own cross-peer-stable id (the authored UUID, replayed via `insert_with_id`),
/// so any number of experiments route correctly. Run results/status are NOT here
/// — they ride the content/presence planes. No-ops when registry/journal absent.
#[cfg(all(feature = "networking", feature = "experiments"))]
fn replay_scenario_journal_experiment(
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    application: Res<lunco_networking_sync::scope::ApplicationJournalBinding>,
    connection: Res<lunco_core_session::ClientConnection>,
    scene: Res<lunco_core_session::ReplicatedScene>,
    replicated_journal: Res<lunco_networking_sync::journal_plane::ReplicatedJournal>,
    mut replay_owner: Local<Option<(lunco_core_session::ReplicationScope, Option<Entity>)>>,
    role: Res<lunco_core_session::NetworkRole>,
    remote: Res<lunco_networking_sync::scenario_sync::RemoteScenarioManifest>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
    registry: Option<ResMut<lunco_experiments::ExperimentRegistry>>,
    origins: Option<ResMut<lunco_experiments::ExperimentOrigins>>,
    ingress: Res<lunco_networking_sync::journal_plane::JournalIngressOrigins>,
    mut commands: Commands,
    mut applied: Local<std::collections::HashSet<lunco_twin_journal::EntryId>>,
) {
    let scope = if role.is_host() {
        facts.host_scene_scope()
    } else {
        facts.client_scope(connection.0, scene.0.as_ref(), remote.host_twin)
    };
    let Some(scope) = scope else {
        return;
    };
    let owner = (scope, if role.is_host() { None } else { connection.0 });
    let owner_changed = *replay_owner != Some(owner);
    if owner_changed {
        applied.clear();
        *replay_owner = Some(owner);
    }
    let journal = if *role == lunco_core_session::NetworkRole::Client
        && matches!(scope, lunco_core_session::ReplicationScope::Twin(_))
    {
        replicated_journal.for_owner(scope, connection.0)
    } else {
        journal.map(|journal| journal.clone())
    };
    let (Some(journal), Some(mut registry), Some(mut origins)) = (journal, registry, origins)
    else {
        return;
    };
    if role.is_host() && facts.host_journal_scope(&journal, &application) != Some(scope) {
        return;
    }
    let base: Option<lunco_twin_journal::EntryId> = if role.is_host() {
        None
    } else {
        let Some(manifest) = remote.manifest.as_ref() else {
            return;
        };
        lunco_networking_sync::scenario_sync::manifest_journal_head(Some(manifest))
    };
    let me = journal.local_author();
    let pending = lunco_networking_sync::journal_plane::domain_ops_after(
        &journal,
        base.as_ref(),
        &me,
        &applied,
        lunco_twin_journal::DomainKind::Experiment,
    );
    let client_owner =
        lunco_core_session::current_replication_owner(Some(&connection), Some(&scene));
    for (id, op) in pending {
        let owner = if role.is_host() {
            ingress
                .get(&journal, &id)
                .filter(|owner| {
                    owner.scope() == scope
                        && facts.host_owner(owner.connection()).as_ref() == Some(*owner)
                })
                .cloned()
        } else {
            client_owner
                .as_ref()
                .filter(|owner| owner.scope() == scope)
                .cloned()
        };
        let Some(owner) = owner else {
            warn!(
                "experiment journal entry {id:?} rejected: admitted transport origin has retired or is missing"
            );
            applied.insert(id);
            continue;
        };
        if let Err(error) = lunco_modelica_core::experiment_journal::replay_experiment_op(
            &mut registry,
            &mut origins,
            lunco_experiments::ExperimentOrigin::Replicated(owner),
            &op,
        ) {
            lunco_core::trigger_runtime_error(&mut commands, "experiment-replay-rejected", error);
        }
        applied.insert(id);
    }
}

/// Per-domain journal consume leg for `DomainKind::Shader` — projects a peer's
/// journaled WESL edits (`ShaderOp::SetSource`) onto the local `ShaderRegistry`
/// and **hot-reloads** the live `Assets<Shader>`, so a shader tweak on one machine
/// recompiles on every peer. No single-doc limitation: the op carries the shader
/// `path` (cross-peer-stable), so `apply_replayed` routes by path. `Assets<Shader>`
/// / `ShaderRegistry` are `Option` — a headless (no-render) relay host has neither
/// and simply no-ops (it still forwards the journal entry to GUI peers).
#[cfg(feature = "networking")]
fn replay_scenario_journal_shader(
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    application: Res<lunco_networking_sync::scope::ApplicationJournalBinding>,
    connection: Res<lunco_core_session::ClientConnection>,
    scene: Res<lunco_core_session::ReplicatedScene>,
    replicated_journal: Res<lunco_networking_sync::journal_plane::ReplicatedJournal>,
    mut replay_owner: Local<Option<(lunco_core_session::ReplicationScope, Option<Entity>)>>,
    role: Res<lunco_core_session::NetworkRole>,
    remote: Res<lunco_networking_sync::scenario_sync::RemoteScenarioManifest>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
    registry: Option<ResMut<lunco_scene_authoring::shader_doc::ShaderRegistry>>,
    asset_server: Option<Res<AssetServer>>,
    shaders: Option<Res<Assets<bevy::shader::Shader>>>,
    pending_sources: Option<ResMut<lunco_scene_authoring::shader_sources::PendingShaderSources>>,
    roots: Option<Res<lunco_assets_core::twin_source::TwinRoots>>,
    mut applied: Local<std::collections::HashSet<lunco_twin_journal::EntryId>>,
) {
    let scope = if role.is_host() {
        facts.host_scene_scope()
    } else {
        facts.client_scope(connection.0, scene.0.as_ref(), remote.host_twin)
    };
    let Some(scope) = scope else {
        return;
    };
    let owner = (scope, if role.is_host() { None } else { connection.0 });
    let owner_changed = *replay_owner != Some(owner);
    if owner_changed {
        applied.clear();
        *replay_owner = Some(owner);
    }
    let journal = if *role == lunco_core_session::NetworkRole::Client
        && matches!(scope, lunco_core_session::ReplicationScope::Twin(_))
    {
        replicated_journal.for_owner(scope, connection.0)
    } else {
        journal.map(|journal| journal.clone())
    };
    let (
        Some(journal),
        Some(mut registry),
        Some(asset_server),
        Some(shaders),
        Some(mut pending_sources),
    ) = (journal, registry, asset_server, shaders, pending_sources)
    else {
        return;
    };
    if role.is_host() && facts.host_journal_scope(&journal, &application) != Some(scope) {
        return;
    }
    let base: Option<lunco_twin_journal::EntryId> = if role.is_host() {
        None
    } else {
        let Some(manifest) = remote.manifest.as_ref() else {
            return;
        };
        lunco_networking_sync::scenario_sync::manifest_journal_head(Some(manifest))
    };
    let me = journal.local_author();
    let pending = lunco_networking_sync::journal_plane::domain_ops_after(
        &journal,
        base.as_ref(),
        &me,
        &applied,
        lunco_twin_journal::DomainKind::Shader,
    );
    for (id, op) in pending {
        if let Ok(shader_op) =
            serde_json::from_value::<lunco_scene_authoring::shader_doc::ShaderOp>(op)
        {
            match registry.apply_replayed(&shader_op, roots.as_deref()) {
                Ok((path, source)) => {
                    // Use the same source/asset identity resolver as the local
                    // command. A journal path may be bare while the peer's live
                    // material is keyed under the explicit `lunco://` source.
                    if let Err(error) = lunco_scene_authoring::properties::apply_shader_source_live(
                        &asset_server,
                        &shaders,
                        &mut pending_sources,
                        roots.as_deref(),
                        &path,
                        &source,
                    ) {
                        warn!("SHADER_JOURNAL: live source apply failed: {error}");
                    }
                }
                Err(error) => warn!("SHADER_JOURNAL: source owner rejected: {error}"),
            }
        }
        applied.insert(id);
    }
}

/// Per-domain journal consume leg for `DomainKind::ObstacleField` — installs a
/// peer's journaled obstacle-field spec onto the local `ObstacleFieldSpec`.
/// This is what replaced the former bespoke host→client
/// broadcast (`sync_obstacle_field_spec`): the spec now rides the journal plane,
/// so a tweak syncs BOTH directions and persists. No single-doc limitation (the
/// spec is a singleton). No-ops when the spec resource / journal are absent.
#[cfg(feature = "networking")]
fn replay_scenario_journal_obstacle(
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    application: Res<lunco_networking_sync::scope::ApplicationJournalBinding>,
    connection: Res<lunco_core_session::ClientConnection>,
    scene: Res<lunco_core_session::ReplicatedScene>,
    replicated_journal: Res<lunco_networking_sync::journal_plane::ReplicatedJournal>,
    mut replay_owner: Local<Option<(lunco_core_session::ReplicationScope, Option<Entity>)>>,
    role: Res<lunco_core_session::NetworkRole>,
    remote: Res<lunco_networking_sync::scenario_sync::RemoteScenarioManifest>,
    journal: Option<Res<lunco_doc_bevy::JournalResource>>,
    spec: Option<ResMut<lunco_obstacle_field::ObstacleFieldSpec>>,
    mut applied: Local<std::collections::HashSet<lunco_twin_journal::EntryId>>,
) {
    let scope = if role.is_host() {
        facts.host_scene_scope()
    } else {
        facts.client_scope(connection.0, scene.0.as_ref(), remote.host_twin)
    };
    let Some(scope) = scope else {
        return;
    };
    let owner = (scope, if role.is_host() { None } else { connection.0 });
    let owner_changed = *replay_owner != Some(owner);
    if owner_changed {
        applied.clear();
        *replay_owner = Some(owner);
    }
    let journal = if *role == lunco_core_session::NetworkRole::Client
        && matches!(scope, lunco_core_session::ReplicationScope::Twin(_))
    {
        replicated_journal.for_owner(scope, connection.0)
    } else {
        journal.map(|journal| journal.clone())
    };
    let (Some(journal), Some(mut spec)) = (journal, spec) else {
        return;
    };
    if role.is_host() && facts.host_journal_scope(&journal, &application) != Some(scope) {
        return;
    }
    let base: Option<lunco_twin_journal::EntryId> = if role.is_host() {
        None
    } else {
        let Some(manifest) = remote.manifest.as_ref() else {
            return;
        };
        lunco_networking_sync::scenario_sync::manifest_journal_head(Some(manifest))
    };
    let me = journal.local_author();
    let pending = lunco_networking_sync::journal_plane::domain_ops_after(
        &journal,
        base.as_ref(),
        &me,
        &applied,
        lunco_twin_journal::DomainKind::ObstacleField,
    );
    // Coalesce: a batch may carry several SetSpec ops (rapid slider drags); only
    // the LAST one matters — so install once.
    let mut last_spec = None;
    for (id, op) in pending {
        if let Some(new_spec) = lunco_obstacle_field::journal::replay_spec(&op) {
            last_spec = Some(new_spec);
        }
        applied.insert(id);
    }
    if let Some(new_spec) = last_spec {
        // Install the peer's spec. Sets the resource directly (NOT the
        // `UpdateObstacleFieldSpec` command), so no re-record.
        *spec = new_spec;
    }
}

/// Presence broadcast: the host relays experiment run-status transitions
/// (Running progress → Done/Failed/Cancelled) to clients over the wire, so a
/// peer watches a run advance live. Ephemeral — progress rides the lossy
/// `ControlStream`, terminal states the reliable `CommandBus` (so the final
/// flip is never dropped). Host-only; the assembly crate maps `RunStatus` to the
/// primitive `RunStatusMsg` here (keeping networking free of an experiments dep).
#[cfg(all(feature = "networking", feature = "experiments"))]
fn broadcast_run_status(
    role: Option<Res<lunco_core_session::NetworkRole>>,
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    mut outbox: ResMut<lunco_networking_sync::sync::SyncOutbox>,
    mut progress: MessageReader<lunco_experiments::RunProgress>,
    mut completed: MessageReader<lunco_experiments::RunCompleted>,
    mut failed: MessageReader<lunco_experiments::RunFailed>,
    mut cancelled: MessageReader<lunco_experiments::RunCancelled>,
    registry: Res<lunco_experiments::ExperimentRegistry>,
    origins: Res<lunco_experiments::ExperimentOrigins>,
    mut commands: Commands,
) {
    if !matches!(role.as_deref(), Some(lunco_core_session::NetworkRole::Host)) {
        return;
    }
    use lunco_command_contracts::SyncChannel;
    use lunco_networking_sync::sync::{RunStatusMsg, SyncEnvelope};
    let workspace = workspace.as_deref().map(|workspace| &workspace.0);
    let scope_for = |id: lunco_experiments::ExperimentId,
                     origin: &lunco_experiments::ExperimentOrigin| {
        if origins.require(&registry, id, origin).is_err() {
            return None;
        }
        let source = origin.local_document()?;
        if !source.is_current(workspace, None) {
            return None;
        }
        let scope = match &source.runtime {
            lunco_workspace::DocumentRuntimeOwner::Application => {
                lunco_core_session::ReplicationScope::Application
            }
            lunco_workspace::DocumentRuntimeOwner::LocalTwin(twin) => {
                lunco_core_session::ReplicationScope::Twin(*twin)
            }
            lunco_workspace::DocumentRuntimeOwner::Replicated(_) => return None,
        };
        (facts.host_scene_scope() == Some(scope))
            .then_some(lunco_networking_sync::scope::wire_scope(scope))
    };
    let msg =
        |scope, id: lunco_experiments::ExperimentId, phase, t_current, wall_time_ms, error| {
            SyncEnvelope::RunStatus(RunStatusMsg {
                scope,
                experiment_id: id.uuid_bytes(),
                phase,
                t_current,
                wall_time_ms,
                error,
            })
        };
    for event in progress.read() {
        if let Some(scope) = scope_for(event.experiment_id, &event.origin) {
            outbox.0.push((
                SyncChannel::ControlStream,
                msg(
                    scope,
                    event.experiment_id,
                    2,
                    event.t_current,
                    0,
                    String::new(),
                ),
            ));
        }
    }
    for event in completed.read() {
        let Some(scope) = scope_for(event.experiment_id, &event.origin) else {
            continue;
        };
        let Some(result) = registry
            .get(event.experiment_id)
            .and_then(|run| run.result.as_ref())
        else {
            lunco_core::trigger_runtime_error(
                &mut commands,
                "experiment-status-publication-rejected",
                format!(
                    "completed experiment {:?} has no result metadata",
                    event.experiment_id
                ),
            );
            continue;
        };
        outbox.0.push((
            SyncChannel::CommandBus,
            msg(
                scope,
                event.experiment_id,
                3,
                0.0,
                result.meta.wall_time_ms,
                String::new(),
            ),
        ));
    }
    for event in failed.read() {
        if let Some(scope) = scope_for(event.experiment_id, &event.origin) {
            outbox.0.push((
                SyncChannel::CommandBus,
                msg(scope, event.experiment_id, 4, 0.0, 0, event.error.clone()),
            ));
        }
    }
    for event in cancelled.read() {
        if let Some(scope) = scope_for(event.experiment_id, &event.origin) {
            outbox.0.push((
                SyncChannel::CommandBus,
                msg(scope, event.experiment_id, 5, 0.0, 0, String::new()),
            ));
        }
    }
}

/// Presence apply (client): drain host-sent run-status updates into the local
/// `ExperimentRegistry` so a synced experiment's row advances Running → Done.
/// Won't clobber a `Done` already loaded from the result artifact (the artifact
/// carries the trajectory; a late progress packet must not downgrade it).
#[cfg(all(feature = "networking", feature = "experiments"))]
fn apply_run_status(
    facts: lunco_networking_sync::scope::SceneScopeFacts,
    connection: Res<lunco_core_session::ClientConnection>,
    scene: Res<lunco_core_session::ReplicatedScene>,
    remote: Res<lunco_networking_sync::scenario_sync::RemoteScenarioManifest>,
    mut pending: ResMut<lunco_networking_sync::sync::PendingRunStatus>,
    mut registry: ResMut<lunco_experiments::ExperimentRegistry>,
    origins: Res<lunco_experiments::ExperimentOrigins>,
    mut commands: Commands,
) {
    let current = lunco_core_session::current_replication_owner(Some(&connection), Some(&scene));
    let live_scope = facts.client_scope(connection.0, scene.0.as_ref(), remote.host_twin);
    for admitted in std::mem::take(&mut pending.entries) {
        if current.as_ref() != Some(&admitted.owner) || live_scope != Some(admitted.owner.scope()) {
            continue;
        }
        let message = admitted.message;
        if lunco_networking_sync::scope::internal_scope(message.scope)
            != Some(admitted.owner.scope())
        {
            continue;
        }
        let id = lunco_experiments::ExperimentId::from_uuid_bytes(message.experiment_id);
        if let Err(error) = origins.require(
            &registry,
            id,
            &lunco_experiments::ExperimentOrigin::Replicated(admitted.owner),
        ) {
            lunco_core::trigger_runtime_error(&mut commands, "experiment-status-rejected", error);
            continue;
        }
        // Terminal history cannot be revived by delayed packets from its owner.
        if registry.get(id).is_some_and(|run| run.status.is_terminal()) {
            continue;
        }
        let status = match message.phase {
            0 => lunco_experiments::RunStatus::Pending,
            1 => lunco_experiments::RunStatus::Queued,
            2 if message.t_current.is_finite() => lunco_experiments::RunStatus::Running {
                t_current: message.t_current,
            },
            3 => lunco_experiments::RunStatus::Done {
                wall_time_ms: message.wall_time_ms,
            },
            4 => lunco_experiments::RunStatus::Failed {
                error: message.error,
            },
            5 => lunco_experiments::RunStatus::Cancelled,
            _ => {
                lunco_core::trigger_runtime_error(
                    &mut commands,
                    "experiment-status-rejected",
                    format!("experiment {id:?} received an invalid run status"),
                );
                continue;
            }
        };
        registry.set_status(id, status);
    }
}

/// Resource that holds the optional asset-source-relative path of the scene to
/// load on Startup. `None` means an intentionally empty world shell. It is
/// supplied by the application boundary before the service composition starts.
#[derive(Resource)]
pub struct ScenePath(pub Option<String>);

/// Load the explicitly requested startup scene.
///
/// The simulation clock stays at zero until the load of the first scene begins,
/// so a scene starts at the same step however long it takes to find it.
#[cfg(not(target_arch = "wasm32"))]
fn load_startup_scene_on_boot(world: &mut World) {
    let Some(scene_path) = world.resource::<ScenePath>().0.clone() else {
        return;
    };
    hold_for_start_scene(world, format!("Finding the scene `{scene_path}`"));
    load_startup_scene(world, scene_path);
}

/// The page chooses its first scene: it loads one, or it says with
/// [`RunWithoutStartScene`] that it has none.
#[cfg(target_arch = "wasm32")]
fn load_startup_scene_on_boot(world: &mut World) {
    hold_for_start_scene(world, "Waiting for the page to choose its scene");
}

fn hold_for_start_scene(world: &mut World, reason: impl Into<String>) {
    world
        .resource_mut::<lunco_core_runtime::SimulationProgress>()
        .acquire(
            lunco_core_runtime::SimulationProgressKey::start_scene(),
            reason,
        );
}

/// Native/headless startup-scene load: resolve the enclosing Twin folder for
/// `scene_path` (walk up to a `twin.toml`) and enqueue its workspace scan. The
/// scan and indexing stay off the UI thread; its completion registers the Twin
/// and mounts the selected scene through the normal doc-first path. Invalid or
/// orphaned roots report an error and do not load a base-only scene.
#[cfg(not(target_arch = "wasm32"))]
fn load_startup_scene(world: &mut World, scene_path: String) {
    // Resolve the absolute path to find the enclosing Twin folder. This is
    // deliberately shared by shipped scenes and external Twin roots: a CLI
    // spelling must never change which document root gets mounted.
    let abs_path = match resolve_scene_cli_path(&scene_path) {
        Ok(path) => path,
        Err(error) => {
            eprintln!("startup scene resolution failed: {error}");
            world.write_message(AppExit::error());
            return;
        }
    };

    // The root that owns this scene — nearest `twin.toml` ancestor, else the
    // containing folder. Shared with the runtime's `OpenFile` route so both agree about what
    // "the root" is for a given file.
    let twin_root = lunco_twin::root_for_file(&abs_path);

    let scene_file = abs_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let rel_scene_path = abs_path
        .strip_prefix(&twin_root)
        .map(lunco_assets_path::slashed)
        .unwrap_or_else(|_| scene_file.clone());
    let guard_root = match twin_root.canonicalize() {
        Ok(root) => root,
        Err(error) => {
            error!(
                "Startup Twin `{}` cannot be resolved: {error}",
                twin_root.display()
            );
            world.write_message(AppExit::error());
            return;
        }
    };
    world.insert_resource(StartupSceneGuard {
        root: guard_root,
        scene: rel_scene_path.clone(),
    });
    let Some(mut pending) = world.get_resource_mut::<lunco_workspace::open::PendingTwinOpens>()
    else {
        error!(
            "[luncosim] startup scene `{scene_path}` cannot begin: workspace open pipeline is not installed"
        );
        return;
    };

    // `TwinMode::open` walks and indexes the entire root synchronously, so it
    // must use the same asynchronous scan owner as an interactive OpenFile.
    // The completion path registers the asset authority before its
    // TwinAssetMounted event and therefore preserves the doc-first overlay.
    lunco_workspace::open::spawn_twin_scan(
        &twin_root,
        &mut pending,
        "StartupScene",
        Some(rel_scene_path),
        lunco_workspace::open::TwinOpenMode::Replace,
    );
    info!(
        "[luncosim] queued startup Twin scan for `{}` (scene `{scene_file}`)",
        twin_root.display()
    );
    // `--scene` is doc-backed through the same path as any workspace Twin: the
    // asset-mounted event emitted after `TwinAdded` reaches the Rhai loading
    // policy, whose `OpenTwinScene` action enters the doc-first mount
    // (`drain_pending_twin_docs`), and terrain edits stay on the incremental
    // re-bake — `LiveRebuildExempt` +
    // `edit_confined_to_exempt_subtree` keep a terrain-confined USD edit from
    // ever reloading the scene.
}

/// Resolve a `--scene` argument without forcing every Twin into the engine's
/// shipped `assets/` tree.
///
/// Resolution order is intentionally deterministic:
///
/// 1. absolute filesystem path;
/// 2. existing path relative to the process working directory;
/// 3. an explicit `assets/...` spelling relative to the process working
///    directory (useful when invoking the binary from the repository root);
/// 4. the normal asset-root-relative spelling used by packaged launches.
///
/// A spelling that names no existing file is a `NotFound` error, so the
/// process exits instead of opening a Twin that cannot mount the scene. We do
/// not canonicalize here: the Twin opener receives the user's path, including
/// a custom Twin's symlink/layout.
#[cfg(not(target_arch = "wasm32"))]
fn resolve_scene_cli_path(input: &str) -> std::io::Result<std::path::PathBuf> {
    use std::path::Path;

    let path = Path::new(input);
    if path.is_absolute() {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("scene `{input}` is not a file"),
        ));
    }

    if let Ok(cwd) = std::env::current_dir() {
        let cwd_relative = cwd.join(path);
        if cwd_relative.exists() {
            return Ok(cwd_relative);
        }
    }

    if let Ok(without_assets) = path.strip_prefix(lunco_assets_core::ASSETS_DIR_NAME) {
        let asset_spelling = lunco_assets_core::assets_dir_abs()?.join(without_assets);
        if asset_spelling.exists() {
            return Ok(asset_spelling);
        }
    }

    let assets = lunco_assets_core::assets_dir_abs()?;
    let asset_relative = assets.join(path);
    if asset_relative.is_file() {
        return Ok(asset_relative);
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        format!(
            "scene `{input}` is not a file relative to the working directory or the asset root `{}`",
            assets.display()
        ),
    ))
}

/// Fatal-load ownership for the explicitly requested startup Twin and scene.
/// Success, failure, or Twin retirement ends this ownership before late asset
/// results can affect an interactive replacement.
#[derive(Resource)]
struct StartupSceneGuard {
    root: std::path::PathBuf,
    scene: String,
}

/// Retire the startup failure lease at the workspace's shared close boundary.
fn retire_startup_scene_guard(
    trigger: On<lunco_workspace::TwinClosed>,
    guard: Option<Res<StartupSceneGuard>>,
    mut progress: ResMut<lunco_core_runtime::SimulationProgress>,
    mut commands: Commands,
) {
    if guard.is_some_and(|guard| guard.root == trigger.event().root) {
        progress.release(lunco_core_runtime::SimulationProgressKey::start_scene());
        commands.remove_resource::<StartupSceneGuard>();
    }
}

/// An unsuccessful explicit startup scan has a terminal process result.
fn startup_twin_scan_failguard(
    trigger: On<lunco_telemetry_core::StampedTelemetryEvent>,
    guard: Option<Res<StartupSceneGuard>>,
    mut commands: Commands,
) {
    let Some(guard) = guard else { return };
    if trigger.event().name != lunco_workspace::open::TWIN_OPEN_FAILED {
        return;
    }
    let lunco_telemetry_core::TelemetryValue::String(detail) = &trigger.event().data else {
        return;
    };
    if !detail.starts_with("StartupScene failed:") {
        return;
    }
    error!("Startup scene `{}` failed to scan: {detail}", guard.scene);
    commands.write_message(AppExit::error());
    commands.remove_resource::<StartupSceneGuard>();
}

fn startup_scene_failguard(
    guard: Option<Res<StartupSceneGuard>>,
    roots: Option<Res<lunco_assets_core::twin_source::TwinRoots>>,
    mut failures: MessageReader<AssetLoadFailedEvent<UsdStageAsset>>,
    scene: Query<(), With<UsdPrimPath>>,
    mut exit: MessageWriter<AppExit>,
    mut commands: Commands,
) {
    let Some(guard) = guard else { return };

    for failed in failures.read() {
        let uri = failed.path.to_string();
        let Some((authority, relative)) = lunco_assets_core::twin_source::parse_twin_uri(&uri)
        else {
            continue;
        };
        let root = roots
            .as_ref()
            .ok_or(lunco_assets_core::twin_source::TwinRootsError::RegistryUnavailable)
            .and_then(|roots| roots.root_for(authority));
        let root = match root {
            Ok(root) => root,
            Err(error) => {
                error!(
                    "Startup scene `{}` ownership is unavailable: {error}",
                    guard.scene
                );
                exit.write(AppExit::error());
                commands.remove_resource::<StartupSceneGuard>();
                return;
            }
        };
        if root.as_ref() == Some(&guard.root) && relative == guard.scene {
            error!(
                "Startup scene `{}` failed to load: {}.",
                guard.scene, failed.error,
            );
            exit.write(AppExit::error());
            commands.remove_resource::<StartupSceneGuard>();
            return;
        }
    }

    // Scene loaded (entities exist) → disarm so a later runtime LoadScene
    // failure (API/UI) never trips this fatal guard.
    if !scene.is_empty() {
        commands.remove_resource::<StartupSceneGuard>();
    }
}

#[cfg(all(test, feature = "networking"))]
mod twin_prefix_tests {
    use super::twin_prefix;

    #[test]
    fn the_twin_folder_of_a_mount_is_what_precedes_its_scene() {
        assert_eq!(twin_prefix("scene.usda", Some("scene.usda")), "");
        assert_eq!(
            twin_prefix("twins/base/sim/scene.usda", Some("sim/scene.usda")),
            "twins/base/"
        );
        assert_eq!(twin_prefix("otherscene.usda", Some("scene.usda")), "");
        assert_eq!(twin_prefix("scene.usda", None), "");
    }
}

#[cfg(test)]
mod startup_guard_tests {
    use super::*;
    use bevy::asset::{AssetId, AssetLoadError, AssetPath};
    use lunco_assets_core::twin_source::{TwinRoots, twin_uri};

    /// Exercise late message admission directly; the public API cannot inject
    /// native asset failures after a workspace close.
    #[test]
    fn startup_failure_lease_matches_the_exact_live_owner() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let roots = TwinRoots::default();
        let name = roots.register_authority("startup", root.path()).unwrap();
        let foreign = roots.register_authority("other", other.path()).unwrap();
        let mut app = App::new();
        app.insert_resource(roots)
            .init_resource::<lunco_core_runtime::SimulationProgress>()
            .add_message::<AppExit>()
            .add_message::<AssetLoadFailedEvent<UsdStageAsset>>()
            .add_observer(retire_startup_scene_guard)
            .add_systems(Update, startup_scene_failguard);
        let guard = || StartupSceneGuard {
            root: root.path().canonicalize().unwrap(),
            scene: "scenes/start.usda".into(),
        };
        let fail = |app: &mut App, uri: String| {
            app.world_mut()
                .write_message(AssetLoadFailedEvent::<UsdStageAsset> {
                    id: AssetId::default(),
                    path: AssetPath::from(uri),
                    error: AssetLoadError::AssetMetaReadError,
                });
            app.update();
        };
        let exited = |app: &App| !app.world().resource::<Messages<AppExit>>().is_empty();
        app.insert_resource(guard());
        fail(&mut app, twin_uri(&foreign, "scenes/start.usda"));
        assert!(!exited(&app));
        fail(&mut app, twin_uri(&name, "different/start.usda"));
        assert!(!exited(&app));
        app.world_mut().trigger(lunco_workspace::TwinClosed {
            twin: lunco_workspace::TwinId::new(2),
            root: other.path().canonicalize().unwrap(),
            was_active: false,
        });
        app.world_mut().flush();
        assert!(app.world().contains_resource::<StartupSceneGuard>());
        app.world_mut().trigger(lunco_workspace::TwinClosed {
            twin: lunco_workspace::TwinId::new(1),
            root: root.path().canonicalize().unwrap(),
            was_active: true,
        });
        app.world_mut().flush();
        assert!(!app.world().contains_resource::<StartupSceneGuard>());
        fail(&mut app, twin_uri(&name, "scenes/start.usda"));
        assert!(!exited(&app));
        app.insert_resource(guard());
        fail(&mut app, twin_uri(&name, "scenes/start.usda"));
        assert!(exited(&app));
        assert!(!app.world().contains_resource::<StartupSceneGuard>());
    }
}
