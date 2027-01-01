//! Always-on session and authority substrate for LunCoSim.
//!
//! This crate is the runtime owner of session state, generic control-authority
//! transitions, possession/RBAC policy, prediction markers, and the
//! identity-admission systems that depend on the current network role.

extern crate self as lunco_core_session;

use bevy::prelude::*;

pub mod archive;
pub mod authority;
pub mod commands;
pub mod session;
pub mod shared;
pub mod wallet;

pub use archive::*;
pub use authority::*;
pub use session::*;
pub use shared::*;
pub use wallet::*;

/// Installs the always-on session substrate and the systems that connect it to
/// core identity and scene-lifecycle mechanisms.
pub struct LunCoCoreSessionPlugin;

impl Plugin for LunCoCoreSessionPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<NetworkRole>()
            .init_resource::<lunco_core::GlobalEntityIndex>()
            .init_resource::<LocalSession>()
            .init_resource::<ClientConnection>()
            .init_resource::<ReplicatedScene>()
            .init_resource::<SyncApplyGuard>()
            .init_resource::<NetStatus>()
            .init_resource::<RefusedCommands>()
            .init_resource::<SessionRegistry>()
            .init_resource::<SessionProfiles>()
            .init_resource::<SessionWallets>()
            .init_resource::<LocalSignIn>()
            .init_resource::<FollowedUser>()
            .init_resource::<SessionRbac>()
            .init_resource::<CommandPolicyRegistry>()
            .init_resource::<ControlPathRegistry>()
            .init_resource::<PendingReplicatedSpawns>()
            .init_resource::<PendingSessionInputs>()
            .init_resource::<OwnedInputLog>()
            .init_resource::<SessionInputStream>()
            .init_resource::<SessionInputStreamSettings>()
            .init_resource::<SessionInputArchiveExportStatus>()
            .init_resource::<BufferedClientInputs>()
            .init_resource::<LocalDriveInput>()
            .init_resource::<AppliedInputSeq>()
            .add_message::<BodyPoseCorrected>()
            .add_systems(lunco_core::SceneTeardown, reset_session_scene_state)
            .add_systems(
                PreUpdate,
                assign_global_entity_ids.in_set(lunco_core::RuntimeCycleSet::IdentityAdmission),
            )
            .add_systems(
                FixedUpdate,
                commit_due_session_inputs
                    .in_set(SessionInputCommitSet)
                    .after(lunco_core_runtime::SimTickSet)
                    .before(lunco_core_runtime::ControlDacSet)
                    .run_if(lunco_time::simulation_is_running),
            )
            .add_systems(FixedFirst, sync_applied_seq_owners)
            .add_observer(end_deleted_endpoint_stream)
            .add_observer(session::publish_external_event);
        commands::register_all_commands(app);
        shared::install(app);
    }
}

/// Clear session-owned simulation state before the outgoing scene is removed.
fn reset_session_scene_state(
    mut owned: ResMut<OwnedInputLog>,
    mut buffered: ResMut<BufferedClientInputs>,
    mut local_drive: ResMut<LocalDriveInput>,
    mut applied: ResMut<AppliedInputSeq>,
    mut pending_session_inputs: ResMut<PendingSessionInputs>,
    mut values: ResMut<SessionValues>,
) {
    values.0.clear();
    owned.0.clear();
    buffered.clear();
    local_drive.0.clear();
    applied.retain_gids(|_| false);
    pending_session_inputs.clear();
}

/// Keep input acknowledgements keyed to the current authoritative owner.
pub fn sync_applied_seq_owners(
    role: Res<NetworkRole>,
    registry: Res<SessionRegistry>,
    mut applied: ResMut<AppliedInputSeq>,
    mut buffered: ResMut<BufferedClientInputs>,
) {
    if !role.is_host() || !registry.is_changed() {
        return;
    }
    for gid in buffered.stream_gids() {
        buffered.end_stream_unless_owned(gid, registry.owner_of(gid));
    }
    applied.sync_owners(&registry);
}

/// Queued actions belong to the exact endpoint they were sent to. A deleted
/// endpoint takes them along, so they cannot reach a replacement with its id.
fn end_deleted_endpoint_stream(
    trigger: On<Remove<lunco_core::GlobalEntityId>>,
    ids: Query<&lunco_core::GlobalEntityId>,
    mut buffered: ResMut<BufferedClientInputs>,
) {
    if let Ok(gid) = ids.get(trigger.entity) {
        buffered.end_stream(gid.get());
    }
}

