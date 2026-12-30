//! Integration coverage for the public USD command and document lifecycle boundary.
//!
//! These tests exercise the production plugin through its public command and
//! event contracts. Private pending-load and grouped-edit seams remain unit
//! tests beside their implementation.

use bevy::prelude::*;
use lunco_core::{ActiveCommandId, CommandResults};
use lunco_doc::DocumentId;
use lunco_doc_bevy::{
    DiscardDocument, DocumentRegistry, ForkDocument, NewDocument, OpenFile, UndoDocument,
};
use lunco_twin::{DocumentKindId, DocumentKindRegistry};
use lunco_usd_commands::UsdCommandsPlugin;
use lunco_usd_core::commands::{
    ApplyUsdOp, CommitUsdProposal, CreateUsdProposal, RestoreUsdDocument, ReviewUsdProposal,
    USD_DOCUMENT_KIND, UsdDocumentRestored, UsdProposalReviewAction,
};
use lunco_usd_core::edit_session::{UsdEditScope, UsdEditSessions, UsdProposalState};
use lunco_usd_document::document::{LayerId, UsdDocument, UsdOp};
use lunco_usd_queries::UsdQueriesPlugin;

fn install_command_result_resources(app: &mut App) {
    app.init_resource::<CommandResults>()
        .init_resource::<ActiveCommandId>();
}

#[test]
fn plugin_boots_and_registers_kind() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins((UsdCommandsPlugin, UsdQueriesPlugin));
    app.update();

    assert!(
        app.world()
            .contains_resource::<DocumentRegistry<UsdDocument>>()
    );
    let kinds = app.world().resource::<DocumentKindRegistry>();
    let meta = kinds
        .meta(&DocumentKindId::new(USD_DOCUMENT_KIND))
        .expect("usd kind registered");
    assert_eq!(meta.display_name, "USD Stage");
    assert_eq!(meta.extensions, vec!["usda", "usdc", "usd"]);
    let queries = app
        .world()
        .resource::<lunco_api::queries::ApiQueryRegistry>();
    for name in [
        "InspectUsdDocument",
        "InspectUsdEditSession",
        "ResolveUsdTarget",
        "SyncUsdDocument",
    ] {
        assert!(queries.get(name).is_some(), "missing USD query {name}");
    }
}

fn proposal_test_op(name: &str) -> UsdOp {
    UsdOp::AddPrim {
        edit_target: LayerId::root(),
        parent_path: "/Assembly".to_owned(),
        name: name.to_owned(),
        type_name: Some("Xform".to_owned()),
        reference: None,
        reference_prim_path: None,
    }
}

fn proposal_test_app() -> (App, DocumentId) {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(UsdCommandsPlugin);
    install_command_result_resources(&mut app);
    app.update();
    let doc = app
        .world_mut()
        .resource_mut::<DocumentRegistry<UsdDocument>>()
        .allocate(
            "#usda 1.0\ndef Xform \"Assembly\" {}\n".to_owned(),
            lunco_doc::PathlessOrigin::untitled("Proposal.usda"),
        );
    app.update();
    (app, doc)
}

#[test]
fn proposal_commands_keep_review_separate_from_usd_and_commit_as_one_edit() {
    let (mut app, doc) = proposal_test_app();
    let op = proposal_test_op("Chassis");
    app.world_mut().trigger(CreateUsdProposal {
        doc_id: doc,
        scope: UsdEditScope::Assembly,
        label: "Add chassis".to_owned(),
        parent_gen: 0,
        ops: vec![op],
    });
    app.update();

    let proposal = {
        let sessions = app.world().resource::<UsdEditSessions>();
        assert_eq!(sessions.for_document(doc).count(), 1);
        let proposal = sessions.for_document(doc).next().expect("proposal");
        assert_eq!(proposal.parent_generation, 0);
        assert_eq!(proposal.ops.len(), 1);
        proposal.id
    };
    assert!(
        !app.world()
            .resource::<DocumentRegistry<UsdDocument>>()
            .host(doc)
            .expect("document")
            .document()
            .source()
            .expect("native source serialization")
            .contains("Chassis")
    );

    app.world_mut().trigger(ReviewUsdProposal {
        proposal,
        action: UsdProposalReviewAction::Mute,
    });
    app.update();
    assert_eq!(
        app.world()
            .resource::<UsdEditSessions>()
            .for_document(doc)
            .filter(|proposal| proposal.state == UsdProposalState::Muted)
            .count(),
        1
    );
    app.world_mut().trigger(ReviewUsdProposal {
        proposal,
        action: UsdProposalReviewAction::Unmute,
    });
    app.update();
    assert_eq!(
        app.world()
            .resource::<UsdEditSessions>()
            .for_document(doc)
            .filter(|proposal| proposal.state == UsdProposalState::Pending)
            .count(),
        1
    );

    app.world_mut().trigger(CommitUsdProposal { proposal });
    app.update();
    let registry = app.world().resource::<DocumentRegistry<UsdDocument>>();
    let host = registry.host(doc).expect("committed document");
    assert_eq!(host.generation(), 1);
    assert!(
        host.document()
            .source()
            .expect("native source serialization")
            .contains("Chassis")
    );
    assert!(
        app.world()
            .resource::<UsdEditSessions>()
            .proposal(proposal)
            .is_none()
    );

    app.world_mut().trigger(UndoDocument { doc_id: doc });
    app.update();
    assert!(
        !app.world()
            .resource::<DocumentRegistry<UsdDocument>>()
            .host(doc)
            .expect("undo document")
            .document()
            .source()
            .expect("native source serialization")
            .contains("Chassis")
    );
}