/// Admit identity-bearing runtime entities after their provenance and role
/// markers have been authored.
fn assign_global_entity_ids(
    mut commands: Commands,
    q_new: Query<
        (
            Entity,
            Option<&lunco_core::Provenance>,
            Has<SkipContentStamp>,
        ),
        (
            Without<lunco_core::GlobalEntityId>,
            Or<(With<lunco_core::Provenance>, With<SkipContentStamp>)>,
        ),
    >,
    role: Res<NetworkRole>,
) {
    let is_authoritative = role.is_authoritative();
    // Preserve identity allocation order while batching the common component
    // insertion instead of queuing one deferred command per entity.
    let mut assignments = Vec::new();
    for (entity, prov, runtime_instance) in q_new.iter() {
        if runtime_instance {
            if is_authoritative {
                assignments.push((entity, lunco_core::GlobalEntityId::allocate_authoritative()));
            }
            continue;
        }
        let Some(prov) = prov else {
            continue;
        };
        match prov {
            lunco_core::Provenance::Local => {}
            p @ (lunco_core::Provenance::Content { .. }
            | lunco_core::Provenance::Derived { .. }) => {
                if let Some(id) = lunco_core::identity::derive_id(p) {
                    assignments.push((entity, lunco_core::GlobalEntityId::from_raw(id)));
                }
            }
            lunco_core::Provenance::Authoritative => {
                if is_authoritative {
                    assignments
                        .push((entity, lunco_core::GlobalEntityId::allocate_authoritative()));
                }
            }
        }
    }
    if !assignments.is_empty() {
        commands.try_insert_batch(assignments);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_initializes_session_substrate() {
        let mut app = App::new();
        app.add_plugins(LunCoCoreSessionPlugin);
        let world = app.world();
        assert!(world.get_resource::<NetworkRole>().is_some());
        assert!(world.get_resource::<LocalSession>().is_some());
        assert!(world.get_resource::<SyncApplyGuard>().is_some());
        assert!(world.get_resource::<NetStatus>().is_some());
        assert!(world.get_resource::<SessionRegistry>().is_some());
        assert!(world.get_resource::<PendingReplicatedSpawns>().is_some());
        assert!(world.get_resource::<PendingSessionInputs>().is_some());
        assert!(world.get_resource::<OwnedInputLog>().is_some());
        assert!(world.get_resource::<AppliedInputSeq>().is_some());
    }

    #[test]
    fn identity_admission_uses_provenance_and_authority_role() {
        let mut app = App::new();
        app.add_plugins(LunCoCoreSessionPlugin);
        let content = lunco_core::identity::content("usd", "scene.usda", "/World/Rover");
        let expected = lunco_core::identity::derive_id(&content).unwrap();
        let content_entity = app.world_mut().spawn(content).id();
        let local_entity = app.world_mut().spawn(lunco_core::Provenance::Local).id();
        app.world_mut().run_schedule(PreUpdate);

        assert_eq!(
            app.world()
                .get::<lunco_core::GlobalEntityId>(content_entity)
                .map(lunco_core::GlobalEntityId::get),
            Some(expected)
        );
        assert!(
            app.world()
                .get::<lunco_core::GlobalEntityId>(local_entity)
                .is_none()
        );
    }

    #[test]
    fn a_deleted_endpoint_takes_its_queued_inputs_along() {
        let mut app = App::new();
        app.add_plugins(LunCoCoreSessionPlugin);
        let id = lunco_core::GlobalEntityId::from_raw;
        let deleted = app.world_mut().spawn(id(1)).id();
        app.world_mut().spawn(id(2));
        let push = |app: &mut App, gid, seq| {
            app.world_mut().resource_mut::<BufferedClientInputs>().push(
                gid,
                InputFrame {
                    seq,
                    tick: u64::from(seq),
                    producer: lunco_command_contracts::SessionId(7),
                    action: PortControlAction::ReleaseControl,
                    control_levels: Vec::new(),
                },
            )
        };
        push(&mut app, 1, 3).unwrap();
        push(&mut app, 2, 3).unwrap();

        app.world_mut().despawn(deleted);
        app.world_mut().spawn(id(1));

        assert!(
            push(&mut app, 1, 2).is_err(),
            "late for the deleted endpoint"
        );
        let buffered = app.world().resource::<BufferedClientInputs>();
        assert!(buffered.peek_for_tick(1).is_empty());
        assert_eq!(buffered.peek_for_tick(2).len(), 1);
    }

    #[test]
    fn session_scene_teardown_clears_input_state() {
        let mut app = App::new();
        app.add_plugins(LunCoCoreSessionPlugin);
        app.world_mut()
            .resource_mut::<OwnedInputLog>()
            .0
            .insert(1, VesselInputLog::default());
        app.world_mut()
            .resource_mut::<BufferedClientInputs>()
            .push(
                1,
                InputFrame {
                    seq: 1,
                    tick: 1,
                    producer: lunco_command_contracts::SessionId::LOCAL,
                    action: PortControlAction::Writes(vec![("throttle".into(), 1.0)]),
                    control_levels: Vec::new(),
                },
            )
            .unwrap();
        app.world_mut()
            .resource_mut::<LocalDriveInput>()
            .0
            .insert(1, (1.0, 0.0));
        app.world_mut()
            .resource_mut::<AppliedInputSeq>()
            .record(1, None, 1);
        app.world_mut()
            .resource_scope(|_world, mut pending: Mut<PendingSessionInputs>| {
                pending
                    .admit(
                        &mut lunco_control_core::SimulationInputOrderAllocator::default(),
                        SessionInputProducer::DirectCommand { producer_id: 7 },
                        lunco_core::GlobalEntityId::from_raw(42),
                        3,
                        10,
                        SessionInputPayload::SimulatedIntentChange {
                            intent: "forward".to_owned(),
                            held: true,
                            correlation_id: 9,
                        },
                        None,
                    )
                    .expect("session input is queued before teardown")
            });

        app.world_mut().run_schedule(lunco_core::SceneTeardown);

        assert!(app.world().resource::<OwnedInputLog>().0.is_empty());
        let buffered = app.world().resource::<BufferedClientInputs>();
        assert!(buffered.pending.is_empty());
        assert!(buffered.applied.is_empty());
        assert!(app.world().resource::<LocalDriveInput>().0.is_empty());
        assert!(app.world().resource::<AppliedInputSeq>().is_empty());
        assert!(app.world().resource::<PendingSessionInputs>().is_empty());
    }
}