#[test]
fn proposal_commit_marks_a_stale_plan_as_conflict_without_overwriting_edits() {
    let (mut app, doc) = proposal_test_app();
    app.world_mut().trigger(CreateUsdProposal {
        doc_id: doc,
        scope: UsdEditScope::Assembly,
        label: "Add stale chassis".to_owned(),
        parent_gen: 0,
        ops: vec![proposal_test_op("Chassis")],
    });
    app.update();
    let proposal = app
        .world()
        .resource::<UsdEditSessions>()
        .for_document(doc)
        .next()
        .expect("proposal")
        .id;

    app.world_mut()
        .resource_mut::<DocumentRegistry<UsdDocument>>()
        .apply(doc, proposal_test_op("ExistingEdit"))
        .expect("independent edit");
    app.world_mut().trigger(CommitUsdProposal { proposal });
    app.update();

    let sessions = app.world().resource::<UsdEditSessions>();
    let conflicted = sessions.proposal(proposal).expect("conflict retained");
    assert_eq!(conflicted.state, UsdProposalState::Conflict);
    assert!(
        conflicted
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.contains("stale document generation"))
    );
    let source = app
        .world()
        .resource::<DocumentRegistry<UsdDocument>>()
        .host(doc)
        .expect("document")
        .document()
        .source()
        .expect("native source serialization");
    assert!(source.contains("ExistingEdit"));
    assert!(!source.contains("Chassis"));
}

#[test]
fn rejecting_a_proposal_removes_only_review_state() {
    let (mut app, doc) = proposal_test_app();
    app.world_mut().trigger(CreateUsdProposal {
        doc_id: doc,
        scope: UsdEditScope::Assembly,
        label: "Reject chassis".to_owned(),
        parent_gen: 0,
        ops: vec![proposal_test_op("Chassis")],
    });
    app.update();
    let proposal = app
        .world()
        .resource::<UsdEditSessions>()
        .for_document(doc)
        .next()
        .expect("proposal")
        .id;

    app.world_mut().trigger(ReviewUsdProposal {
        proposal,
        action: UsdProposalReviewAction::Reject,
    });
    app.update();

    assert!(
        app.world()
            .resource::<UsdEditSessions>()
            .proposal(proposal)
            .is_none()
    );
    assert_eq!(
        app.world()
            .resource::<DocumentRegistry<UsdDocument>>()
            .host(doc)
            .expect("document")
            .generation(),
        0
    );
}

#[test]
fn closing_a_document_drops_its_review_session() {
    let (mut app, doc) = proposal_test_app();
    app.world_mut().trigger(CreateUsdProposal {
        doc_id: doc,
        scope: UsdEditScope::Assembly,
        label: "Close chassis review".to_owned(),
        parent_gen: 0,
        ops: vec![proposal_test_op("Chassis")],
    });
    app.update();
    assert_eq!(
        app.world()
            .resource::<UsdEditSessions>()
            .for_document(doc)
            .count(),
        1
    );

    app.world_mut()
        .trigger(lunco_doc_bevy::DocumentClosed::local(doc));
    app.update();
    assert_eq!(
        app.world()
            .resource::<UsdEditSessions>()
            .for_document(doc)
            .count(),
        0
    );
}

#[test]
fn file_discard_invalidates_review_before_source_read_completes() {
    let temp = tempfile::tempdir().expect("discard source directory");
    let path = temp.path().join("Assembly.usda");
    let source = "#usda 1.0\ndef Xform \"Assembly\" {}\n";
    lunco_storage::write_file_sync(&path, source.as_bytes()).expect("discard source");

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(UsdCommandsPlugin);
    install_command_result_resources(&mut app);
    app.update();
    let doc = app
        .world_mut()
        .resource_mut::<DocumentRegistry<UsdDocument>>()
        .open_file(path.display().to_string(), source.to_owned())
        .0;
    app.update();

    app.world_mut().trigger(CreateUsdProposal {
        doc_id: doc,
        scope: UsdEditScope::Assembly,
        label: "Discard chassis review".to_owned(),
        parent_gen: 0,
        ops: vec![proposal_test_op("Chassis")],
    });
    app.update();
    assert_eq!(
        app.world()
            .resource::<UsdEditSessions>()
            .for_document(doc)
            .count(),
        1
    );

    app.world_mut().trigger(DiscardDocument { doc_id: doc });
    app.update();
    assert_eq!(
        app.world()
            .resource::<UsdEditSessions>()
            .for_document(doc)
            .count(),
        0
    );
}

#[test]
fn fork_and_discard_use_document_lifecycle_commands() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(UsdCommandsPlugin);
    install_command_result_resources(&mut app);
    app.update();

    let source = {
        let mut registry = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>();
        registry.allocate(
            "#usda 1.0\ndef Xform \"Rig\" { def Xform \"Chassis\" {} }\n".to_owned(),
            lunco_doc::PathlessOrigin::untitled("Source.usda"),
        )
    };
    app.update();

    app.world_mut().trigger(ForkDocument {
        source_doc_id: source,
        name: "Fork.usda".to_owned(),
    });
    app.update();
    let ids: Vec<_> = app
        .world()
        .resource::<DocumentRegistry<UsdDocument>>()
        .ids()
        .collect();
    assert_eq!(ids.len(), 2);
    let fork = *ids.iter().find(|id| **id != source).expect("fork id");
    let registry = app.world().resource::<DocumentRegistry<UsdDocument>>();
    assert_eq!(
        registry
            .host(fork)
            .expect("fork host")
            .document()
            .source()
            .expect("native source serialization"),
        registry
            .host(source)
            .expect("source host")
            .document()
            .source()
            .expect("native source serialization")
    );
    assert!(
        registry
            .host(fork)
            .expect("fork host")
            .document()
            .origin()
            .is_untitled()
    );

    app.world_mut().trigger(DiscardDocument { doc_id: fork });
    app.update();
    assert!(
        !app.world()
            .resource::<DocumentRegistry<UsdDocument>>()
            .contains(fork)
    );
    assert!(
        app.world()
            .resource::<DocumentRegistry<UsdDocument>>()
            .contains(source)
    );
}

fn wait_for_one_usd_document(app: &mut App) {
    for _ in 0..1_000 {
        app.update();
        if app
            .world()
            .resource::<DocumentRegistry<UsdDocument>>()
            .ids()
            .count()
            == 1
        {
            return;
        }
        std::thread::yield_now();
    }
}

#[test]
fn open_file_for_usd_path_creates_document() {
    // Write a tiny .usda to a tempfile we can resolve.
    let tmp_dir = tempfile::tempdir().unwrap();
    let tmp_path = tmp_dir.path().join("scene.usda");
    lunco_storage::write_file_sync(&tmp_path, b"#usda 1.0\ndef Xform \"X\" {}\n").unwrap();

    // `UsdCommandsPlugin` owns the document-open pipeline (observer +
    // PendingUsdLoads + drain); scene admission is a separate runtime concern.
    // `MinimalPlugins` supplies the `AsyncComputeTaskPool` the read runs on.
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(UsdCommandsPlugin);
    app.update();

    app.world_mut().trigger(OpenFile {
        path: tmp_path.to_string_lossy().to_string(),
    });
    // Flush the queued world-command (spawns the async read task), then
    // wait for the actual document-allocation result.
    wait_for_one_usd_document(&mut app);

    let reg = app.world().resource::<DocumentRegistry<UsdDocument>>();
    assert_eq!(
        reg.ids().count(),
        1,
        "exactly one USD doc opened (no duplicate)"
    );
    let doc = reg.ids().next().unwrap();
    let document = reg.host(doc).unwrap().document();
    assert_eq!(document.parse_error(), None);
    assert_eq!(
        document.source().expect("native source serialization"),
        "#usda 1.0\ndef Xform \"X\" {}\n"
    );
}

#[test]
fn open_file_file_uri_creates_document() {
    let tmp_dir = tempfile::tempdir().unwrap();
    let tmp_path = tmp_dir.path().join("провајдер with spaces.usda");
    lunco_storage::write_file_sync(&tmp_path, b"#usda 1.0\ndef Xform \"X\" {}\n").unwrap();

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(UsdCommandsPlugin);
    app.update();

    app.world_mut().trigger(OpenFile {
        path: lunco_storage::file_path_to_uri(&tmp_path).unwrap(),
    });
    wait_for_one_usd_document(&mut app);

    assert_eq!(
        app.world()
            .resource::<DocumentRegistry<UsdDocument>>()
            .ids()
            .count(),
        1,
        "standard file URIs must decode before reaching the filesystem document reader"
    );
}

#[test]
fn open_file_for_non_usd_path_is_noop() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(UsdCommandsPlugin);
    app.update();

    app.world_mut().trigger(OpenFile {
        path: "/tmp/some_model.mo".to_string(),
    });
    for _ in 0..5 {
        app.update();
    }

    let reg = app.world().resource::<DocumentRegistry<UsdDocument>>();
    assert_eq!(reg.ids().count(), 0, "non-USD path must not allocate");
}

#[test]
fn apply_usd_op_builds_a_rover_through_typed_command_bus() {
    use lunco_doc::Document;
    use lunco_usd_document::document::{LayerId, UsdOp};

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(UsdCommandsPlugin);
    install_command_result_resources(&mut app);
    app.update();

    // Allocate a blank document.
    let doc_id = {
        let mut reg = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>();
        reg.allocate(
            "#usda 1.0\n(\n    metersPerUnit = 1\n)\n".to_string(),
            lunco_doc::PathlessOrigin::untitled("UntitledRover.usda"),
        )
    };
    app.update();

    // Drive a sequence of ApplyUsdOp commands — same path UI
    // toolbars and the HTTP API will use.
    let ops = [
        UsdOp::AddPrim {
            edit_target: LayerId::root(),
            parent_path: "/".into(),
            name: "Rover".into(),
            type_name: Some("Xform".into()),
            reference: None,
            reference_prim_path: None,
        },
        UsdOp::AddPrim {
            edit_target: LayerId::root(),
            parent_path: "/Rover".into(),
            name: "Body".into(),
            type_name: Some("Cube".into()),
            reference: None,
            reference_prim_path: None,
        },
        UsdOp::AddPrim {
            edit_target: LayerId::root(),
            parent_path: "/Rover".into(),
            name: "WheelFL".into(),
            type_name: Some("Cube".into()),
            reference: None,
            reference_prim_path: None,
        },
        UsdOp::SetTranslate {
            edit_target: LayerId::root(),
            path: "/Rover/WheelFL".into(),
            value: [1.0, 0.0, 1.0],
        },
    ];
    for op in ops {
        app.world_mut().trigger(ApplyUsdOp {
            doc_id,
            parent_gen: None,
            op,
        });
        app.update();
    }
    // One more tick to flush any final queued world commands.
    app.update();

    use openusd::sdf::{AbstractData, FieldKey, Path as SdfPath, Value};
    let reg = app.world().resource::<DocumentRegistry<UsdDocument>>();
    let host = reg.host(doc_id).expect("doc still alive");
    let data = host.document().data();
    for (path, expected) in [
        ("/Rover", "Xform"),
        ("/Rover/Body", "Cube"),
        ("/Rover/WheelFL", "Cube"),
    ] {
        assert_eq!(
            data.try_field(&SdfPath::new(path).unwrap(), FieldKey::TypeName.as_str())
                .unwrap()
                .as_deref()
                .and_then(Value::as_str),
            Some(expected)
        );
    }
    assert_eq!(
        data.try_field(
            &SdfPath::new("/Rover/WheelFL.xformOp:translate").unwrap(),
            FieldKey::Default.as_str()
        )
        .unwrap()
        .as_deref(),
        Some(&Value::vec3d(1.0, 0.0, 1.0))
    );
    // Generation advanced once per op.
    assert_eq!(host.document().generation(), 4);
}

/// Phase A1: every `ApplyUsdOp` that lands records one **lossless**
/// `EntryKind::Op` into the canonical Twin journal — the recorded op
/// deserializes back to the exact `UsdOp` (not a hand summary), and a
/// real `UsdOp` inverse rides alongside it.
#[test]
fn apply_usd_op_records_lossless_journal_entries() {
    use lunco_twin_journal::{DomainKind, EntryKind};
    use lunco_usd_document::document::{LayerId, UsdOp};

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(UsdCommandsPlugin);
    install_command_result_resources(&mut app);
    // The Twin-journal plugin isn't part of `UsdCommandsPlugin`; install
    // the resource directly so the apply funnel has somewhere to record.
    app.insert_resource(lunco_doc_bevy::JournalResource::default());
    app.update();

    let doc_id = {
        let mut reg = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>();
        reg.allocate(
            "#usda 1.0\n".to_string(),
            lunco_doc::PathlessOrigin::untitled("UntitledJournal.usda"),
        )
    };
    app.update();

    let forward_ops = [
        UsdOp::AddPrim {
            edit_target: LayerId::root(),
            parent_path: "/".into(),
            name: "Rover".into(),
            type_name: Some("Xform".into()),
            reference: None,
            reference_prim_path: None,
        },
        UsdOp::SetTranslate {
            edit_target: LayerId::root(),
            path: "/Rover".into(),
            value: [2.0, 0.0, 5.0],
        },
    ];
    for op in forward_ops.clone() {
        app.world_mut().trigger(ApplyUsdOp {
            doc_id,
            parent_gen: None,
            op,
        });
        app.update();
    }
    app.update();

    let journal = app.world().resource::<lunco_doc_bevy::JournalResource>();
    journal.with_read(|j| {
        let ops: Vec<_> = j
            .entries_for_doc(doc_id)
            .filter_map(|e| match &e.kind {
                EntryKind::Op {
                    domain,
                    op,
                    inverse,
                } => Some((domain.clone(), op.clone(), inverse.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(ops.len(), 2, "one Op entry recorded per applied UsdOp");
        for (i, (domain, op_val, inv_val)) in ops.iter().enumerate() {
            assert_eq!(*domain, DomainKind::Usd);
            // Lossless: the recorded op deserializes back to the exact UsdOp.
            let decoded: UsdOp =
                serde_json::from_value(op_val.clone()).expect("recorded op round-trips to UsdOp");
            assert_eq!(format!("{decoded:?}"), format!("{:?}", forward_ops[i]));
            // The inverse is a real UsdOp too. Phase C3 records TYPED
            // inverses where exact: AddPrim of a brand-new prim inverts to
            // RemovePrim; SetTranslate that synthesizes `xformOpOrder`
            // inverts to RemoveXformOp and stays incremental on undo.
            let inv: UsdOp = serde_json::from_value(inv_val.clone())
                .expect("recorded inverse round-trips to UsdOp");
            match i {
                0 => assert!(
                    matches!(inv, UsdOp::RemovePrim { .. }),
                    "AddPrim of a new prim inverts to a typed RemovePrim, got {inv:?}"
                ),
                1 => assert!(
                    matches!(inv, UsdOp::RemoveXformOp { .. }),
                    "SetTranslate inverts to RemoveXformOp, got {inv:?}"
                ),
                _ => unreachable!(),
            }
        }
    });
}

#[test]
fn new_document_with_usd_kind_creates_untitled() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(UsdCommandsPlugin);
    app.update();

    app.world_mut().trigger(NewDocument {
        kind: USD_DOCUMENT_KIND.to_string(),
    });
    app.update();
    app.update();

    let reg = app.world().resource::<DocumentRegistry<UsdDocument>>();
    assert_eq!(reg.ids().count(), 1);
    let id = reg.ids().next().unwrap();
    let doc = reg.host(id).unwrap().document();
    assert!(doc.origin().is_untitled());
    assert!(
        doc.source()
            .expect("native source serialization")
            .contains("upAxis = \"Y\"")
    );
    assert!(
        doc.source()
            .expect("native source serialization")
            .contains("metersPerUnit = 1.0")
    );
}

#[test]
fn save_as_untitled_usd_writes_source_and_rebinds_origin() {
    let tmp = tempfile::tempdir().expect("save destination");
    let target = tmp.path().join("scene.usda");
    let source = "#usda 1.0\ndef Xform \"World\" {}\n";

    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.add_plugins(UsdCommandsPlugin);
    app.update();

    let doc = {
        let mut registry = app
            .world_mut()
            .resource_mut::<DocumentRegistry<UsdDocument>>();
        registry.allocate(
            source.to_string(),
            lunco_doc::PathlessOrigin::untitled("UntitledStage.usda"),
        )
    };
    app.world_mut().trigger(lunco_doc_bevy::SaveAsDocument {
        doc_id: doc,
        path: target.display().to_string(),
    });
    app.update();

    let registry = app.world().resource::<DocumentRegistry<UsdDocument>>();
    assert_eq!(
        lunco_storage::read_text_file_sync(&target).unwrap(),
        registry
            .host(doc)
            .unwrap()
            .document()
            .source()
            .expect("native source serialization")
    );
    assert_eq!(
        registry
            .host(doc)
            .unwrap()
            .document()
            .origin()
            .canonical_path(),
        Some(target.as_path())
    );
    assert!(!registry.host(doc).unwrap().document().is_dirty());
}

#[derive(Resource, Default)]
struct Restored(Vec<UsdDocumentRestored>);

fn restore_app() -> App {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, UsdCommandsPlugin))
        .init_resource::<lunco_workspace::WorkspaceResource>()
        .init_resource::<Restored>()
        .add_observer(
            |event: On<UsdDocumentRestored>, mut restored: ResMut<Restored>| {
                restored.0.push(event.event().clone());
            },
        );
    install_command_result_resources(&mut app);
    app.update();
    app
}

/// Restore `source` for `path` and return the reserved and resulting documents.
fn restore(
    app: &mut App,
    path: &std::path::Path,
    source: &str,
    dirty: bool,
) -> (DocumentId, Result<DocumentId, String>) {
    let doc = DocumentId::fresh();
    app.world_mut().trigger(RestoreUsdDocument {
        doc,
        source: source.to_owned(),
        origin: lunco_workspace::restored::RestoredOrigin::File {
            path: path.to_string_lossy().into_owned(),
            writable: true,
        },
        owner: lunco_workspace::restored::RestoredOwner::Application,
        dirty,
    });
    app.update();
    let outcome = app
        .world_mut()
        .resource_mut::<Restored>()
        .0
        .pop()
        .expect("every restore is answered");
    assert_eq!(outcome.requested, doc);
    (doc, outcome.result)
}

#[test]
fn a_restored_file_shares_the_document_its_scene_already_opened() {
    let mut app = restore_app();
    let temp = tempfile::tempdir().expect("temporary USD file");
    let path = temp.path().join("scene.usda");
    lunco_storage::write_file_sync(&path, b"#usda 1.0\n").expect("USD source exists");
    let alias = temp.path().join(".").join("scene.usda");

    let (reserved, opened) = restore(&mut app, &path, "#usda 1.0\n", false);
    assert_eq!(opened, Ok(reserved));
    assert!(
        app.world()
            .resource::<lunco_workspace::WorkspaceResource>()
            .document(reserved)
            .is_some()
    );

    // A saved buffer without edits adds nothing to the open document.
    let unedited = "#usda 1.0\ndef Xform \"Unedited\" {}\n";
    assert_eq!(restore(&mut app, &alias, unedited, false).1, Ok(reserved));
    // A clean open document takes the saved unsaved edits.
    let edits = "#usda 1.0\ndef Xform \"SavedEdit\" {}\n";
    assert_eq!(restore(&mut app, &alias, edits, true).1, Ok(reserved));
    // Edits already open are newer than a saved buffer.
    let older = "#usda 1.0\ndef Xform \"Older\" {}\n";
    assert_eq!(restore(&mut app, &path, older, true).1, Ok(reserved));

    let world = app.world();
    let registry = world.resource::<DocumentRegistry<UsdDocument>>();
    assert_eq!(registry.ids().count(), 1);
    let document = registry.host(reserved).expect("open document").document();
    assert!(document.is_dirty());
    assert!(document.source().unwrap().contains("SavedEdit"));
    assert!(
        world
            .resource::<lunco_workspace::WorkspaceResource>()
            .document(reserved)
            .is_some_and(|entry| entry.dirty)
    );
}

#[test]
fn unsaved_edits_are_not_restored_over_a_document_of_another_owner() {
    let mut app = restore_app();
    let temp = tempfile::tempdir().expect("temporary USD file");
    let path = temp.path().join("scene.usda");
    lunco_storage::write_file_sync(&path, b"#usda 1.0\n").expect("USD source exists");
    let (open, _) = app
        .world_mut()
        .resource_mut::<DocumentRegistry<UsdDocument>>()
        .open_file(path.clone(), "#usda 1.0\n".to_owned());
    app.world_mut()
        .resource_mut::<lunco_workspace::WorkspaceResource>()
        .add_document(lunco_workspace::DocumentEntry {
            id: open,
            kind: DocumentKindId::new(USD_DOCUMENT_KIND),
            origin: lunco_doc::DocumentOrigin::writable_file(path.clone()),
            runtime_context: lunco_workspace::DocumentRuntimeOwner::LocalTwin(
                lunco_workspace::TwinId::new(7),
            ),
            title: "scene.usda".to_owned(),
            dirty: false,
        });

    let edits = "#usda 1.0\ndef Xform \"SavedEdit\" {}\n";
    let refused = restore(&mut app, &path, edits, true)
        .1
        .expect_err("the open document belongs to a Twin");
    assert!(refused.contains("another owner"), "{refused}");

    let registry = app.world().resource::<DocumentRegistry<UsdDocument>>();
    assert_eq!(registry.ids().count(), 1);
    let document = registry.host(open).expect("open document").document();
    assert!(!document.is_dirty());
    assert!(!document.source().unwrap().contains("SavedEdit"));
}

#[test]
fn a_document_of_a_closed_twin_is_not_restored() {
    for closed in [false, true] {
        let mut app = restore_app();
        let root = tempfile::tempdir().expect("temporary Twin folder");
        let folder = match lunco_twin::TwinMode::open(root.path()).expect("the folder opens") {
            lunco_twin::TwinMode::Twin(twin) | lunco_twin::TwinMode::Folder(twin) => twin,
            lunco_twin::TwinMode::Orphan(_) => panic!("expected a folder"),
        };
        let mut workspace = app
            .world_mut()
            .resource_mut::<lunco_workspace::WorkspaceResource>();
        let twin = workspace.0.add_twin(folder);
        if closed {
            workspace.0.close_twin(twin);
            app.world_mut().trigger(lunco_workspace::TwinClosed {
                twin,
                root: root.path().to_path_buf(),
                was_active: true,
            });
        }
        app.world_mut().trigger(RestoreUsdDocument {
            doc: DocumentId::fresh(),
            source: "#usda 1.0\n".to_owned(),
            origin: lunco_workspace::restored::RestoredOrigin::Untitled {
                name: "Draft.usda".to_owned(),
            },
            owner: lunco_workspace::restored::RestoredOwner::Twin { twin: twin.raw() },
            dirty: true,
        });
        app.update();

        let world = app.world();
        let result = world.resource::<Restored>().0[0].result.clone();
        let open = world
            .resource::<DocumentRegistry<UsdDocument>>()
            .ids()
            .count();
        let listed = world
            .resource::<lunco_workspace::WorkspaceResource>()
            .documents()
            .len();
        if closed {
            let refused = result.expect_err("the Twin of the saved session is closed");
            assert!(refused.contains("its Twin is closed"), "{refused}");
            assert_eq!((open, listed), (0, 0));
        } else {
            assert!(result.is_ok(), "{result:?}");
            assert_eq!((open, listed), (1, 1));
        }
    }
}

/// `ListOpenDocuments` reports the entry's `dirty`, and the exit prompt asks
/// for every entry with unsaved changes.
#[test]
fn a_restored_document_is_listed_with_its_unsaved_state() {
    for dirty in [true, false] {
        let mut app = restore_app();
        let temp = tempfile::tempdir().expect("temporary USD file");
        let path = temp.path().join("scene.usda");
        lunco_storage::write_file_sync(&path, b"#usda 1.0\n").expect("USD source exists");
        let (reserved, opened) = restore(&mut app, &path, "#usda 1.0\n", dirty);
        assert_eq!(opened, Ok(reserved));
        app.update();

        let entry = app
            .world()
            .resource::<lunco_workspace::WorkspaceResource>()
            .document(reserved)
            .expect("the document is listed");
        assert_eq!(entry.dirty, dirty);
        assert_eq!(entry.has_unsaved_changes(), dirty);
    }
}
