//! Tests of the retained surface mechanism.

#[test]
fn theme_sizes_reach_the_surface_style_and_rem() {
    use super::*;

    let mut theme = lunco_theme::Theme::default();
    let mut style = InlineStyle::default();
    let mut changed = false;
    apply_runtime_theme(&theme, &mut style, &mut changed);
    assert!(changed);
    assert_eq!(style.get("--font-body"), Some("16px"));
    assert_eq!(style.get("--space-panel"), Some("8px"));

    theme.typography.body = 18.0;
    theme.rounding.button = 5.5;
    let mut changed = false;
    apply_runtime_theme(&theme, &mut style, &mut changed);
    assert!(changed, "a changed theme size rewrites the surface style");
    assert_eq!(style.get("--font-body"), Some("18px"));
    assert_eq!(style.get("--radius-button"), Some("5.5px"));

    let mut app = App::new();
    app.init_resource::<RemSize>()
        .insert_resource(theme)
        .add_systems(Update, sync_runtime_rem_size);
    app.update();
    assert_eq!(app.world().resource::<RemSize>().0, 18.0);
}

#[test]
fn runtime_ui_schedule_builds_with_bevy_ui_and_flair() {
    use super::*;

    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        AssetPlugin::default(),
        bevy::window::WindowPlugin {
            primary_window: None,
            ..default()
        },
        bevy::ui::UiPlugin,
        RuntimeUiPlugin,
    ));
    assert!(
        app.world()
            .resource::<bevy_hui::prelude::ComponentBindings>()
            .contains_key("input")
    );
    app.finish();
    app.cleanup();
    app.world_mut()
        .schedule_scope(PostUpdate, |world, schedule| {
            schedule
                .initialize(world)
                .expect("runtime HTML and Flair PostUpdate schedule must build");
        });
}

#[test]
fn authored_data_source_publication_is_twin_scoped_typed_and_key_safe() {
    use super::*;

    let mut app = App::new();
    let mut workspace = WorkspaceResource::new();
    workspace.active_twin = Some(TwinId::new(41));
    app.insert_resource(workspace)
        .insert_resource(RuntimeUiForms::default())
        .insert_resource(EngineExposures::default())
        .init_resource::<lunco_core::CommandResults>()
        .init_resource::<lunco_core::ActiveCommandId>();
    register_all_commands(&mut app);

    let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
        r#"{
            "id":"factory-studio",
            "namespace":"factory-studio",
            "template":"ui/factory_studio.html",
            "stylesheet":"ui/factory_studio.css",
            "collections":[{
                "source":"ingredient_rows",
                "container":"ingredient-rows",
                "template":"ui/factory_ingredient_row.html",
                "key":"row_key"
            }],
            "data_sources":[{
                "source":"recipe_options",
                "key":"row_key"
            }],
            "placement":{"mode":"window","anchor":"top_left","offset":[0,0],"width":640,"height":900}
        }"#,
    )
    .unwrap();
    let mut manifest_state = RuntimeUiManifestState::default();
    manifest_state.scopes.insert(
        Some(TwinId::new(41)),
        Ok(Some(RuntimeUiManifest {
            mode: Default::default(),
            keep: Vec::new(),
            place: Default::default(),
            _kind: lunco_twin::DocumentRole::RuntimeUi.kind().to_owned(),
            parts: Vec::new(),
            surfaces: vec![definition],
        })),
    );
    app.insert_resource(manifest_state);

    let row = |key: &str, field: &str| {
        BTreeMap::from([
            ("row_key".to_owned(), key.to_owned()),
            ("material_field".to_owned(), field.to_owned()),
        ])
    };
    app.world_mut().trigger(SetRuntimeUiDataSource {
        merge: false,
        namespace: "factory-studio".to_owned(),
        source: "ingredient_rows".to_owned(),
        items: vec![
            row("ingredient-1", "ingredient_1"),
            row("ingredient-2", "ingredient_2"),
        ],
    });
    let exposures = app.world().resource::<EngineExposures>();
    let Some(ExposureValue::Array(rows)) = exposures
        .surfaces
        .get("factory-studio")
        .and_then(|surface| surface.properties.get("ingredient_rows"))
    else {
        panic!("Rhai collection rows were not published as a typed exposure array");
    };
    assert_eq!(rows.len(), 2);
    assert_eq!(
        app.world()
            .resource::<RuntimeUiForms>()
            .published_data_sources
            .get(&("factory-studio".to_owned(), "ingredient_rows".to_owned()))
            .map(Vec::len),
        Some(2),
        "the runtime UI must retain Twin-owned rows until their consumer mounts"
    );
    assert_eq!(
        collection_item_fields(&rows[1], "row_key").unwrap(),
        vec![
            ("material_field".to_owned(), "ingredient_2".to_owned()),
            ("row_key".to_owned(), "ingredient-2".to_owned()),
        ]
    );
    app.world_mut().trigger(SetRuntimeUiDataSource {
        merge: false,
        namespace: "factory-studio".to_owned(),
        source: "recipe_options".to_owned(),
        items: vec![BTreeMap::from([
            ("row_key".to_owned(), "Vanilla_r2".to_owned()),
            ("label".to_owned(), "Vanilla sugar · Rev 2".to_owned()),
            ("recipe_id".to_owned(), "Vanilla_r2".to_owned()),
        ])],
    });
    let exposures = app.world().resource::<EngineExposures>();
    let Some(ExposureValue::Array(options)) = exposures
        .surfaces
        .get("factory-studio")
        .and_then(|surface| surface.properties.get("recipe_options"))
    else {
        panic!("Twin data source rows were not published without a HUI collection host");
    };
    assert_eq!(options.len(), 1);
    assert_eq!(
        collection_item_fields(&options[0], "row_key").unwrap(),
        vec![
            ("label".to_owned(), "Vanilla sugar · Rev 2".to_owned()),
            ("recipe_id".to_owned(), "Vanilla_r2".to_owned()),
            ("row_key".to_owned(), "Vanilla_r2".to_owned()),
        ]
    );
    let published_revision = exposures.revision;

    app.world_mut().trigger(SetRuntimeUiDataSource {
        merge: false,
        namespace: "factory-studio".to_owned(),
        source: "ingredient_rows".to_owned(),
        items: vec![
            row("duplicate", "ingredient_1"),
            row("duplicate", "ingredient_2"),
        ],
    });
    app.world_mut().trigger(SetRuntimeUiDataSource {
        merge: false,
        namespace: "factory-studio".to_owned(),
        source: "undeclared_rows".to_owned(),
        items: Vec::new(),
    });
    assert_eq!(
        app.world().resource::<EngineExposures>().revision,
        published_revision,
        "invalid keys and undeclared sources must not change the published data"
    );

    app.world_mut()
        .resource_mut::<WorkspaceResource>()
        .active_twin = Some(TwinId::new(42));
    app.world_mut().trigger(SetRuntimeUiFormValues {
        form_id: "another_form".to_owned(),
        values: BTreeMap::from([("name".to_owned(), "another twin".to_owned())]),
    });
    assert!(
        !app.world()
            .resource::<EngineExposures>()
            .surfaces
            .get("factory-studio")
            .is_some_and(|surface| surface.properties.contains_key("ingredient_rows")),
        "changing active Twin ownership must retire the previous Twin's rows"
    );
}

#[test]
fn workspace_data_source_dropdown_is_resolved_from_twin_page_manifest() {
    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "surfaces":[{
                "id":"production-workspace",
                "namespace":"factory-workspace",
                "template":"ui/shell.html",
                "stylesheet":"ui/shell.css",
                "workspace":{
                    "host":"page-host",
                    "default_page":"week",
                    "pages":[
                        {
                            "id":"week",
                            "label":"Weekly plan",
                            "template":"ui/week.html",
                            "stylesheet":"ui/week.css",
                            "namespace":"factory-week",
                            "data_sources":[{"source":"recipe_options","key":"row_key"}],
                            "dropdowns":[{
                                "id":"recipe",
                                "trigger_action":"factory.recipe.toggle",
                                "source":"recipe_options",
                                "key":"row_key",
                                "label":"label",
                                "action":"action",
                                "width_px":360.0,
                                "max_height_px":320.0,
                                "search_hint":"Search recipes",
                                "parameters":{"recipe_key":"recipe_key"}
                            }]
                        },
                        {
                            "id":"run",
                            "label":"Line trial",
                            "template":"ui/run.html",
                            "stylesheet":"ui/run.css",
                            "namespace":"factory-run"
                        }
                    ]
                },
                "placement":{"mode":"window","anchor":"top_left","width":900,"height":640}
            }]
        }"#,
    )
    .expect("workspace dropdown manifest should parse");
    manifest
        .validate()
        .expect("workspace dropdown should validate");

    let mut state = RuntimeUiManifestState::default();
    state
        .scopes
        .insert(Some(TwinId::new(41)), Ok(Some(manifest)));
    assert_eq!(
        state
            .find_data_source(Some(TwinId::new(41)), "factory-week", "recipe_options")
            .unwrap(),
        Some(Some("row_key".to_owned()))
    );
    assert_eq!(
        state
            .find_data_source(Some(TwinId::new(41)), "factory-run", "recipe_options")
            .unwrap(),
        Some(None),
        "a page source must not leak into a different workspace page namespace"
    );
    assert_eq!(
        state
            .find_data_source(Some(TwinId::new(41)), "factory-week", "undeclared_rows")
            .unwrap(),
        Some(None),
        "a known manifest must distinguish an undeclared source from an unavailable manifest"
    );
}

#[test]
fn authored_data_source_payload_limits_are_enforced_before_publication() {
    use super::*;

    let too_many_rows = (0..129)
        .map(|index| BTreeMap::from([("row_key".to_owned(), format!("row-{index}"))]))
        .collect::<Vec<_>>();
    assert!(
        runtime_ui_data_source_value("row_key", &too_many_rows, DataSourceLimits::MOUNTED)
            .unwrap_err()
            .contains("at most 128")
    );

    let too_many_fields = BTreeMap::from_iter(
        std::iter::once(("row_key".to_owned(), "ingredient-1".to_owned()))
            .chain((0..32).map(|index| (format!("field-{index}"), "value".to_owned()))),
    );
    assert!(
        runtime_ui_data_source_value("row_key", &[too_many_fields], DataSourceLimits::MOUNTED)
            .unwrap_err()
            .contains("1 to 32 fields")
    );

    let oversized = BTreeMap::from([
        ("row_key".to_owned(), "ingredient-1".to_owned()),
        ("value".to_owned(), "x".repeat(2049)),
    ]);
    assert!(
        runtime_ui_data_source_value("row_key", &[oversized], DataSourceLimits::MOUNTED)
            .unwrap_err()
            .contains("exceeds 2048 characters")
    );

    let rows = |count: usize, value: &str| {
        (0..count)
            .map(|index| {
                BTreeMap::from([
                    ("row_key".to_owned(), format!("row-{index}")),
                    ("value".to_owned(), value.to_owned()),
                ])
            })
            .collect::<Vec<_>>()
    };
    let table = |rows: &[BTreeMap<String, String>]| {
        runtime_ui_data_source_value("row_key", rows, DataSourceLimits::TABLE)
    };
    assert!(table(&rows(10_000, "x")).is_ok());
    assert!(
        table(&rows(10_001, "x"))
            .unwrap_err()
            .contains("at most 10000 rows, not 10001")
    );
    assert!(
        table(&rows(5000, &"x".repeat(1000)))
            .unwrap_err()
            .contains("at most 4096 KiB")
    );
}

#[test]
fn merged_rows_replace_their_key_and_follow_the_last_row() {
    use super::*;

    let rows = |keys: &[(&str, &str)]| {
        let items: Vec<_> = keys
            .iter()
            .map(|(key, value)| {
                BTreeMap::from([
                    ("key".to_owned(), (*key).to_owned()),
                    ("value".to_owned(), (*value).to_owned()),
                ])
            })
            .collect();
        match runtime_ui_data_source_value("key", &items, DataSourceLimits::MOUNTED).unwrap() {
            ExposureValue::Array(rows) => rows,
            other => panic!("rows are an array, not {other:?}"),
        }
    };
    let published = rows(&[("a", "1"), ("b", "1")]);
    let merge =
        |limits| merge_data_source_rows("key", &published, rows(&[("c", "2"), ("a", "2")]), limits);
    assert_eq!(
        merge(DataSourceLimits::MOUNTED).unwrap(),
        rows(&[("a", "2"), ("b", "1"), ("c", "2")])
    );
    let small = DataSourceLimits { rows: 2, bytes: 64 };
    assert!(merge(small).unwrap_err().contains("at most 2 rows, not 3"));
    let short = DataSourceLimits { rows: 3, bytes: 16 };
    assert!(merge(short).is_err());
}

#[test]
fn only_a_source_that_tables_alone_show_may_be_long() {
    use super::*;

    let limits = |extra: &str, source: &str| {
        let manifest: RuntimeUiManifest = serde_json::from_str(&format!(
            r#"{{"kind":"lunco.runtime-ui-manifest.v1","surfaces":[{{"id":"s","title":"s","namespace":"s","interactive":true,
                "template":"t.html","stylesheet":"t.css","placement":{{"mode":"viewport"}},
                "data_sources":[{{"source":"rows","key":"key"}},{{"source":"other","key":"key"}}],
                "tables":[{{"id":"t","source":"rows","empty":"None","columns":[{{"field":"a","header":"A"}}]}}]{extra}}}]}}"#
        ))
        .unwrap();
        let mut state = RuntimeUiManifestState::default();
        state
            .scopes
            .insert(Some(TwinId::new(41)), Ok(Some(manifest)));
        state
            .data_source_limits(Some(TwinId::new(41)), "s", source)
            .unwrap()
    };
    assert_eq!(limits("", "rows"), DataSourceLimits::TABLE);
    assert_eq!(limits("", "other"), DataSourceLimits::MOUNTED);
    let diagram = r#","diagrams":[{"id":"d","nodes":"rows","wires":"other","kinds":{"k":{"width":10,"height":10,"template":"k.html"}}}]"#;
    assert_eq!(limits(diagram, "rows"), DataSourceLimits::MOUNTED);
}

#[test]
fn keyed_collection_reconciliation_reuses_rows_updates_fields_and_retires_removed_keys() {
    use super::*;

    let exposures = EngineExposures::default();
    let first_rows = runtime_ui_data_source_value(
        "row_key",
        &[
            BTreeMap::from([
                ("row_key".to_owned(), "ingredient-1".to_owned()),
                ("material_value".to_owned(), "Sugar".to_owned()),
            ]),
            BTreeMap::from([
                ("row_key".to_owned(), "ingredient-2".to_owned()),
                ("material_value".to_owned(), "Vanilla".to_owned()),
            ]),
        ],
        DataSourceLimits::MOUNTED,
    )
    .unwrap();
    let mut app = App::new();
    let mut workspace = WorkspaceResource::new();
    workspace.active_twin = Some(TwinId::new(41));
    app.insert_resource(exposures)
        .insert_resource(workspace)
        .insert_resource(RuntimeUiForms::default())
        .init_resource::<RuntimeUiDiagnostics>();
    let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
        r#"{
            "id":"factory-studio",
            "namespace":"factory-studio",
            "template":"ui/factory_studio.html",
            "stylesheet":"ui/factory_studio.css",
            "collections":[{
                "source":"ingredient_rows",
                "container":"ingredient-rows",
                "template":"ui/factory_ingredient_row.html",
                "key":"row_key"
            }],
            "placement":{"mode":"window","anchor":"top_left","offset":[0,0],"width":640,"height":900}
        }"#,
    )
    .unwrap();
    let mut surface =
        RuntimeUiSurface::from_definition(&definition, Handle::default(), Handle::default(), None)
            .unwrap();
    surface.mounted = true;
    let root = app
        .world_mut()
        .spawn((Node::default(), surface, Visibility::Visible))
        .id();
    let mut container_id = UiId::default();
    *container_id = "ingredient-rows".to_owned();
    let container = app
        .world_mut()
        .spawn((Node::default(), container_id, ChildOf(root)))
        .id();
    app.add_systems(Update, reconcile_runtime_ui_collections);
    app.update();
    assert!(
        app.world()
            .get::<RuntimeUiScrollIntoViewPending>(container)
            .is_none(),
        "an empty host may mount before its initial collection snapshot arrives"
    );
    app.world_mut()
        .resource_mut::<EngineExposures>()
        .writer("factory-studio")
        .property("ingredient_rows", first_rows);
    app.update();
    assert!(
        app.world()
            .get::<RuntimeUiScrollIntoViewPending>(container)
            .is_none(),
        "the first published snapshot must not move the form away from its authored start"
    );

    let mut query = app
        .world_mut()
        .query::<(Entity, &RuntimeUiCollectionRow, &TemplateProperties)>();
    let initial = query
        .iter(app.world())
        .map(|(entity, row, properties)| {
            (
                row.key.clone(),
                (entity, properties.get("material_value").cloned()),
            )
        })
        .collect::<HashMap<_, _>>();
    assert_eq!(initial.len(), 2);
    let retained_second = initial["ingredient-2"].0;

    let next_rows = runtime_ui_data_source_value(
        "row_key",
        &[
            BTreeMap::from([
                ("row_key".to_owned(), "ingredient-2".to_owned()),
                ("material_value".to_owned(), "Cocoa".to_owned()),
            ]),
            BTreeMap::from([
                ("row_key".to_owned(), "ingredient-3".to_owned()),
                ("material_value".to_owned(), "Milk".to_owned()),
            ]),
        ],
        DataSourceLimits::MOUNTED,
    )
    .unwrap();
    app.world_mut()
        .resource_mut::<EngineExposures>()
        .writer("factory-studio")
        .property("ingredient_rows", next_rows);
    app.update();

    let updated = query
        .iter(app.world())
        .map(|(entity, row, properties)| {
            (
                row.key.clone(),
                (entity, properties.get("material_value").cloned()),
            )
        })
        .collect::<HashMap<_, _>>();
    assert_eq!(updated.len(), 2);
    assert!(!updated.contains_key("ingredient-1"));
    assert_eq!(updated["ingredient-2"].0, retained_second);
    assert_eq!(updated["ingredient-2"].1.as_deref(), Some("Cocoa"));
    assert!(updated.contains_key("ingredient-3"));
    assert_eq!(
        app.world().get::<Children>(container).map(Children::len),
        Some(2),
        "the retained host should contain exactly the current ordered rows"
    );
    let scroll_target = app
        .world()
        .get::<RuntimeUiScrollIntoViewPending>(container)
        .expect("an added row should be revealed after the next layout")
        .target;
    assert_eq!(
        app.world()
            .get::<RuntimeUiCollectionRow>(scroll_target)
            .map(|row| row.key.as_str()),
        Some("ingredient-3")
    );

    // A settled collection must not report hierarchy or row changes:
    // change-driven layout, propagation and validation consume them.
    let settled_since = app.world_mut().change_tick();
    app.update();
    let host = app.world().entity(container);
    assert!(
        !host
            .get_ref::<Children>()
            .expect("host keeps its rows")
            .last_changed()
            .is_newer_than(settled_since, app.world().read_change_tick()),
        "an unchanged collection must not rewrite its host's children"
    );
    for (entity, _, _) in query.iter(app.world()) {
        assert!(
            !app.world()
                .entity(entity)
                .get_ref::<RuntimeUiCollectionRow>()
                .expect("row keeps its identity")
                .last_changed()
                .is_newer_than(settled_since, app.world().read_change_tick()),
            "an unchanged row must not be rewritten"
        );
    }

    // Several rows appended together are revealed from the first of them.
    let records: Vec<_> = [
        "ingredient-2",
        "ingredient-3",
        "ingredient-4",
        "ingredient-5",
    ]
    .iter()
    .map(|key| BTreeMap::from([("row_key".to_owned(), (*key).to_owned())]))
    .collect();
    let rows =
        runtime_ui_data_source_value("row_key", &records, DataSourceLimits::MOUNTED).unwrap();
    app.world_mut()
        .resource_mut::<EngineExposures>()
        .writer("factory-studio")
        .property("ingredient_rows", rows);
    app.update();
    let target = app
        .world()
        .get::<RuntimeUiScrollIntoViewPending>(container)
        .expect("appended rows should be revealed")
        .target;
    assert_eq!(
        app.world()
            .get::<RuntimeUiCollectionRow>(target)
            .map(|row| row.key.as_str()),
        Some("ingredient-4")
    );

    // Only a row appended to rows that stay is revealed: one inserted above them, or
    // a list replaced as a whole, leaves the form where the user put it.
    for keys in [
        ["ingredient-0", "ingredient-2", "ingredient-3"].as_slice(),
        ["other-1", "other-2"].as_slice(),
        ["ingredient-2", "ingredient-3"].as_slice(),
    ] {
        app.world_mut()
            .entity_mut(container)
            .remove::<RuntimeUiScrollIntoViewPending>();
        let records: Vec<_> = keys
            .iter()
            .map(|key| BTreeMap::from([("row_key".to_owned(), (*key).to_owned())]))
            .collect();
        let rows =
            runtime_ui_data_source_value("row_key", &records, DataSourceLimits::MOUNTED).unwrap();
        app.world_mut()
            .resource_mut::<EngineExposures>()
            .writer("factory-studio")
            .property("ingredient_rows", rows);
        app.update();
        assert!(
            app.world()
                .get::<RuntimeUiScrollIntoViewPending>(container)
                .is_none(),
            "{keys:?} must not scroll the form"
        );
    }

    // Reordering the same keys is still a hierarchy change.
    let reordered = runtime_ui_data_source_value(
        "row_key",
        &[
            BTreeMap::from([
                ("row_key".to_owned(), "ingredient-3".to_owned()),
                ("material_value".to_owned(), "Milk".to_owned()),
            ]),
            BTreeMap::from([
                ("row_key".to_owned(), "ingredient-2".to_owned()),
                ("material_value".to_owned(), "Cocoa".to_owned()),
            ]),
        ],
        DataSourceLimits::MOUNTED,
    )
    .unwrap();
    app.world_mut()
        .resource_mut::<EngineExposures>()
        .writer("factory-studio")
        .property("ingredient_rows", reordered);
    app.update();
    let order = app
        .world()
        .get::<Children>(container)
        .expect("host keeps its rows")
        .iter()
        .map(|row| {
            app.world()
                .get::<RuntimeUiCollectionRow>(row)
                .map(|row| row.key.clone())
        })
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        [
            Some("ingredient-3".to_owned()),
            Some("ingredient-2".to_owned())
        ]
    );
}

#[test]
fn pre_mount_collection_snapshot_survives_exposure_rebuild_and_is_twin_scoped() {
    use super::*;

    let mut exposures = EngineExposures::default();
    exposures
        .writer("factory-studio")
        .property("status", ExposureValue::Text("ready".to_owned()));
    exposures
        .writer("factory-studio")
        .remove_property("ingredient_rows");

    let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
        r#"{
            "id":"factory-studio",
            "namespace":"factory-studio",
            "template":"ui/factory_studio.html",
            "stylesheet":"ui/factory_studio.css",
            "collections":[{
                "source":"ingredient_rows",
                "container":"ingredient-rows",
                "template":"ui/factory_ingredient_row.html",
                "key":"row_key"
            }],
            "placement":{"mode":"window","anchor":"top_left","offset":[0,0],"width":640,"height":900}
        }"#,
    )
    .unwrap();
    let mut surface =
        RuntimeUiSurface::from_definition(&definition, Handle::default(), Handle::default(), None)
            .unwrap();
    surface.mounted = true;

    let items = vec![
        BTreeMap::from([
            ("row_key".to_owned(), "ingredient-1".to_owned()),
            ("material_value".to_owned(), "Sugar".to_owned()),
        ]),
        BTreeMap::from([
            ("row_key".to_owned(), "ingredient-2".to_owned()),
            ("material_value".to_owned(), "Vanilla".to_owned()),
        ]),
    ];
    let ExposureValue::Array(rows) =
        runtime_ui_data_source_value("row_key", &items, DataSourceLimits::MOUNTED).unwrap()
    else {
        unreachable!("validated collection snapshots are arrays")
    };
    let mut forms = RuntimeUiForms::default();
    forms.owner_twin_id = Some(41);
    forms.published_data_sources.insert(
        ("factory-studio".to_owned(), "ingredient_rows".to_owned()),
        rows,
    );

    let mut workspace = WorkspaceResource::new();
    workspace.active_twin = Some(TwinId::new(41));
    let mut app = App::new();
    app.insert_resource(exposures)
        .insert_resource(forms)
        .insert_resource(workspace)
        .init_resource::<RuntimeUiDiagnostics>();
    let root = app
        .world_mut()
        .spawn((Node::default(), surface, Visibility::Visible))
        .id();
    let mut container_id = UiId::default();
    *container_id = "ingredient-rows".to_owned();
    let container = app
        .world_mut()
        .spawn((Node::default(), container_id, ChildOf(root)))
        .id();
    app.add_systems(Update, reconcile_runtime_ui_collections);
    app.update();

    let mut query = app
        .world_mut()
        .query::<(Entity, &RuntimeUiCollectionRow, &TemplateProperties)>();
    let mounted_rows = query.iter(app.world()).collect::<Vec<_>>();
    assert_eq!(mounted_rows.len(), 2);
    assert!(mounted_rows.iter().any(|(_, row, properties)| {
        row.key == "ingredient-2"
            && properties.get("material_value").map(String::as_str) == Some("Vanilla")
    }));
    assert_eq!(
        app.world().get::<Children>(container).map(Children::len),
        Some(2),
        "cached rows must mount even after the exposure snapshot is rebuilt"
    );
    assert!(
        app.world()
            .get::<RuntimeUiScrollIntoViewPending>(container)
            .is_none(),
        "initial collection mounting should preserve the authored top-of-form view"
    );

    app.world_mut()
        .resource_mut::<WorkspaceResource>()
        .active_twin = Some(TwinId::new(42));
    app.update();
    assert!(query.iter(app.world()).next().is_none());
    assert_eq!(
        app.world().get::<Children>(container).map(Children::len),
        None,
        "cached collection rows must not leak into a different active Twin"
    );
}

#[test]
fn authored_html_class_tags_update_flair_class_lists() {
    use super::*;

    let mut app = App::new();
    app.add_systems(Update, sync_runtime_ui_html_classes);
    let mut tags = Tags::default();
    tags.insert("class".to_owned(), "section-title muted".to_owned());
    let entity = app.world_mut().spawn(tags).id();

    app.update();
    assert_eq!(
        app.world().get::<ClassList>(entity),
        Some(&ClassList::new("section-title muted"))
    );

    app.world_mut()
        .get_mut::<Tags>(entity)
        .unwrap()
        .insert("class".to_owned(), "field-label".to_owned());
    app.update();
    assert_eq!(
        app.world().get::<ClassList>(entity),
        Some(&ClassList::new("field-label"))
    );

    app.world_mut()
        .get_mut::<Tags>(entity)
        .unwrap()
        .remove("class");
    app.update();
    assert!(app.world().get::<ClassList>(entity).is_none());
}

#[test]
fn queued_class_sync_tolerates_template_teardown() {
    use super::*;

    let mut app = App::new();
    let mut tags = Tags::default();
    tags.insert("class".to_owned(), "section-title".to_owned());
    let entity = app.world_mut().spawn(tags).id();
    app.add_systems(
        Update,
        (
            move |mut commands: Commands| {
                commands.entity(entity).despawn();
            },
            sync_runtime_ui_html_classes,
        )
            .chain_ignore_deferred(),
    );
    app.update();
    assert!(app.world().get_entity(entity).is_err());
}

#[test]
fn authored_action_includes_current_form_values_and_button_tags() {
    use super::*;
    let mut tags = Tags::default();
    tags.insert("action".to_owned(), "factory.recipe.choose".to_owned());
    tags.insert("ui_form".to_owned(), "factory_recipe".to_owned());
    tags.insert("field".to_owned(), "mixer".to_owned());
    tags.insert("value".to_owned(), "Paddle".to_owned());
    tags.insert("index".to_owned(), "4".to_owned());
    let values = BTreeMap::from([
        ("product_name".to_owned(), "Cocoa drink".to_owned()),
        ("ingredient_count".to_owned(), "3".to_owned()),
    ]);

    let parameters = runtime_ui_action_parameters(&tags, Some(&values));
    assert_eq!(
        parameters.get("ui_form").and_then(HookValue::as_str),
        Some("factory_recipe")
    );
    assert_eq!(
        parameters.get("field").and_then(HookValue::as_str),
        Some("mixer")
    );
    assert_eq!(
        parameters.get("value").and_then(HookValue::as_str),
        Some("Paddle")
    );
    assert_eq!(
        parameters.get("index").and_then(HookValue::as_str),
        Some("4")
    );
    assert!(parameters.get("action").is_none());
    let fields = parameters.get("fields").unwrap();
    assert_eq!(
        fields.get("product_name").and_then(HookValue::as_str),
        Some("Cocoa drink")
    );
    assert_eq!(
        fields.get("ingredient_count").and_then(HookValue::as_str),
        Some("3")
    );
}

#[test]
fn a_scene_without_a_twin_owns_its_forms_until_it_closes() {
    let mut app = App::new();
    app.init_resource::<RuntimeUiForms>()
        .init_resource::<lunco_core::CommandResults>()
        .init_resource::<lunco_core::ActiveCommandId>()
        .add_observer(on_set_runtime_ui_form_values)
        .add_systems(lunco_core::SceneTeardown, retire_scene_ui_content)
        .add_systems(Update, update_runtime_ui_form_text);
    let mut tags = Tags::default();
    tags.insert("ui_form".to_owned(), "navigation".to_owned());
    tags.insert("ui_value".to_owned(), "unit".to_owned());
    let label = app.world_mut().spawn((tags, Text::new("none"))).id();

    app.world_mut().trigger(SetRuntimeUiFormValues {
        form_id: "navigation".to_owned(),
        values: BTreeMap::from([("unit".to_owned(), "Scout".to_owned())]),
    });
    app.world_mut().flush();
    app.update();
    assert_eq!(app.world().get::<Text>(label).unwrap().0, "Scout");

    app.world_mut().run_schedule(lunco_core::SceneTeardown);
    assert_eq!(
        app.world()
            .resource::<RuntimeUiForms>()
            .owner("navigation", None),
        None
    );
}

#[test]
fn authored_value_and_status_labels_follow_the_active_twins_form() {
    use super::*;
    let mut app = App::new();
    let mut workspace = WorkspaceResource::new();
    workspace.active_twin = Some(TwinId::new(23));
    app.insert_resource(workspace);
    let mut forms = RuntimeUiForms {
        owner_twin_id: Some(23),
        ..default()
    };
    forms.forms.insert(
        "factory_recipe".to_owned(),
        RuntimeUiFormState {
            values: BTreeMap::from([("mixer".to_owned(), "Paddle".to_owned())]),
            status: "Ready to run".to_owned(),
            ..default()
        },
    );
    app.insert_resource(forms);

    let mut value_tags = Tags::default();
    value_tags.insert("ui_form".to_owned(), "factory_recipe".to_owned());
    value_tags.insert("ui_value".to_owned(), "mixer".to_owned());
    let value_label = app
        .world_mut()
        .spawn((value_tags, Text::new("old mixer")))
        .id();
    let mut status_tags = Tags::default();
    status_tags.insert("ui_form".to_owned(), "factory_recipe".to_owned());
    status_tags.insert("ui_status".to_owned(), "true".to_owned());
    let status_label = app
        .world_mut()
        .spawn((status_tags, Text::new("old status")))
        .id();

    app.add_systems(Update, update_runtime_ui_form_text);
    app.update();

    assert_eq!(app.world().get::<Text>(value_label).unwrap().0, "Paddle");
    assert_eq!(
        app.world().get::<Text>(status_label).unwrap().0,
        "Ready to run"
    );
}

#[test]
fn authored_text_inputs_round_trip_form_values_only_for_the_active_twin() {
    use super::*;
    let mut app = App::new();
    let mut workspace = WorkspaceResource::new();
    workspace.active_twin = Some(TwinId::new(23));
    app.insert_resource(workspace);
    let mut forms = RuntimeUiForms {
        owner_twin_id: Some(23),
        ..default()
    };
    forms.forms.insert(
        "factory_recipe".to_owned(),
        RuntimeUiFormState {
            values: BTreeMap::from([("fraction_1".to_owned(), "0.5".to_owned())]),
            ..default()
        },
    );
    app.insert_resource(forms);
    let input = RuntimeUiTextInput {
        owner_twin_id: Some(23),
        form_id: "factory_recipe".to_owned(),
        field_id: "fraction_1".to_owned(),
        reported: String::new(),
    };
    let entity = app
        .world_mut()
        .spawn((input, EditableText::new("0.6")))
        .id();
    app.add_systems(PostUpdate, store_runtime_ui_form_input_changes);

    app.update();
    assert_eq!(
        app.world().resource::<RuntimeUiForms>().forms["factory_recipe"].values["fraction_1"],
        "0.6"
    );

    app.world_mut()
        .resource_mut::<WorkspaceResource>()
        .active_twin = Some(TwinId::new(24));
    app.world_mut()
        .get_mut::<EditableText>(entity)
        .unwrap()
        .editor_mut()
        .set_text("0.9");
    app.update();
    assert_eq!(
        app.world().resource::<RuntimeUiForms>().forms["factory_recipe"].values["fraction_1"],
        "0.6",
        "a retained input from the outgoing Twin must not update the next Twin's form"
    );
}

#[test]
fn authored_input_fields_receive_text_input_and_pointer_focus_components() {
    use super::*;

    let mut app = App::new();
    let mut workspace = WorkspaceResource::new();
    workspace.active_twin = Some(TwinId::new(23));
    app.insert_resource(workspace);
    let mut forms = RuntimeUiForms {
        owner_twin_id: Some(23),
        ..default()
    };
    forms.forms.insert(
        "factory_recipe".to_owned(),
        RuntimeUiFormState {
            values: BTreeMap::from([
                ("ingredient_count".to_owned(), "2".to_owned()),
                ("legacy_field".to_owned(), "Authored value".to_owned()),
            ]),
            ..default()
        },
    );
    app.insert_resource(forms);

    let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
        r#"{
            "id":"factory-studio",
            "namespace":"factory-studio",
            "template":"ui/factory_studio.html",
            "stylesheet":"ui/factory_studio.css",
            "interactive":true,
            "placement":{"mode":"window","anchor":"top_left","offset":[18,64],"width":560,"height":880}
        }"#,
    )
    .unwrap();
    let mut surface =
        RuntimeUiSurface::from_definition(&definition, Handle::default(), Handle::default(), None)
            .unwrap();
    surface.mounted = true;
    let root = app.world_mut().spawn(surface).id();
    let mut tags = Tags::default();
    tags.insert("ui_form".to_owned(), "factory_recipe".to_owned());
    tags.insert("ui_field".to_owned(), "ingredient_count".to_owned());
    tags.insert("ui_tab_index".to_owned(), "3".to_owned());
    let field = app
        .world_mut()
        .spawn((
            tags,
            TemplateProperties::default()
                .with("type", "number")
                .with("value", "2"),
            ChildOf(root),
        ))
        .id();
    let mut legacy_tags = Tags::default();
    legacy_tags.insert("ui_form".to_owned(), "factory_recipe".to_owned());
    legacy_tags.insert("ui_field".to_owned(), "legacy_field".to_owned());
    legacy_tags.insert("ui_input".to_owned(), "text".to_owned());
    let legacy_field = app
        .world_mut()
        .spawn((Text::new("Fallback"), legacy_tags, ChildOf(root)))
        .id();
    app.add_systems(Update, attach_runtime_ui_text_inputs);

    app.update();

    assert!(
        app.world()
            .get::<bevy_ui_widgets::TextInput>(field)
            .is_some()
    );
    assert!(app.world().get::<Pickable>(field).is_some());
    assert!(
        app.world().get::<Text>(field).is_none(),
        "editable inputs must not enter Bevy's competing static text layout pipeline"
    );
    assert!(app.world().get::<TextFont>(field).is_some());
    assert!(app.world().get::<TextColor>(field).is_some());
    assert_eq!(
        app.world()
            .get::<EditableText>(legacy_field)
            .unwrap()
            .value(),
        "Authored value"
    );
    assert!(app.world().get::<Text>(legacy_field).is_none());
    assert!(
        app.world()
            .get::<bevy::ui::TextNodeFlags>(legacy_field)
            .is_none()
    );
    assert_eq!(
        app.world()
            .get::<bevy::text::TextCursorStyle>(field)
            .unwrap()
            .color,
        bevy_color(lunco_theme::Theme::default().tokens.accent),
        "native inputs need a caret in the theme accent"
    );
    assert_eq!(app.world().get::<EditableText>(field).unwrap().value(), "2");
    assert_eq!(
        app.world()
            .get::<bevy::input_focus::tab_navigation::TabIndex>(field),
        Some(&bevy::input_focus::tab_navigation::TabIndex(3))
    );
}

#[test]
fn collection_template_inputs_resolve_dynamic_tags_and_form_values() {
    use super::*;

    struct TestAssetLoader;
    impl bevy_hui::prelude::AssetLoadAdaptor for TestAssetLoader {
        fn load<'a, A: Asset>(
            &mut self,
            _path: impl Into<bevy::asset::AssetPath<'a>>,
        ) -> Handle<A> {
            Handle::default()
        }
    }

    let (_, template) = bevy_hui::prelude::parse_template::<
        bevy_hui::prelude::VerboseHtmlError<'_>,
    >(
        br#"<template><node><input tag:ui_form="factory_recipe" tag:ui_field="{field}" tag:ui_tab_index="{tab}" type="text" /></node></template>"#,
        &mut TestAssetLoader,
    )
    .expect("collection input fixture should parse");

    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), bevy_hui::HuiPlugin));
    app.init_asset::<TextureAtlasLayout>();
    app.world_mut()
        .resource_mut::<bevy_hui::prelude::ComponentBindings>()
        .register("input", |mut entity| {
            entity.insert((Node::default(), HtmlStyle::default(), RuntimeUiHtmlInput));
        });
    app.add_systems(
        Update,
        resolve_runtime_ui_html_input_attributes.after(bevy_hui::HuiSystems::Build),
    );
    app.add_systems(
        Update,
        attach_runtime_ui_text_inputs.after(resolve_runtime_ui_html_input_attributes),
    );

    let mut workspace = WorkspaceResource::new();
    workspace.active_twin = Some(TwinId::new(71));
    app.insert_resource(workspace);
    let mut forms = RuntimeUiForms {
        owner_twin_id: Some(71),
        ..default()
    };
    forms.forms.insert(
        "factory_recipe".to_owned(),
        RuntimeUiFormState {
            values: BTreeMap::from([("ingredient_1".to_owned(), "Sugar".to_owned())]),
            ..default()
        },
    );
    app.insert_resource(forms);

    let template_handle = app
        .world_mut()
        .resource_mut::<Assets<HtmlTemplate>>()
        .add(template);
    let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
        r#"{
            "id":"factory-studio",
            "namespace":"factory-studio",
            "template":"ui/factory_studio.html",
            "stylesheet":"ui/factory_studio.css",
            "interactive":true,
            "placement":{"mode":"window","anchor":"top_left","offset":[0,0],"width":560,"height":640}
        }"#,
    )
    .unwrap();
    let mut surface =
        RuntimeUiSurface::from_definition(&definition, Handle::default(), Handle::default(), None)
            .unwrap();
    surface.mounted = true;
    let surface_root = app.world_mut().spawn((Node::default(), surface)).id();
    app.world_mut().spawn((
        Node::default(),
        HtmlNode(template_handle),
        TemplateProperties::default()
            .with("field", "ingredient_1")
            .with("tab", "3"),
        RuntimeUiCollectionRow {
            template: Handle::default(),
            host: surface_root,
            key: "ingredient-1".to_owned(),
            property_names: vec!["field".to_owned(), "tab".to_owned()],
        },
        ChildOf(surface_root),
    ));

    app.update();

    let inputs = {
        let mut query = app
            .world_mut()
            .query_filtered::<Entity, With<RuntimeUiHtmlInput>>();
        query.iter(app.world()).collect::<Vec<_>>()
    };
    assert_eq!(inputs.len(), 1, "HUI should mount one authored input");
    let input = inputs[0];
    let tags = app.world().get::<Tags>(input).unwrap();
    assert_eq!(
        tags.tags().get("ui_field").map(String::as_str),
        Some("ingredient_1")
    );
    assert_eq!(
        app.world()
            .get::<bevy::input_focus::tab_navigation::TabIndex>(input),
        Some(&bevy::input_focus::tab_navigation::TabIndex(3))
    );
    assert_eq!(
        app.world().get::<EditableText>(input).unwrap().value(),
        "Sugar"
    );
    assert!(
        app.world()
            .get::<bevy_ui_widgets::TextInput>(input)
            .is_some()
    );

    // A later value of the row reaches the mounted input too.
    let row = **app.world().get::<TemplateScope>(input).unwrap();
    let mut properties = app.world_mut().get_mut::<TemplateProperties>(row).unwrap();
    properties.set("field", "ingredient_2");
    compile_runtime_ui_context(app.world_mut(), row);
    app.update();
    let tags = app.world().get::<Tags>(input).unwrap();
    assert_eq!(
        tags.tags().get("ui_field").map(String::as_str),
        Some("ingredient_2")
    );
}

#[test]
fn form_value_commands_project_back_into_retained_text_inputs() {
    use super::*;
    let mut app = App::new();
    let mut workspace = WorkspaceResource::new();
    workspace.active_twin = Some(TwinId::new(23));
    app.insert_resource(workspace);
    let mut forms = RuntimeUiForms {
        owner_twin_id: Some(23),
        ..default()
    };
    forms.forms.insert(
        "factory_recipe".to_owned(),
        RuntimeUiFormState {
            values: BTreeMap::from([("batch_kg".to_owned(), "750.0".to_owned())]),
            pending_fields: HashSet::from(["batch_kg".to_owned()]),
            ..default()
        },
    );
    app.insert_resource(forms);
    let entity = app
        .world_mut()
        .spawn((
            RuntimeUiTextInput {
                owner_twin_id: Some(23),
                form_id: "factory_recipe".to_owned(),
                field_id: "batch_kg".to_owned(),
                reported: String::new(),
            },
            EditableText::new("1000.0"),
        ))
        .id();
    // A layout/write-back pass can run between the command and projection.
    app.add_systems(PreUpdate, store_runtime_ui_form_input_changes);
    app.add_systems(Update, apply_runtime_ui_form_values);
    app.update();

    assert_eq!(
        app.world().get::<EditableText>(entity).unwrap().value(),
        "750.0"
    );
    assert!(
        app.world().resource::<RuntimeUiForms>().forms["factory_recipe"]
            .pending_fields
            .is_empty()
    );
}

#[test]
fn a_pending_descendant_image_invalidates_a_previously_ready_surface() {
    use super::*;
    let mut app = App::new();
    app.init_resource::<lunco_status_core::status_bus::StatusBus>();
    app.init_resource::<RuntimeUiPresentationGeneration>();
    let mut exposures = EngineExposures::default();
    exposures.writer("camera-view").visible(true);
    app.insert_resource(exposures);
    app.insert_resource(RuntimeUiRecordingContract {
        required_namespaces: HashSet::from(["camera-view".to_owned()]),
        ..Default::default()
    });
    let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
        r#"{
        "id":"camera-view", "namespace":"camera-view", "template":"ui/a.html",
        "stylesheet":"ui/a.css", "placement":{"mode":"viewport"}
    }"#,
    )
    .unwrap();
    let mut surface =
        RuntimeUiSurface::from_definition(&definition, Handle::default(), Handle::default(), None)
            .unwrap();
    surface.presentation_ready = true;
    let root = app.world_mut().spawn((surface, Visibility::Visible)).id();
    let container = app.world_mut().spawn(ChildOf(root)).id();
    app.world_mut().spawn((
        ChildOf(container),
        RuntimeUiImagePending("camera view 1 has no source".into()),
    ));
    app.add_systems(Update, report_runtime_ui_readiness);
    app.update();
    assert!(
        !app.world()
            .get::<RuntimeUiSurface>(root)
            .unwrap()
            .presentation_ready,
        "a ready latch must not admit a recording after a descendant image becomes unavailable"
    );
}

#[test]
fn perspective_filter_accepts_one_or_many_and_rejects_ambiguous_lists() {
    use super::*;
    let active = Some("twin/report-analysis");
    for json in [
        r#""twin/report-analysis""#,
        r#"["sandbox_view","twin/report-analysis"]"#,
    ] {
        let filter: RuntimeUiPerspectiveFilter = serde_json::from_str(json).unwrap();
        assert!(filter.validates().is_ok());
        assert!(filter.allows(active));
        assert!(!filter.allows(None));
    }
    let other: RuntimeUiPerspectiveFilter = serde_json::from_str(r#""sandbox_view""#).unwrap();
    assert!(!other.allows(active));
    for json in [
        r#"[]"#,
        r#"["", "sandbox_view"]"#,
        r#"["sandbox_view","sandbox_view"]"#,
    ] {
        let filter: RuntimeUiPerspectiveFilter = serde_json::from_str(json).unwrap();
        assert!(filter.validates().is_err());
    }
}

#[test]
fn hui_rebuild_preserves_retained_runtime_styles_only() {
    use super::*;
    let mut app = App::new();
    app.add_plugins((MinimalPlugins, AssetPlugin::default(), bevy_hui::HuiPlugin));
    app.init_asset::<TextureAtlasLayout>();
    install_runtime_ui_style_handoff(&mut app);
    let definition: RuntimeUiSurfaceDefinition = serde_json::from_str(
        r#"{
        "id":"retained", "namespace":"retained", "template":"ui/a.html",
        "stylesheet":"ui/a.css", "placement":{"mode":"viewport"}
    }"#,
    )
    .unwrap();
    let root = app
        .world_mut()
        .spawn(
            RuntimeUiSurface::from_definition(
                &definition,
                Handle::default(),
                Handle::default(),
                None,
            )
            .unwrap(),
        )
        .id();
    let styled = Node {
        width: Val::Px(321.0),
        ..default()
    };
    let runtime = app
        .world_mut()
        .spawn((styled.clone(), HtmlStyle::default(), ChildOf(root)))
        .id();
    let unrelated = app.world_mut().spawn((styled, HtmlStyle::default())).id();
    app.update();
    assert_eq!(
        app.world().get::<Node>(runtime).unwrap().width,
        Val::Px(321.0)
    );
    assert!(app.world().get::<RuntimeUiTemplateStyle>(runtime).is_some());
    assert!(app.world().get::<HtmlStyle>(runtime).is_none());
    assert_eq!(app.world().get::<Node>(unrelated).unwrap().width, Val::Auto);
    assert!(app.world().get::<HtmlStyle>(unrelated).is_some());
}

#[test]
fn deferred_action_scope_preserves_an_explicitly_empty_workspace() {
    let scope = super::RuntimeUiActionScope::capture(None, None);
    assert!(scope.validate(None, None).is_ok());
    let outgoing = super::RuntimeUiActionScope {
        owner_twin_id: Some(17),
        application: false,
        lifetime: lunco_core::InteractionLifetime::Owner,
    };
    assert!(outgoing.validate(None, None).is_err());
    let mut incoming = lunco_workspace::WorkspaceResource::new();
    incoming.active_twin = Some(lunco_workspace::TwinId::new(23));
    assert!(scope.validate(Some(&incoming), None).is_err());
    assert!(outgoing.validate(Some(&incoming), None).is_err());
    let application = super::RuntimeUiActionScope::application();
    assert!(application.validate(Some(&incoming), None).is_ok());
    assert_eq!(application.owner_twin_id, None);
}

#[test]
fn workspace_layer_preserves_reserved_application_surfaces() {
    let parse = |text: &str| -> super::RuntimeUiManifest {
        super::parse_runtime_ui_manifest("test manifest", text).unwrap()
    };
    let application = parse(
        r#"{
        "kind":"lunco.runtime-ui-manifest.v1","surfaces":[
          {"id":"global","owner":"application","namespace":"global-state","template":"global.html","stylesheet":"a.css","placement":{"mode":"viewport"}},
          {"id":"prompt","owner":"system","namespace":"prompt-state","template":"prompt.html","stylesheet":"a.css","interactive":true,"placement":{"mode":"viewport"},
           "actions":[{"callback":"prompt_approve","action":"approve"}]},
          {"id":"local","namespace":"local-state","template":"local.html","stylesheet":"a.css","placement":{"mode":"viewport"}}
        ]}"#,
    );
    let workspace = parse(
        r#"{
        "kind":"lunco.runtime-ui-manifest.v1","surfaces":[
          {"id":"local","namespace":"local-state","template":"edited.html","stylesheet":"a.css","placement":{"mode":"viewport"}}
        ]}"#,
    );
    let mut merged = application.clone();
    merged.apply_workspace_layer(&workspace).unwrap();
    assert_eq!(merged.surfaces[0].template, "global.html");
    assert_eq!(merged.surfaces[2].template, "edited.html");
    for (id, owner, namespace) in [
        ("global", "workspace", "other"),
        ("other", "workspace", "global-state"),
        ("other", "application", "other"),
        ("prompt", "workspace", "other"),
        ("other", "workspace", "prompt-state"),
        ("other", "system", "other"),
    ] {
        let source = format!(
            r#"{{
            "kind":"lunco.runtime-ui-manifest.v1","surfaces":[
              {{"id":"{id}","owner":"{owner}","namespace":"{namespace}","template":"twin.html","stylesheet":"a.css","placement":{{"mode":"viewport"}}}}
            ]}}"#
        );
        let layer = parse(&source);
        assert!(application.clone().apply_workspace_layer(&layer).is_err());
    }
    // Callbacks share one table, so a Twin's must not replace the application's.
    let hijack = parse(
        r#"{
        "kind":"lunco.runtime-ui-manifest.v1","surfaces":[
          {"id":"other","namespace":"other","template":"twin.html","stylesheet":"a.css","interactive":true,"placement":{"mode":"viewport"},
           "actions":[{"callback":"prompt_approve","action":"nothing"}]}
        ]}"#,
    );
    let error = application
        .clone()
        .apply_workspace_layer(&hijack)
        .unwrap_err();
    assert!(error.contains("callback"), "{error}");
}

use super::*;
use bevy::camera::NormalizedRenderTarget;
use bevy::ecs::system::RunSystemOnce;
use bevy::picking::pointer::{Location, PointerId};
use lunco_workbench_core::scene_pick::EguiPointerState;

struct TestRuntimeUiRecordingPolicy;

impl lunco_hooks::ScriptHook for TestRuntimeUiRecordingPolicy {
    fn invoke(&self, invocation: &lunco_hooks::HookInvocation<'_>) -> lunco_hooks::HookResult {
        let context = invocation.context;
        if context.route
            != Some(lunco_core::RuntimeRoute::application(
                lunco_core::RuntimeCycle::Ui,
            ))
            || context.phase != lunco_core::RuntimePhase::Preparation
            || context.clock != lunco_core::RuntimeClock::Application
            || context.time_seconds.is_none()
            || context.delta_seconds.is_none()
            || context.sequence.is_some()
            || context.producer.is_some()
            || context.validate().is_err()
        {
            return Err(lunco_hooks::HookError(
                "runtime UI recording policy requires Application/Ui/Preparation context".into(),
            ));
        }
        let facts = invocation
            .args
            .first()
            .ok_or_else(|| lunco_hooks::HookError("missing recording facts".into()))?;
        let recording_active = facts.get("recording_active").and_then(HookValue::as_bool);
        let visible_surface_ids = facts.get("visible_surface_ids");
        if recording_active != Some(true) {
            return Err(lunco_hooks::HookError(
                "runtime UI recording facts require an active recording".into(),
            ));
        }
        match visible_surface_ids {
            Some(HookValue::Array(ids)) => Ok(HookValue::Array(ids.clone())),
            _ => Err(lunco_hooks::HookError(
                "missing visible surface candidates".into(),
            )),
        }
    }
}

fn install_runtime_ui_recording_test_policy(app: &mut App) {
    app.world_mut()
        .get_resource_or_init::<lunco_hooks::HookRegistry>()
        .register(lunco_hooks::RegisteredHook {
            id: "runtime.ui.recording".into(),
            backend: "test".into(),
            deterministic: false,
            hook: std::sync::Arc::new(TestRuntimeUiRecordingPolicy),
        });
}

#[test]
fn runtime_ui_recording_policy_receives_owner_ui_context() {
    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "kind": "lunco.runtime-ui-manifest.v1",
            "surfaces": [{
                "id": "capture",
                "template": "ui/capture.html",
                "stylesheet": "ui/capture.css",
                "namespace": "capture-surface",
                "placement": {"mode": "viewport"}
            }]
        }"#,
    )
    .expect("inline runtime UI manifest should parse");

    let mut exposures = EngineExposures::default();
    exposures.writer("capture-surface").visible(true);

    let mut app = App::new();
    install_runtime_ui_recording_test_policy(&mut app);
    app.insert_resource(Time::<Real>::default())
        .insert_resource(exposures)
        .insert_resource(RuntimeUiManifestState {
            manifest: Some(manifest),
            ..Default::default()
        })
        .insert_resource(RuntimeUiCaptureState { active: true })
        .init_resource::<RuntimeUiRecordingContract>();

    app.world_mut()
        .run_system_once(update_runtime_ui_recording_contract)
        .expect("recording contract system should run");

    let contract = app.world().resource::<RuntimeUiRecordingContract>();
    assert_eq!(
        contract.required_namespaces,
        ["capture-surface".to_owned()].into()
    );
    assert!(contract.error.is_none());
}

#[test]
fn user_hud_override_preserves_authored_eligibility_and_retires_with_scene() {
    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{"surfaces":[
        {"id":"optional","namespace":"hud","template":"ui/a.html","stylesheet":"ui/a.css",
         "overlay":true,"placement":{"mode":"viewport"}},
        {"id":"essential","namespace":"notice","template":"ui/a.html","stylesheet":"ui/a.css",
         "user_dismissible":false,"placement":{"mode":"viewport"}}
        ]}"#,
    )
    .unwrap();
    let mut app = App::new();
    app.insert_resource(RuntimeUiManifestState {
        manifest: Some(manifest),
        applied: Some(1),
        ..Default::default()
    })
    .add_observer(set_runtime_hud_visibility)
    .add_observer(set_all_runtime_hud_visibility);
    app.world_mut()
        .trigger(lunco_workbench_core::SetAllHudVisibility(false));
    let state = app.world().resource::<RuntimeUiManifestState>();
    assert!(!state.hud_enabled("optional", None, false, None));
    assert!(state.hud_enabled("essential", None, false, None));

    app.world_mut().trigger(RuntimeHudMenuSelection {
        id: "optional".into(),
        visible: Some(true),
        revision: Some(0),
        twin: None,
    });
    assert!(
        !app.world()
            .resource::<RuntimeUiManifestState>()
            .hud_enabled("optional", None, false, None)
    );
    app.world_mut().trigger(RuntimeHudMenuSelection {
        id: "optional".into(),
        visible: Some(true),
        revision: Some(1),
        twin: None,
    });
    let state = app.world().resource::<RuntimeUiManifestState>();
    assert!(state.hud_enabled("optional", None, false, None));
    assert!(!runtime_surface_available(
        &state.manifest().unwrap().surfaces[0],
        &EngineExposures::default(),
        None,
        None,
        None,
    ));
    app.world_mut()
        .trigger(lunco_workbench_core::SetAllHudVisibility(false));
    lunco_core::SceneResource::clear_scene(
        &mut *app.world_mut().resource_mut::<RuntimeUiManifestState>(),
    );
    assert!(
        app.world()
            .resource::<RuntimeUiManifestState>()
            .hud_visibility_overrides
            .is_empty()
    );
}

#[test]
fn recording_candidates_follow_perspective_without_an_exposure_change() {
    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{"surfaces":[{
            "id":"capture", "namespace":"capture-surface",
            "template":"ui/a.html", "stylesheet":"ui/a.css",
            "placement":{"mode":"viewport"}, "visible_in_perspective":"drive"
        }]}"#,
    )
    .unwrap();
    let mut exposures = EngineExposures::default();
    exposures.writer("capture-surface").visible(true);
    let revision = exposures.revision;
    let mut layout = WorkbenchSnapshot::default();
    layout.replace(
        Some(lunco_workbench_core::PerspectiveId::new("drive")),
        None,
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
    );
    let mut app = App::new();
    install_runtime_ui_recording_test_policy(&mut app);
    app.insert_resource(Time::<Real>::default())
        .insert_resource(exposures)
        .insert_resource(layout)
        .insert_resource(RuntimeUiManifestState {
            manifest: Some(manifest),
            ..Default::default()
        })
        .insert_resource(RuntimeUiCaptureState { active: true })
        .init_resource::<RuntimeUiRecordingContract>()
        .add_systems(Update, update_runtime_ui_recording_contract)
        .add_observer(set_all_runtime_hud_visibility);
    for perspective in ["drive", "analysis", "drive"] {
        app.world_mut().resource_mut::<WorkbenchSnapshot>().replace(
            Some(lunco_workbench_core::PerspectiveId::new(perspective)),
            None,
            vec![],
            vec![],
            vec![],
            vec![],
            vec![],
        );
        app.update();
        let contract = app.world().resource::<RuntimeUiRecordingContract>();
        assert!(contract.error.is_none(), "{:?}", contract.error);
        assert_eq!(
            contract.required_namespaces.contains("capture-surface"),
            perspective == "drive"
        );
        assert_eq!(app.world().resource::<EngineExposures>().revision, revision);
    }
    for visible in [false, true] {
        app.world_mut()
            .trigger(lunco_workbench_core::SetAllHudVisibility(visible));
        app.update();
        let contract = app.world().resource::<RuntimeUiRecordingContract>();
        assert!(contract.error.is_none(), "{:?}", contract.error);
        assert_eq!(
            contract.required_namespaces.contains("capture-surface"),
            visible
        );
        assert_eq!(app.world().resource::<EngineExposures>().revision, revision);
    }
}

#[test]
fn recording_candidates_obey_authored_gates_and_settings_before_mounting() {
    let mut surface: RuntimeUiSurfaceDefinition = serde_json::from_str(
        r#"{"id":"capture", "namespace":"capture-surface",
            "template":"ui/a.html", "stylesheet":"ui/a.css",
            "placement":{"mode":"viewport"}, "gate":"ready",
            "setting":"ui.telemetry", "setting_default":true}"#,
    )
    .unwrap();
    let mut exposures = EngineExposures::default();
    exposures.writer("capture-surface").visible(true);
    let mut gates = RuntimeUiGates::default();
    assert!(!runtime_surface_available(
        &surface, &exposures, None, None, None
    ));
    assert!(!runtime_surface_available(
        &surface,
        &exposures,
        None,
        Some(&gates),
        None
    ));
    gates.set("ready", true);
    // An eligible surface remains required before its retained root mounts.
    assert!(runtime_surface_available(
        &surface,
        &exposures,
        None,
        Some(&gates),
        None
    ));
    surface.setting_default = false;
    let mut state = RuntimeUiManifestState {
        manifest: Some(RuntimeUiManifest {
            surfaces: vec![surface.clone()],
            ..Default::default()
        }),
        ..Default::default()
    };
    let visibility = |state: &RuntimeUiManifestState, gates: &RuntimeUiGates| {
        state.hud_visibility(&surface, &exposures, None, Some(gates), None)
    };
    assert!(!visibility(&state, &gates).visible());
    assert!(visibility(&state, &gates).available);
    state.set_hud_visibility("capture", Some(true)).unwrap();
    assert!(visibility(&state, &gates).visible());
    gates.set("ready", false);
    assert!(!visibility(&state, &gates).visible());
    gates.set("ready", true);
    state.set_hud_visibility("capture", Some(false)).unwrap();
    assert!(!visibility(&state, &gates).visible());
    state.set_hud_visibility("capture", None).unwrap();
    assert!(!visibility(&state, &gates).visible());
    surface.setting_default = true;
    exposures.writer("capture-surface").visible(false);
    assert!(!runtime_surface_available(
        &surface,
        &exposures,
        None,
        Some(&gates),
        None
    ));
}

#[test]
fn a_picture_shows_the_surfaces_that_its_take_asks_for() {
    let shown = |audience, twin_authored, owner, perspective: Option<&str>| {
        let perspective = perspective.map(|id| RuntimeUiPerspectiveFilter::One(id.into()));
        let gates = RuntimeUiGates {
            audience,
            ..Default::default()
        };
        let rules = SurfaceRules {
            owner,
            twin_authored,
            replaced: false,
            perspective: perspective.as_ref(),
            gate: Some("closed"),
            interface: None,
        };
        runtime_ui_visibility_allows(rules, None, Some(&gates))
    };
    let workspace = RuntimeUiSurfaceOwner::Workspace;
    let with_twin = RuntimeUiAudience::SceneWithTwin {
        perspective: "view",
    };
    assert!(shown(with_twin, true, workspace, None));
    assert!(shown(with_twin, true, workspace, Some("view")));
    assert!(!shown(with_twin, true, workspace, Some("dashboard")));
    assert!(!shown(with_twin, false, workspace, None));
    assert!(!shown(RuntimeUiAudience::Operator, true, workspace, None));

    let presentation = RuntimeUiAudience::Presentation;
    assert!(shown(presentation, false, workspace, Some("presentation")));
    assert!(!shown(presentation, true, workspace, None));
    assert!(!shown(presentation, true, workspace, Some("view")));
    assert!(!shown(
        presentation,
        false,
        RuntimeUiSurfaceOwner::System,
        None
    ));
    assert!(!shown(with_twin, true, workspace, Some("presentation")));

    let open = |audience, owner| {
        let gates = RuntimeUiGates {
            audience,
            ..Default::default()
        };
        let rules = SurfaceRules {
            owner,
            twin_authored: true,
            replaced: false,
            perspective: None,
            gate: None,
            interface: None,
        };
        runtime_ui_visibility_allows(rules, None, Some(&gates))
    };
    assert!(open(RuntimeUiAudience::Operator, workspace));
    assert!(!open(RuntimeUiAudience::Scene, workspace));
    assert!(open(
        RuntimeUiAudience::Scene,
        RuntimeUiSurfaceOwner::System
    ));
}

#[test]
fn a_surface_of_one_interface_is_hidden_in_the_other() {
    use RuntimeUiInterface::{Full, Simple};
    let shown = |surface, interface| {
        let gates = RuntimeUiGates {
            interface,
            ..Default::default()
        };
        let rules = SurfaceRules {
            owner: RuntimeUiSurfaceOwner::Workspace,
            twin_authored: false,
            replaced: false,
            perspective: None,
            gate: None,
            interface: surface,
        };
        runtime_ui_visibility_allows(rules, None, Some(&gates))
    };
    assert!(shown(None, Full) && shown(None, Simple));
    assert!(shown(Some(Full), Full) && !shown(Some(Full), Simple));
    assert!(shown(Some(Simple), Simple) && !shown(Some(Simple), Full));
}

#[test]
fn a_twin_replaces_the_interface_but_not_what_the_user_must_see() {
    let parse = |text: &str| -> RuntimeUiManifest { serde_json::from_str(text).unwrap() };
    let surface = |id: &str, more: &str| {
        format!(
            r#"{{"id":"{id}","namespace":"{id}","template":"t.html","stylesheet":"t.css",
                "placement":{{"mode":"viewport"}}{more}}}"#
        )
    };
    let application = parse(&format!(
        r#"{{"surfaces":[{},{},{},{}]}}"#,
        surface("bar", r#","owner":"application""#),
        surface("messages", r#","owner":"application","essential":true"#),
        surface("menu", r#","owner":"system""#),
        surface("readings", ""),
    ));
    let composed = |head: &str| {
        let mut manifest = application.clone();
        let layer = parse(&format!(
            r#"{{{head}"surfaces":[{}]}}"#,
            surface("game", "")
        ));
        manifest.apply_workspace_layer(&layer).map(|()| {
            let shown = manifest.surfaces.iter().filter(|s| !s.replaced);
            shown.map(|s| s.id.clone()).collect::<Vec<_>>()
        })
    };
    let all = ["bar", "messages", "menu", "readings", "game"];
    assert_eq!(composed("").unwrap(), all);
    assert_eq!(composed(r#""mode":"extend","#).unwrap(), all);
    assert_eq!(
        composed(r#""mode":"replace","#).unwrap(),
        ["messages", "menu", "game"]
    );
    assert_eq!(
        composed(r#""mode":"replace","keep":["readings"],"#).unwrap(),
        ["messages", "menu", "readings", "game"]
    );
    assert!(composed(r#""mode":"replace","keep":["nothing"],"#).is_err());
    assert!(composed(r#""keep":["readings"],"#).is_err());

    let shown = |replaced| {
        let rules = SurfaceRules {
            owner: RuntimeUiSurfaceOwner::Workspace,
            twin_authored: false,
            replaced,
            perspective: None,
            gate: None,
            interface: None,
        };
        runtime_ui_visibility_allows(rules, None, Some(&RuntimeUiGates::default()))
    };
    assert!(shown(false) && !shown(true));
}

#[test]
fn a_twin_places_what_the_user_must_see() {
    let parse = |text: &str| -> RuntimeUiManifest { serde_json::from_str(text).unwrap() };
    let surface = |id: &str, essential: bool| {
        format!(
            r#"{{"id":"{id}","namespace":"{id}","template":"t.html","stylesheet":"t.css",
                "owner":"application","essential":{essential},
                "placement":{{"mode":"window","anchor":"top_center","width":640,"height":280}}}}"#
        )
    };
    let application = parse(&format!(
        r#"{{"surfaces":[{},{}]}}"#,
        surface("messages", true),
        surface("bar", false),
    ));
    let placed = |place: &str| {
        let mut manifest = application.clone();
        manifest
            .apply_workspace_layer(&parse(&format!(r#"{{"place":{{{place}}}}}"#)))
            .map(|()| RuntimeUiPlacement::of(&manifest.surfaces[0]))
    };
    let window = |anchor, width, height| RuntimeUiPlacement::Window {
        anchor,
        region: RuntimeUiWindowRegion::Application,
        offset: Vec2::ZERO,
        width,
        height,
    };
    assert_eq!(
        placed(""),
        Ok(window(RuntimeUiWindowAnchor::TopCenter, 640.0, 280.0))
    );
    assert_eq!(
        placed(r#""messages":{"mode":"window","anchor":"bottom_right","width":360,"height":200}"#),
        Ok(window(RuntimeUiWindowAnchor::BottomRight, 360.0, 200.0))
    );
    for refused in [
        r#""bar":{"mode":"window","anchor":"top_left","width":360,"height":200}"#,
        r#""nothing":{"mode":"window","anchor":"top_left","width":360,"height":200}"#,
        r#""messages":{"mode":"window","anchor":"top_left","width":4,"height":200}"#,
        r#""messages":{"mode":"viewport"}"#,
    ] {
        assert!(placed(refused).is_err(), "{refused}");
    }
}

#[test]
fn manifest_accepts_viewport_dock_and_window_surfaces() {
    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "surfaces": [
                {
                    "id": "viewport",
                    "template": "ui/a.html",
                    "stylesheet": "ui/a.css",
                    "namespace": "a",
                    "placement": {"mode": "viewport"}
                },
                {
                    "id": "dock",
                    "template": "ui/b.html",
                    "stylesheet": "ui/b.css",
                    "namespace": "b",
                    "placement": {
                        "mode": "dock_panel",
                        "panel": "right_inspector",
                        "inset": 6.0
                    }
                },
                {
                    "id": "window",
                    "template": "ui/c.html",
                    "stylesheet": "ui/c.css",
                    "namespace": "c",
                    "setting": "ui.camera_status",
                    "interactive": true,
                    "draggable": true,
                    "resizable": true,
                    "resize_min_size": [180.0, 64.0],
                    "placement": {
                        "mode": "window",
                        "anchor": "bottom_right",
                        "offset": [-4.0, -8.0],
                        "width": 240.0,
                        "height": 80.0
                    }
                }
            ]
        }"#,
    )
    .expect("manifest should parse");

    manifest.validate().expect("manifest should validate");
    assert_eq!(manifest.surfaces.len(), 3);
    assert!(matches!(
        manifest.surfaces[0].placement,
        RuntimeUiPlacementDefinition::Viewport
    ));
    assert!(manifest.surfaces[2].interactive);
    assert!(manifest.surfaces[2].draggable);
    assert!(manifest.surfaces[2].resizable);
    assert_eq!(manifest.surfaces[2].resize_min_size, Some([180.0, 64.0]));
    assert_eq!(
        manifest.surfaces[2].setting.as_deref(),
        Some("ui.camera_status")
    );
}

#[test]
fn draggable_surfaces_require_window_placement() {
    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "surfaces": [{
                "id": "full-screen",
                "template": "ui/a.html",
                "stylesheet": "ui/a.css",
                "namespace": "full-screen",
                "draggable": true,
                "placement": {"mode": "viewport"}
            }]
        }"#,
    )
    .expect("JSON shape should parse");

    let error = manifest
        .validate()
        .expect_err("only window surfaces can be draggable");
    assert!(error.contains("must use window placement"));
}

#[test]
fn resizable_surfaces_require_window_placement_and_valid_minimum_size() {
    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "surfaces": [{
                "id": "full-screen",
                "template": "ui/a.html",
                "stylesheet": "ui/a.css",
                "namespace": "full-screen",
                "resizable": true,
                "placement": {"mode": "viewport"}
            }]
        }"#,
    )
    .expect("JSON shape should parse");
    assert!(
        manifest
            .validate()
            .expect_err("only window surfaces can be resizable")
            .contains("must use window placement")
    );

    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "surfaces": [{
                "id": "window",
                "template": "ui/a.html",
                "stylesheet": "ui/a.css",
                "namespace": "window",
                "resizable": true,
                "resize_min_size": [240.0, 121.0],
                "placement": {
                    "mode": "window",
                    "anchor": "top_left",
                    "width": 240.0,
                    "height": 120.0
                }
            }]
        }"#,
    )
    .expect("JSON shape should parse");
    assert!(
        manifest
            .validate()
            .expect_err("minimum size cannot exceed authored size")
            .contains("cannot exceed its authored size")
    );
}

#[test]
fn modal_surfaces_require_interactive_viewport_placement() {
    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "surfaces": [{
                "id": "modal",
                "template": "ui/a.html",
                "stylesheet": "ui/a.css",
                "namespace": "modal",
                "modal": true,
                "dismiss_action": "dismiss",
                "placement": {"mode": "viewport"}
            }]
        }"#,
    )
    .expect("modal JSON should parse");
    assert!(manifest.validate().is_err(), "modal must be interactive");

    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "surfaces": [{
                "id": "modal",
                "template": "ui/a.html",
                "stylesheet": "ui/a.css",
                "namespace": "modal",
                "interactive": true,
                "modal": true,
                "dismiss_action": "dismiss",
                "placement": {
                    "mode": "window",
                    "anchor": "top_left",
                    "width": 200.0,
                    "height": 100.0
                }
            }]
        }"#,
    )
    .expect("modal JSON should parse");
    assert!(
        manifest.validate().is_err(),
        "modal must use viewport placement"
    );
}

#[test]
fn draggable_window_layout_is_clamped_to_live_target() {
    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "surfaces": [{
                "id": "window",
                "template": "ui/a.html",
                "stylesheet": "ui/a.css",
                "namespace": "window",
                "draggable": true,
                "placement": {
                    "mode": "window",
                    "anchor": "top_left",
                    "width": 240.0,
                    "height": 120.0
                }
            }]
        }"#,
    )
    .expect("JSON shape should parse");
    manifest.validate().expect("window should validate");

    let surface = RuntimeUiSurface::from_definition(
        &manifest.surfaces[0],
        Handle::default(),
        Handle::default(),
        None,
    )
    .unwrap();
    let mut layouts = RuntimeSurfaceLayouts::default();
    layouts.set(
        "window",
        RuntimeSurfaceLayout {
            left: 10_000.0,
            top: 10_000.0,
            size: None,
        },
    );
    let window = Window::default();
    let placement = resolve_surface_placement(&surface, &layouts, None, None, Some(&window), 1.0)
        .expect("window placement should resolve");

    assert_eq!(placement.rect.size(), egui::vec2(240.0, 120.0));
    assert!(placement.rect.min.x >= 0.0);
    assert!(placement.rect.min.y >= 0.0);
    assert!(placement.rect.max.x <= window.width());
    assert!(placement.rect.max.y <= window.height());
}

#[test]
fn resizable_window_restores_saved_dimensions_and_clamps_to_target() {
    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "surfaces": [{
                "id": "window",
                "template": "ui/a.html",
                "stylesheet": "ui/a.css",
                "namespace": "window",
                "resizable": true,
                "resize_min_size": [120.0, 80.0],
                "placement": {
                    "mode": "window",
                    "anchor": "top_left",
                    "width": 240.0,
                    "height": 120.0
                }
            }]
        }"#,
    )
    .expect("JSON shape should parse");
    manifest.validate().expect("window should validate");

    let surface = RuntimeUiSurface::from_definition(
        &manifest.surfaces[0],
        Handle::default(),
        Handle::default(),
        None,
    )
    .unwrap();
    let mut layouts = RuntimeSurfaceLayouts::default();
    layouts.set(
        "window",
        RuntimeSurfaceLayout {
            left: 30.0,
            top: 40.0,
            size: Some([360.0, 220.0]),
        },
    );
    let window = Window::default();
    let placement = resolve_surface_placement(&surface, &layouts, None, None, Some(&window), 1.0)
        .expect("window placement should resolve");

    assert_eq!(placement.rect.min, egui::pos2(30.0, 40.0));
    assert_eq!(placement.rect.size(), egui::vec2(360.0, 220.0));
}

#[test]
fn drag_delta_is_applied_once_in_logical_pixels() {
    let current = egui::Rect::from_min_size(egui::pos2(16.0, 819.0), egui::vec2(224.0, 184.0));
    let dragged =
        resolve_dragged_surface_rect(current, Vec2::new(500.0, -330.0), Vec2::new(1707.0, 1035.0));

    assert_eq!(dragged.min, egui::pos2(516.0, 489.0));
    assert_eq!(dragged.size(), egui::vec2(224.0, 184.0));
}

#[test]
fn resize_delta_respects_minimum_and_target_edges() {
    let current = egui::Rect::from_min_size(egui::pos2(40.0, 50.0), egui::vec2(300.0, 200.0));
    let enlarged = resolve_resized_surface_rect(
        current,
        Vec2::new(100.0, 100.0),
        Vec2::new(180.0, 100.0),
        Vec2::new(800.0, 600.0),
    );
    assert_eq!(enlarged.min, egui::pos2(40.0, 50.0));
    assert_eq!(enlarged.size(), egui::vec2(400.0, 300.0));

    let reduced = resolve_resized_surface_rect(
        current,
        Vec2::new(-500.0, -400.0),
        Vec2::new(180.0, 100.0),
        Vec2::new(800.0, 600.0),
    );
    assert_eq!(reduced.size(), egui::vec2(180.0, 100.0));

    let at_edge = egui::Rect::from_min_size(egui::pos2(790.0, 590.0), egui::vec2(200.0, 100.0));
    let bounded = resolve_resized_surface_rect(
        at_edge,
        Vec2::new(1000.0, 1000.0),
        Vec2::new(120.0, 80.0),
        Vec2::new(800.0, 600.0),
    );
    assert_eq!(bounded.min, egui::pos2(680.0, 520.0));
    assert_eq!(bounded.max, egui::pos2(800.0, 600.0));
}

#[test]
fn only_explicit_drag_handle_moves_its_draggable_surface_root() {
    let mut app = App::new();
    app.add_message::<RuntimeUiSurfaceDragged>()
        .add_message::<RuntimeUiSurfaceResized>()
        .add_message::<RuntimeUiSurfaceReset>()
        .init_resource::<RuntimeSurfaceLayouts>()
        .init_resource::<system_layer::SystemLayer>()
        .init_resource::<RuntimeUiDiagnostics>()
        .add_systems(Update, apply_runtime_ui_surface_interactions);
    app.world_mut().spawn((Window::default(), PrimaryWindow));

    let root = app
        .world_mut()
        .spawn((
            Node::default(),
            RuntimeUiSurface {
                twin_authored: false,
                replaced: false,
                owner: RuntimeUiSurfaceOwner::Workspace,
                overlay: false,
                layout_id: "view-switcher".to_owned(),
                title: None,
                source: String::new(),
                namespace: "view-switcher".to_owned(),
                workspace: None,
                active_workspace_page: None,
                template: Handle::default(),
                stylesheet: Handle::default(),
                bindings: HashMap::new(),
                base_collections: Vec::new(),
                collections: Vec::new(),
                visible_in_perspective: None,
                gate: None,
                interface: None,
                setting: None,
                setting_default: false,
                interactive: true,

                modal: false,
                dismiss_action: None,
                draggable: true,
                resizable: false,
                resize_min_size: Vec2::new(320.0, 200.0),
                mounted: true,
                presentation_ready: false,
                presentation_visible: false,
                presentation_generation: 0,
                placement: RuntimeUiPlacement::Window {
                    anchor: RuntimeUiWindowAnchor::TopCenter,
                    region: RuntimeUiWindowRegion::Application,
                    offset: Vec2::ZERO,
                    width: 200.0,
                    height: 100.0,
                },
                has_projected_exposure: false,
                applied_revision: 0,
                applied_placement: Some(ResolvedRuntimeUiPlacement {
                    rect: egui::Rect::from_min_size(
                        egui::pos2(10.0, 20.0),
                        egui::vec2(200.0, 100.0),
                    ),
                }),
            },
        ))
        .id();
    app.world_mut()
        .entity_mut(root)
        .observe(emit_runtime_ui_surface_drag);
    let button = app.world_mut().spawn(ChildOf(root)).id();
    let mut handle_tags = Tags::default();
    handle_tags.insert("ui_drag_handle".to_owned(), "true".to_owned());
    let handle = app.world_mut().spawn((handle_tags, ChildOf(root))).id();

    let drag = |entity| PointerDrag {
        entity,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 0,
                    height: 0,
                },
                position: Vec2::ZERO,
            },
        ),
        button: PointerButton::Primary,
        distance: Vec2::new(12.0, 18.0),
        delta: Vec2::new(12.0, 18.0),
    };
    app.world_mut().trigger(drag(button));
    app.update();
    assert_eq!(
        app.world()
            .resource::<RuntimeSurfaceLayouts>()
            .get("view-switcher"),
        None,
        "a drag over a button or input must not move the whole surface"
    );

    app.world_mut().trigger(drag(handle));
    app.update();

    assert_eq!(
        app.world()
            .resource::<RuntimeSurfaceLayouts>()
            .get("view-switcher"),
        Some(RuntimeSurfaceLayout {
            left: 22.0,
            top: 38.0,
            size: None,
        })
    );
}

#[test]
fn only_explicit_resize_handle_changes_resizable_surface_size() {
    let mut app = App::new();
    app.add_message::<RuntimeUiSurfaceDragged>()
        .add_message::<RuntimeUiSurfaceResized>()
        .add_message::<RuntimeUiSurfaceReset>()
        .init_resource::<RuntimeSurfaceLayouts>()
        .init_resource::<system_layer::SystemLayer>()
        .init_resource::<RuntimeUiDiagnostics>()
        .add_systems(Update, apply_runtime_ui_surface_interactions);
    app.world_mut().spawn((Window::default(), PrimaryWindow));

    let root = app
        .world_mut()
        .spawn((
            Node::default(),
            RuntimeUiSurface {
                twin_authored: false,
                replaced: false,
                owner: RuntimeUiSurfaceOwner::Workspace,
                overlay: false,
                layout_id: "resizable-window".to_owned(),
                title: None,
                source: String::new(),
                namespace: "resizable-window".to_owned(),
                workspace: None,
                active_workspace_page: None,
                template: Handle::default(),
                stylesheet: Handle::default(),
                bindings: HashMap::new(),
                base_collections: Vec::new(),
                collections: Vec::new(),
                visible_in_perspective: None,
                gate: None,
                interface: None,
                setting: None,
                setting_default: false,
                interactive: true,
                modal: false,
                dismiss_action: None,
                draggable: false,
                resizable: true,
                resize_min_size: Vec2::new(120.0, 80.0),
                mounted: true,
                presentation_ready: false,
                presentation_visible: false,
                presentation_generation: 0,
                placement: RuntimeUiPlacement::Window {
                    anchor: RuntimeUiWindowAnchor::TopLeft,
                    region: RuntimeUiWindowRegion::Application,
                    offset: Vec2::ZERO,
                    width: 200.0,
                    height: 100.0,
                },
                has_projected_exposure: false,
                applied_revision: 0,
                applied_placement: Some(ResolvedRuntimeUiPlacement {
                    rect: egui::Rect::from_min_size(
                        egui::pos2(10.0, 20.0),
                        egui::vec2(200.0, 100.0),
                    ),
                }),
            },
        ))
        .id();
    app.world_mut()
        .entity_mut(root)
        .observe(emit_runtime_ui_surface_resize);
    let body = app.world_mut().spawn(ChildOf(root)).id();
    let mut handle_tags = Tags::default();
    handle_tags.insert("ui_resize_handle".to_owned(), "true".to_owned());
    let handle = app.world_mut().spawn((handle_tags, ChildOf(root))).id();

    let drag = |entity| PointerDrag {
        entity,
        pointer: Pointer::new(
            PointerId::Mouse,
            Location {
                target: NormalizedRenderTarget::None {
                    width: 0,
                    height: 0,
                },
                position: Vec2::ZERO,
            },
        ),
        button: PointerButton::Primary,
        distance: Vec2::new(12.0, 18.0),
        delta: Vec2::new(12.0, 18.0),
    };
    app.world_mut().trigger(drag(body));
    app.update();
    assert_eq!(
        app.world()
            .resource::<RuntimeSurfaceLayouts>()
            .get("resizable-window"),
        None,
        "ordinary panel content must not resize the surface"
    );

    app.world_mut().trigger(drag(handle));
    app.update();

    assert_eq!(
        app.world()
            .resource::<RuntimeSurfaceLayouts>()
            .get("resizable-window"),
        Some(RuntimeSurfaceLayout {
            left: 10.0,
            top: 20.0,
            size: Some([212.0, 118.0]),
        })
    );
}

#[test]
fn new_collection_row_scrolls_its_outer_form_without_a_host_scroll_area() {
    let mut app = App::new();
    app.add_plugins(bevy_ui_widgets::ScrollAreaPlugin)
        .add_systems(
            Update,
            (
                sync_runtime_ui_collection_scroll_areas,
                scroll_runtime_ui_new_collection_rows_into_view,
            )
                .chain(),
        );
    let scroll_area = app
        .world_mut()
        .spawn((
            Node {
                overflow: Overflow {
                    y: bevy::ui::OverflowAxis::Scroll,
                    ..default()
                },
                ..default()
            },
            ComputedNode {
                size: Vec2::new(200.0, 100.0),
                content_size: Vec2::new(200.0, 400.0),
                inverse_scale_factor: 1.0,
                ..default()
            },
            UiGlobalTransform::from_xy(0.0, 0.0),
            bevy_ui_widgets::ScrollArea,
            ScrollPosition::default(),
        ))
        .id();
    let host = app
        .world_mut()
        .spawn((
            Node::default(),
            ComputedNode {
                size: Vec2::new(200.0, 400.0),
                content_size: Vec2::new(200.0, 400.0),
                inverse_scale_factor: 1.0,
                ..default()
            },
            UiGlobalTransform::from_xy(0.0, 150.0),
            RuntimeUiCollectionHost,
            ScrollPosition::default(),
            bevy_ui_widgets::ScrollArea,
            ChildOf(scroll_area),
        ))
        .id();
    let row = app
        .world_mut()
        .spawn((
            Node::default(),
            ComputedNode {
                size: Vec2::new(200.0, 20.0),
                inverse_scale_factor: 1.0,
                ..default()
            },
            UiGlobalTransform::from_xy(0.0, 180.0),
            RuntimeUiCollectionRow {
                template: Handle::default(),
                host,
                key: "last".to_owned(),
                property_names: Vec::new(),
            },
            ChildOf(host),
        ))
        .id();
    app.world_mut()
        .entity_mut(host)
        .insert(RuntimeUiScrollIntoViewPending::new(row));

    app.update();

    assert!(
        app.world()
            .get::<bevy_ui_widgets::ScrollArea>(host)
            .is_none(),
        "a visible-overflow collection host must let wheel and reveal events reach its parent"
    );
    assert_eq!(
        app.world().get::<ScrollPosition>(scroll_area).unwrap().y,
        140.0,
        "the last row should be fully visible in the containing form"
    );
    assert!(
        app.world()
            .get::<RuntimeUiScrollIntoViewPending>(host)
            .is_none()
    );
}

#[test]
fn runtime_ui_input_rect_uses_computed_control_geometry() {
    let node = ComputedNode {
        size: Vec2::new(80.0, 20.0),
        inverse_scale_factor: 0.5,
        ..Default::default()
    };
    let transform = UiGlobalTransform::from_xy(100.0, 60.0);

    assert_eq!(
        runtime_ui_input_rect(&node, &transform),
        Some(egui::Rect::from_min_max(
            egui::pos2(30.0, 25.0),
            egui::pos2(70.0, 35.0)
        ))
    );
}

#[test]
fn only_painted_parts_of_a_surface_cover_the_scene() {
    use bevy::ecs::system::RunSystemOnce;
    let surface = RuntimeUiSurface {
        twin_authored: false,
        replaced: false,
        owner: RuntimeUiSurfaceOwner::Workspace,
        overlay: false,
        layout_id: "painted".to_owned(),
        title: None,
        source: String::new(),
        namespace: "painted".to_owned(),
        workspace: None,
        active_workspace_page: None,
        template: Handle::default(),
        stylesheet: Handle::default(),
        bindings: HashMap::new(),
        base_collections: Vec::new(),
        collections: Vec::new(),
        visible_in_perspective: None,
        gate: None,
        interface: None,
        setting: None,
        setting_default: false,
        interactive: false,

        modal: false,
        dismiss_action: None,
        draggable: false,
        resizable: false,
        resize_min_size: Vec2::new(320.0, 200.0),
        mounted: true,
        presentation_ready: true,
        presentation_visible: true,
        presentation_generation: 0,
        placement: RuntimeUiPlacement::Viewport,
        has_projected_exposure: true,
        applied_revision: 0,
        applied_placement: None,
    };
    let boxed = |size: f32, x: f32, color: Color, visibility: InheritedVisibility| {
        (
            ComputedNode {
                size: Vec2::splat(size),
                inverse_scale_factor: 1.0,
                ..Default::default()
            },
            UiGlobalTransform::from_xy(x, 100.0),
            BackgroundColor(color),
            visibility,
        )
    };
    let visible = InheritedVisibility::VISIBLE;
    let mut world = World::new();
    let root = world
        .spawn((surface, boxed(200.0, 100.0, Color::NONE, visible)))
        .id();
    let panel = world
        .spawn((boxed(20.0, 30.0, Color::BLACK, visible), ChildOf(root)))
        .id();
    // Inside a painted box, so it adds nothing.
    world.spawn((boxed(10.0, 30.0, Color::WHITE, visible), ChildOf(panel)));
    let hidden = InheritedVisibility::HIDDEN;
    world.spawn((boxed(20.0, 90.0, Color::BLACK, hidden), ChildOf(root)));

    let rects = world
        .run_system_once(|painted: PaintedSurfaces| painted.rects())
        .expect("painted surfaces");
    assert_eq!(
        rects,
        [egui::Rect::from_min_max(
            egui::pos2(20.0, 90.0),
            egui::pos2(40.0, 110.0)
        )]
    );
}

#[test]
fn viewport_surface_does_not_blanket_scene_input() {
    let mut app = App::new();
    app.init_resource::<ScenePickGate>();
    let root = app
        .world_mut()
        .spawn((
            Node::default(),
            RuntimeUiSurface {
                twin_authored: false,
                replaced: false,
                owner: RuntimeUiSurfaceOwner::Workspace,
                overlay: false,
                layout_id: "hud".to_owned(),
                title: None,
                source: String::new(),
                namespace: "hud".to_owned(),
                workspace: None,
                active_workspace_page: None,
                template: Handle::default(),
                stylesheet: Handle::default(),
                bindings: HashMap::new(),
                base_collections: Vec::new(),
                collections: Vec::new(),
                visible_in_perspective: None,
                gate: None,
                interface: None,
                setting: None,
                setting_default: false,
                interactive: true,

                modal: false,
                dismiss_action: None,
                draggable: false,
                resizable: false,
                resize_min_size: Vec2::new(320.0, 200.0),
                mounted: true,
                presentation_ready: false,
                presentation_visible: false,
                presentation_generation: 0,
                placement: RuntimeUiPlacement::Viewport,
                has_projected_exposure: false,
                applied_revision: 0,
                applied_placement: None,
            },
            Visibility::Visible,
        ))
        .id();
    let control = app
        .world_mut()
        .spawn((
            Node::default(),
            ComputedNode {
                size: Vec2::new(80.0, 20.0),
                inverse_scale_factor: 1.0,
                ..Default::default()
            },
            UiGlobalTransform::from_xy(100.0, 60.0),
            InheritedVisibility::VISIBLE,
            OnUiPress(vec!["runtime_action".to_owned()]),
            ChildOf(root),
        ))
        .id();
    let decoration = app
        .world_mut()
        .spawn((
            Node::default(),
            ComputedNode {
                size: Vec2::new(80.0, 20.0),
                inverse_scale_factor: 1.0,
                ..Default::default()
            },
            UiGlobalTransform::from_xy(200.0, 60.0),
            InheritedVisibility::VISIBLE,
            ChildOf(root),
        ))
        .id();
    app.add_systems(Update, register_runtime_ui_input_regions);
    app.update();

    assert_eq!(
        app.world().get::<Pickable>(control),
        Some(&Pickable::default())
    );
    assert!(app.world().get::<Pickable>(decoration).is_none());

    let mut gate = app.world_mut().remove_resource::<ScenePickGate>().unwrap();
    gate.mark_rendered();
    gate.resolve(EguiPointerState {
        hover_pos: Some(egui::pos2(0.0, 0.0)),
        ..Default::default()
    });
    assert!(gate.over_main_scene());

    gate.mark_rendered();
    gate.resolve(EguiPointerState {
        hover_pos: Some(egui::pos2(100.0, 60.0)),
        ..Default::default()
    });
    assert!(!gate.over_main_scene());
}

#[test]
fn non_recording_surface_does_not_wait_for_render_acknowledgement() {
    let mut app = App::new();
    let mut exposures = EngineExposures::default();
    {
        let mut control = exposures.writer("control-hud");
        control.visible(true);
        control.property("value", "initial");
    }
    let initial_revision = exposures.revision;
    app.insert_resource(exposures)
        .init_resource::<RuntimeSurfaceLayouts>()
        .init_resource::<system_layer::SystemLayer>()
        .init_resource::<RuntimeUiDiagnostics>()
        .insert_resource(RuntimeUiManifestState {
            applied: Some(1),
            rebuild_pending: false,
            ..Default::default()
        });
    app.world_mut().spawn((Window::default(), PrimaryWindow));
    let root = app
        .world_mut()
        .spawn((
            Node::default(),
            HtmlNode(Handle::default()),
            Styled::Inherited,
            InlineStyle::default(),
            TemplateProperties::default().with("value", "initial"),
            RuntimeUiSurface {
                twin_authored: false,
                replaced: false,
                owner: RuntimeUiSurfaceOwner::Workspace,
                overlay: false,
                layout_id: "control-hud".to_owned(),
                title: None,
                source: String::new(),
                namespace: "control-hud".to_owned(),
                workspace: None,
                active_workspace_page: None,
                template: Handle::default(),
                stylesheet: Handle::default(),
                bindings: HashMap::new(),
                base_collections: Vec::new(),
                collections: Vec::new(),
                visible_in_perspective: None,
                gate: None,
                interface: None,
                setting: None,
                setting_default: false,
                interactive: false,

                modal: false,
                dismiss_action: None,
                draggable: false,
                resizable: false,
                resize_min_size: Vec2::new(320.0, 200.0),
                mounted: true,
                // This surface is not part of the offline recording
                // contract, so it must be visible before any render-world
                // acknowledgement exists.
                presentation_ready: false,
                presentation_visible: false,
                presentation_generation: 0,
                placement: RuntimeUiPlacement::Viewport,
                has_projected_exposure: true,
                applied_revision: initial_revision,
                applied_placement: None,
            },
            Visibility::Visible,
        ))
        .id();

    app.add_systems(Update, apply_runtime_ui_exposures);
    app.update();
    assert!(matches!(
        app.world().get::<Visibility>(root),
        Some(Visibility::Visible)
    ));

    app.world_mut()
        .resource_mut::<EngineExposures>()
        .writer("control-hud")
        .property("value", "updated");
    let updated_since = app.world_mut().change_tick();
    app.update();
    assert!(matches!(
        app.world().get::<Visibility>(root),
        Some(Visibility::Visible)
    ));
    // A live value update keeps the presentation lifecycle unchanged, so
    // it must not report a visibility or surface change downstream.
    let now = app.world().read_change_tick();
    let root_ref = app.world().entity(root);
    assert!(
        !root_ref
            .get_ref::<Visibility>()
            .unwrap()
            .last_changed()
            .is_newer_than(updated_since, now),
        "an unchanged visibility must not be rewritten"
    );
    assert!(
        !root_ref
            .get_ref::<RuntimeUiSurface>()
            .unwrap()
            .last_changed()
            .is_newer_than(updated_since, now),
        "a projection cache-key update must not mark the surface changed"
    );
    assert_eq!(
        root_ref.get::<RuntimeUiSurface>().unwrap().applied_revision,
        app.world()
            .resource::<EngineExposures>()
            .namespace_revision("control-hud"),
        "the projection still records the revision it applied"
    );
    assert_eq!(
        app.world()
            .get::<TemplateProperties>(root)
            .and_then(|properties| properties.get("value"))
            .map(String::as_str),
        Some("updated"),
        "the live value is still projected"
    );
}

#[test]
fn presentation_generation_tracks_visibility_lifecycle_not_value_updates() {
    let mut surface = RuntimeUiSurface {
        twin_authored: false,
        replaced: false,
        owner: RuntimeUiSurfaceOwner::Workspace,
        overlay: false,
        layout_id: "recorded".to_owned(),
        title: None,
        source: String::new(),
        namespace: "recorded".to_owned(),
        workspace: None,
        active_workspace_page: None,
        template: Handle::default(),
        stylesheet: Handle::default(),
        bindings: HashMap::new(),
        base_collections: Vec::new(),
        collections: Vec::new(),
        visible_in_perspective: None,
        gate: None,
        interface: None,
        setting: None,
        setting_default: false,
        interactive: false,

        modal: false,
        dismiss_action: None,
        draggable: false,
        resizable: false,
        resize_min_size: Vec2::new(320.0, 200.0),
        mounted: true,
        presentation_ready: true,
        presentation_visible: false,
        presentation_generation: 0,
        placement: RuntimeUiPlacement::Viewport,
        has_projected_exposure: true,
        applied_revision: 17,
        applied_placement: None,
    };
    let mut generation = RuntimeUiPresentationGeneration::default();

    generation.start_if_visible(&mut surface, false);
    assert_eq!(generation.next, 0);
    generation.start_if_visible(&mut surface, true);
    assert_eq!(generation.next, 1);
    assert_eq!(surface.presentation_generation, 1);

    // A live exposure update does not create a new render lifecycle.
    generation.start_if_visible(&mut surface, true);
    assert_eq!(generation.next, 1);
    generation.start_if_visible(&mut surface, false);
    generation.start_if_visible(&mut surface, true);
    assert_eq!(generation.next, 2);
    assert_eq!(surface.presentation_generation, 2);
}

#[test]
fn mounted_surface_is_fully_despawned_when_exposure_or_user_visibility_turns_off() {
    for user_hidden in [false, true] {
        let mut app = App::new();
        let mut exposures = EngineExposures::default();
        {
            let mut terrain = exposures.writer("terrain-progress");
            terrain.visible(user_hidden);
        }
        let revision = exposures.revision;
        app.insert_resource(exposures)
            .init_resource::<RuntimeSurfaceLayouts>()
            .init_resource::<system_layer::SystemLayer>()
            .init_resource::<RuntimeUiDiagnostics>()
            .insert_resource(RuntimeUiManifestState {
                applied: Some(1),
                rebuild_pending: false,
                hud_visibility_overrides: if user_hidden {
                    [("terrain-progress".to_owned(), false)].into()
                } else {
                    HashMap::new()
                },
                ..Default::default()
            });
        app.world_mut().spawn((Window::default(), PrimaryWindow));
        let root = app
            .world_mut()
            .spawn((
                Node::default(),
                HtmlNode(Handle::default()),
                Styled::Inherited,
                InlineStyle::default(),
                TemplateProperties::default(),
                RuntimeUiSurface {
                    twin_authored: false,
                    replaced: false,
                    owner: RuntimeUiSurfaceOwner::Workspace,
                    overlay: false,
                    layout_id: "terrain-progress".to_owned(),
                    title: None,
                    source: String::new(),
                    namespace: "terrain-progress".to_owned(),
                    workspace: None,
                    active_workspace_page: None,
                    template: Handle::default(),
                    stylesheet: Handle::default(),
                    bindings: HashMap::new(),
                    base_collections: Vec::new(),
                    collections: Vec::new(),
                    visible_in_perspective: None,
                    gate: None,
                    interface: None,
                    setting: None,
                    setting_default: false,
                    interactive: false,

                    modal: false,
                    dismiss_action: None,
                    draggable: false,
                    resizable: false,
                    resize_min_size: Vec2::new(320.0, 200.0),
                    mounted: true,
                    presentation_ready: false,
                    presentation_visible: false,
                    presentation_generation: 0,
                    placement: RuntimeUiPlacement::Viewport,
                    has_projected_exposure: true,
                    applied_revision: revision,
                    applied_placement: None,
                },
                Visibility::Visible,
            ))
            .id();
        let child = app.world_mut().spawn((Node::default(), ChildOf(root))).id();
        let grandchild = app
            .world_mut()
            .spawn((Node::default(), ChildOf(child)))
            .id();

        app.add_systems(Update, apply_runtime_ui_exposures);
        app.update();

        assert!(app.world().get_entity(root).is_err());
        assert!(app.world().get_entity(child).is_err());
        assert!(app.world().get_entity(grandchild).is_err());
    }
}

#[test]
fn retained_unmounted_surface_is_fully_despawned_when_exposure_turns_off() {
    let mut app = App::new();
    let mut exposures = EngineExposures::default();
    {
        let mut terrain = exposures.writer("terrain-progress");
        terrain.visible(false);
    }
    let revision = exposures.revision;
    app.insert_resource(exposures)
        .init_resource::<RuntimeSurfaceLayouts>()
        .init_resource::<system_layer::SystemLayer>()
        .init_resource::<RuntimeUiDiagnostics>()
        .insert_resource(RuntimeUiManifestState {
            applied: Some(1),
            rebuild_pending: false,
            ..Default::default()
        });
    app.world_mut().spawn((Window::default(), PrimaryWindow));
    let root = app
        .world_mut()
        .spawn((
            Node::default(),
            HtmlNode(Handle::default()),
            Styled::Inherited,
            InlineStyle::default(),
            TemplateProperties::default(),
            RuntimeUiSurface {
                twin_authored: false,
                replaced: false,
                owner: RuntimeUiSurfaceOwner::Workspace,
                overlay: false,
                layout_id: "terrain-progress".to_owned(),
                title: None,
                source: String::new(),
                namespace: "terrain-progress".to_owned(),
                workspace: None,
                active_workspace_page: None,
                template: Handle::default(),
                stylesheet: Handle::default(),
                bindings: HashMap::new(),
                base_collections: Vec::new(),
                collections: Vec::new(),
                visible_in_perspective: None,
                gate: None,
                interface: None,
                setting: None,
                setting_default: false,
                interactive: false,

                modal: false,
                dismiss_action: None,
                draggable: false,
                resizable: false,
                resize_min_size: Vec2::new(320.0, 200.0),
                mounted: false,
                presentation_ready: false,
                presentation_visible: false,
                presentation_generation: 0,
                placement: RuntimeUiPlacement::Viewport,
                has_projected_exposure: true,
                applied_revision: revision,
                applied_placement: None,
            },
            Visibility::Visible,
        ))
        .id();

    app.add_systems(Update, apply_runtime_ui_exposures);
    app.update();

    assert!(
        app.world().get_entity(root).is_err(),
        "retained HUI state must not survive an exposure being withdrawn"
    );
}

#[test]
fn window_placement_uses_logical_points_and_anchor_offset() {
    let window = Window::default();
    let placement = RuntimeUiPlacement::Window {
        anchor: RuntimeUiWindowAnchor::BottomRight,
        region: RuntimeUiWindowRegion::Application,
        offset: Vec2::new(-4.0, -8.0),
        width: 240.0,
        height: 80.0,
    };
    let resolved = resolve_placement(&placement, None, None, Some(&window), 1.0)
        .expect("default window has a render size");

    assert_eq!(resolved.rect.width(), 240.0);
    assert_eq!(resolved.rect.height(), 80.0);
    assert!(resolved.rect.max.x <= window.width());
    assert!(resolved.rect.max.y <= window.height());
}

fn window_with(physical: (u32, u32), scale_factor: f32) -> Window {
    Window {
        resolution: bevy::window::WindowResolution::new(physical.0, physical.1)
            .with_scale_factor_override(scale_factor),
        ..default()
    }
}

fn bottom_right_card() -> RuntimeUiPlacement {
    RuntimeUiPlacement::Window {
        anchor: RuntimeUiWindowAnchor::BottomRight,
        region: RuntimeUiWindowRegion::Application,
        offset: Vec2::new(-12.0, -12.0),
        width: 380.0,
        height: 480.0,
    }
}

#[test]
fn interface_scale_makes_manifest_geometry_logical_points() {
    // 2560x1568 physical at a 1.0 system scale and a 2.0 interface scale:
    // a 1280x784-point target, and the card keeps its authored points.
    let window = window_with((2560, 1568), 1.0);
    let resolved = resolve_placement(&bottom_right_card(), None, None, Some(&window), 2.0)
        .expect("the window is a valid target");
    assert_eq!(resolved.rect.min, egui::pos2(888.0, 292.0));
    assert_eq!(resolved.rect.size(), egui::vec2(380.0, 480.0));
    assert_eq!(
        placement_physical_rect(resolved.rect, 2.0),
        egui::Rect::from_min_max(egui::pos2(1776.0, 584.0), egui::pos2(2536.0, 1544.0))
    );
}

#[test]
fn system_scale_is_applied_once_at_interface_scale_one() {
    // OS scale 2, interface scale 1: a 380-point card is 760 physical
    // pixels, not 1520. UiScale carries only the operator multiplier.
    let window = window_with((2560, 1568), 2.0);
    let (scale, size) = logical_target_dimensions(None, Some(&window), 1.0).expect("valid window");
    assert_eq!(scale, 2.0);
    assert_eq!(size, Vec2::new(1280.0, 784.0));
    let resolved = resolve_placement(&bottom_right_card(), None, None, Some(&window), 1.0)
        .expect("the window is a valid target");
    assert_eq!(resolved.rect.size(), egui::vec2(380.0, 480.0));
    let physical = placement_physical_rect(resolved.rect, scale);
    assert_eq!(physical.size(), egui::vec2(760.0, 960.0));
    assert_eq!(physical.max, egui::pos2(2536.0, 1544.0));
}

#[test]
fn system_and_interface_scale_compose_into_one_point_size() {
    // A 2x system scale and a 2x interface scale with the same product
    // resolve to identical points.
    let card = bottom_right_card();
    let system = resolve_placement(
        &card,
        None,
        None,
        Some(&window_with((2560, 1568), 2.0)),
        1.0,
    );
    let interface = resolve_placement(
        &card,
        None,
        None,
        Some(&window_with((2560, 1568), 1.0)),
        2.0,
    );
    assert_eq!(system, interface);
    let both = resolve_placement(
        &card,
        None,
        None,
        Some(&window_with((5120, 3136), 2.0)),
        2.0,
    );
    assert_eq!(both, system);
}

#[test]
fn scaled_window_surface_shrinks_to_the_scaled_target() {
    // 1000x900 physical at 2x is 500x450 points: the 480-point card
    // shrinks to stay on screen, 12 points from its edge, instead of being clipped.
    let window = window_with((1000, 900), 1.0);
    let resolved = resolve_placement(&bottom_right_card(), None, None, Some(&window), 2.0)
        .expect("the window is a valid target");
    assert_eq!(resolved.rect.size(), egui::vec2(380.0, 438.0));
    assert!(resolved.rect.max.x <= 500.0 && resolved.rect.max.y <= 450.0);
    assert!(resolved.rect.min.x >= 0.0 && resolved.rect.min.y >= 0.0);
}

#[test]
fn dock_panel_placement_divides_physical_rects_by_the_full_scale() {
    let mut rects = PanelRects::default();
    let panel = PanelId("right_inspector");
    rects.record(
        panel,
        lunco_viewport_core::PanelRect {
            origin: UVec2::new(400, 200),
            size: UVec2::new(1600, 1200),
        },
    );
    let placement = RuntimeUiPlacement::DockPanel { panel, inset: 8.0 };
    let window = window_with((2560, 1568), 1.0);
    let resolved = resolve_placement(&placement, Some(&rects), None, Some(&window), 2.0)
        .expect("the panel is measured");
    assert_eq!(resolved.rect.min, egui::pos2(208.0, 108.0));
    assert_eq!(resolved.rect.size(), egui::vec2(784.0, 584.0));
}

#[test]
fn scaled_hit_rect_and_pointer_delta_share_ui_points() {
    // Bevy folds window scale (1) and UiScale (2) into one inverse scale.
    let node = ComputedNode {
        size: Vec2::new(200.0, 80.0),
        inverse_scale_factor: 0.5,
        ..Default::default()
    };
    let transform = UiGlobalTransform::from_xy(500.0, 300.0);
    let rect = runtime_ui_input_rect(&node, &transform).expect("visible node");
    assert_eq!(
        rect,
        egui::Rect::from_min_max(egui::pos2(200.0, 130.0), egui::pos2(300.0, 170.0))
    );
    // The unzoomed scene-label overlay sees the same control in window
    // points, which are physical pixels / window scale.
    assert_eq!(
        runtime_ui_rect_in_window_points(rect, &UiScale(2.0)),
        egui::Rect::from_min_max(egui::pos2(400.0, 260.0), egui::pos2(600.0, 340.0))
    );
    // A 100-window-point drag moves a surface 50 UI points: it follows
    // the pointer exactly on screen.
    assert_eq!(
        pointer_delta_in_ui_points(Vec2::new(100.0, -40.0), 2.0),
        Vec2::new(50.0, -20.0)
    );
}

#[test]
fn interface_scale_reaches_bevy_ui_scale() {
    let mut app = App::new();
    app.insert_resource(UiScale(1.0))
        .insert_resource(lunco_workbench_core::presentation::InterfaceScale(2.0))
        .add_systems(Update, sync_ui_scale_from_interface_scale);
    app.update();
    assert_eq!(app.world().resource::<UiScale>().0, 2.0);
    app.world_mut()
        .resource_mut::<lunco_workbench_core::presentation::InterfaceScale>()
        .0 = f32::NAN;
    app.update();
    assert_eq!(app.world().resource::<UiScale>().0, 1.0);
    assert_eq!(live_ui_scale(None), 1.0);
    assert_eq!(live_ui_scale(Some(&UiScale(0.0))), 1.0);
}

#[test]
fn zero_sized_target_uses_live_window_dimensions() {
    let window = Window::default();
    let placement = RuntimeUiPlacement::Window {
        anchor: RuntimeUiWindowAnchor::TopCenter,
        region: RuntimeUiWindowRegion::Application,
        offset: Vec2::new(0.0, 50.0),
        width: 350.0,
        height: 58.0,
    };
    let resolved = resolve_placement(
        &placement,
        None,
        Some(&ComputedUiRenderTargetInfo::default()),
        Some(&window),
        1.0,
    )
    .expect("the initialized window is a valid fallback target");

    assert_eq!(resolved.rect.min, egui::pos2(465.0, 50.0));
    assert_eq!(resolved.rect.size(), egui::vec2(350.0, 58.0));
}

#[test]
fn oversized_window_surface_is_shrunk_and_kept_reachable() {
    let window = Window {
        resolution: bevy::window::WindowResolution::new(320, 180),
        ..Default::default()
    };
    let placement = RuntimeUiPlacement::Window {
        anchor: RuntimeUiWindowAnchor::TopCenter,
        region: RuntimeUiWindowRegion::Application,
        offset: Vec2::new(0.0, 34.0),
        width: 900.0,
        height: 232.0,
    };
    let resolved = resolve_placement(&placement, None, None, Some(&window), 1.0).unwrap();

    assert_eq!(
        resolved.rect,
        egui::Rect::from_min_max(egui::pos2(0.0, 34.0), egui::pos2(320.0, 180.0))
    );
}

#[test]
fn authored_window_offset_cannot_push_surface_offscreen() {
    let window = Window {
        resolution: bevy::window::WindowResolution::new(320, 180),
        ..Default::default()
    };
    let placement = RuntimeUiPlacement::Window {
        anchor: RuntimeUiWindowAnchor::BottomRight,
        region: RuntimeUiWindowRegion::Application,
        offset: Vec2::new(400.0, -400.0),
        width: 120.0,
        height: 80.0,
    };
    let resolved = resolve_placement(&placement, None, None, Some(&window), 1.0).unwrap();

    assert!(resolved.rect.min.x >= 0.0);
    assert!(resolved.rect.min.y >= 0.0);
    assert!(resolved.rect.max.x <= 320.0);
    assert!(resolved.rect.max.y <= 180.0);
}

#[test]
fn applied_placement_makes_manifest_bounds_authoritative() {
    let rect = egui::Rect::from_min_size(egui::pos2(12.0, 24.0), egui::vec2(224.0, 184.0));
    let mut node = Node::default();

    apply_placement(&mut node, rect);

    assert!(placement_is_applied(&node, rect));
    assert_eq!(node.min_width, Val::Px(224.0));
    assert_eq!(node.max_height, Val::Px(184.0));
    assert_eq!(node.overflow, Overflow::hidden());
}

#[test]
fn dock_placement_uses_authoritative_panel_rect() {
    let mut rects = PanelRects::default();
    let panel = PanelId("right_inspector");
    rects.record(
        panel,
        lunco_viewport_core::PanelRect {
            origin: UVec2::new(800, 100),
            size: UVec2::new(400, 600),
        },
    );
    let window = Window::default();
    let placement = RuntimeUiPlacement::DockPanel { panel, inset: 10.0 };
    let resolved = resolve_placement(&placement, Some(&rects), None, Some(&window), 1.0)
        .expect("recorded dock panel should resolve");

    assert_eq!(resolved.rect.min, egui::pos2(810.0, 110.0));
    assert_eq!(resolved.rect.size(), egui::vec2(380.0, 580.0));
}

#[test]
fn unknown_gate_is_closed_until_authored_by_the_host() {
    let mut gates = RuntimeUiGates::default();
    assert!(!gates.allows("not-yet-published"));
    gates.set("not-yet-published", true);
    assert!(gates.allows("not-yet-published"));
}

#[test]
fn manifest_rejects_unknown_fields() {
    let error = serde_json::from_str::<RuntimeUiManifest>(
        r#"{
            "surfaces": [{
                "id": "surface",
                "template": "ui/a.html",
                "stylesheet": "ui/a.css",
                "namespace": "surface",
                "unexpected": true,
                "placement": {"mode": "viewport"}
            }]
        }"#,
    )
    .expect_err("unknown manifest fields must be rejected");
    assert!(error.to_string().contains("unknown field"));
}

#[test]
fn manifest_validation_rejects_duplicate_identity_and_accepts_authored_action() {
    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "surfaces": [
                {
                    "id": "same",
                    "template": "ui/a.html",
                    "stylesheet": "ui/a.css",
                    "namespace": "one",
                    "placement": {"mode": "viewport"}
                },
                {
                    "id": "same",
                    "template": "ui/b.html",
                    "stylesheet": "ui/b.css",
                    "namespace": "two",
                    "actions": [{"callback": "button", "action": "not.allowed"}],
                    "placement": {"mode": "viewport"}
                }
            ]
        }"#,
    )
    .expect("JSON shape should parse");
    let error = manifest.validate().expect_err("identity must be unique");
    assert!(error.contains("duplicate runtime UI surface id"));

    let authored_action: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "surfaces": [{
                "id": "action-surface",
                "template": "ui/a.html",
                "stylesheet": "ui/a.css",
                "namespace": "action-surface",
                "actions": [{"callback": "button", "action": "not.allowed"}],
                "placement": {"mode": "viewport"}
            }]
        }"#,
    )
    .expect("JSON shape should parse");
    authored_action
        .validate()
        .expect("Twin-authored semantic actions must be accepted");
}

#[test]
fn workspace_selection_setting_uses_one_valid_page_id_and_falls_back_safely() {
    let pages = ["overview", "recipes", "materials"];
    assert_eq!(
        super::selected_workspace_page_id(pages.iter().copied(), Some("materials"), "overview"),
        "materials"
    );
    assert_eq!(
        super::selected_workspace_page_id(pages.iter().copied(), Some("unknown"), "overview"),
        "overview"
    );
    assert_eq!(
        super::selected_workspace_page_id(pages.iter().copied(), None, "overview"),
        "overview"
    );
}

#[test]
fn authored_workspace_has_one_layout_owner_and_twin_scoped_pages() {
    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "surfaces": [{
                "id": "factory-workspace",
                "template": "ui/workspace.html",
                "stylesheet": "ui/workspace.css",
                "namespace": "factory-workspace",
                "workspace": {
                    "host": "workspace-page",
                    "default_page": "recipes",
                    "selection_setting": "factory.workspace_page",
                    "pages": [
                        {
                            "id": "recipes",
                            "label": "Recipes",
                            "template": "ui/recipes.html",
                            "stylesheet": "ui/recipes.css",
                            "namespace": "factory-recipes"
                        },
                        {
                            "id": "materials",
                            "label": "Materials",
                            "template": "ui/materials.html",
                            "stylesheet": "ui/materials.css",
                            "namespace": "factory-materials"
                        }
                    ]
                },
                "placement": {
                    "mode": "window",
                    "anchor": "top_left",
                    "offset": [254, 58],
                    "width": 900,
                    "height": 820
                }
            }]
        }"#,
    )
    .expect("workspace manifest should parse");
    manifest.validate().expect("workspace contract is valid");
    let definition = &manifest.surfaces[0];
    let surface =
        RuntimeUiSurface::from_definition(definition, Handle::default(), Handle::default(), None)
            .expect("page assets can be admitted without a server in this unit test");
    assert_eq!(surface.id(), "factory-workspace");
    assert_eq!(surface.namespace(), "factory-recipes");
    assert_eq!(surface.active_workspace_page.as_deref(), Some("recipes"));
    assert_eq!(surface.layout_id, "factory-workspace");

    let mixed_selection_error = {
        let mut invalid = manifest.clone();
        invalid.surfaces[0].workspace.as_mut().unwrap().pages[1].setting =
            Some("ui.factory_materials".to_owned());
        invalid
            .validate()
            .expect_err("one workspace must have one page-selection contract")
    };
    assert!(mixed_selection_error.contains("cannot combine a selection setting"));

    let error = {
        let mut invalid = manifest;
        invalid.surfaces[0].workspace.as_mut().unwrap().pages[1].namespace =
            "factory-recipes".to_owned();
        invalid
            .validate()
            .expect_err("page namespaces must be unique")
    };
    assert!(error.contains("duplicate runtime UI namespace"));
}

#[test]
fn manifest_validation_rejects_unsafe_asset_path_and_bad_geometry() {
    let manifest: RuntimeUiManifest = serde_json::from_str(
        r#"{
            "surfaces": [{
                "id": "surface",
                "template": "../outside.html",
                "stylesheet": "ui/a.css",
                "namespace": "surface",
                "placement": {
                    "mode": "window",
                    "anchor": "top_left",
                    "width": 0.0,
                    "height": 10.0
                }
            }]
        }"#,
    )
    .expect("JSON shape should parse");
    let error = manifest
        .validate()
        .expect_err("unsafe path must be rejected");
    assert!(error.contains("relative asset path"));
}

#[test]
fn empty_exposure_text_does_not_reach_flair_as_css() {
    let mut properties = TemplateProperties::default().with("value", "previous");
    let mut style = InlineStyle::default();
    style.set("--ui-value", "previous");
    let mut properties_changed = false;
    let mut style_changed = false;

    apply_runtime_ui_property(
        "value",
        String::new(),
        true,
        &mut properties,
        &mut style,
        &mut properties_changed,
        &mut style_changed,
    );

    assert!(properties_changed);
    assert!(style_changed);
    assert_eq!(properties.get("value").map(String::as_str), Some(""));
    assert_eq!(style.get("--ui-value"), None);
}

/// Counts the frames on which an idle interface marks its inputs changed.
/// Each such frame costs a layout pass and a rebuild of every table.
#[test]
fn an_idle_interface_marks_nothing_changed() {
    use super::*;

    #[derive(Resource, Default)]
    struct Marked {
        nodes: usize,
        forms: usize,
    }

    let mut app = App::new();
    let mut workspace = WorkspaceResource::new();
    let twin = TwinId::new(7);
    workspace.active_twin = Some(twin);
    app.insert_resource(workspace)
        .init_resource::<Marked>()
        .insert_resource(RuntimeUiForms {
            owner_twin_id: Some(twin.raw()),
            ..default()
        })
        .add_systems(
            Update,
            (
                apply_runtime_ui_form_values,
                enable_runtime_ui_scroll_area_overflow,
                |nodes: Query<(), Changed<Node>>,
                 forms: Res<RuntimeUiForms>,
                 mut marked: ResMut<Marked>| {
                    marked.nodes += nodes.iter().count();
                    marked.forms += usize::from(forms.is_changed());
                },
            )
                .chain(),
        );
    app.world_mut()
        .resource_mut::<RuntimeUiForms>()
        .forms
        .insert("form".to_owned(), RuntimeUiFormState::default());
    let area = app
        .world_mut()
        .spawn((
            Node::default(),
            RuntimeUiScrollArea {
                horizontal: false,
                vertical: true,
            },
        ))
        .id();
    app.update();
    *app.world_mut().resource_mut::<Marked>() = Marked::default();

    app.update();
    app.update();
    let marked = app.world().resource::<Marked>();
    assert_eq!((marked.nodes, marked.forms), (0, 0));

    app.world_mut()
        .get_mut::<RuntimeUiScrollArea>(area)
        .expect("the scroll area exists")
        .horizontal = true;
    app.world_mut()
        .resource_mut::<RuntimeUiForms>()
        .forms
        .get_mut("form")
        .expect("the form exists")
        .pending_fields
        .insert("field".to_owned());
    app.update();
    let marked = app.world().resource::<Marked>();
    assert_eq!((marked.nodes, marked.forms), (1, 1));
}

#[test]
fn live_values_wait_for_an_edit_in_progress() {
    let shown = |forms: &RuntimeUiForms| {
        forms
            .application_value("panel", "yaw")
            .map(str::to_owned)
            .unwrap_or_default()
    };
    let mut forms = RuntimeUiForms::default();
    forms.follow_application("panel", [("yaw", "1".to_owned())]);
    assert_eq!(shown(&forms), "1");

    // A gesture stores a value and has not ended.
    let form = forms.form_mut("panel").unwrap();
    form.values.insert("yaw".to_owned(), "9".to_owned());
    form.held.insert("yaw".to_owned(), HeldField::new(false));
    forms.follow_application("panel", [("yaw", "2".to_owned())]);
    assert_eq!(shown(&forms), "9");

    // Reported, and refused by the owner: the live value returns.
    let form = forms.form_mut("panel").unwrap();
    form.held.insert("yaw".to_owned(), HeldField::new(true));
    forms.follow_application("panel", [("yaw", "2".to_owned())]);
    assert_eq!(shown(&forms), "9");
    std::thread::sleep(std::time::Duration::from_millis(450));
    forms.follow_application("panel", [("yaw", "2".to_owned())]);
    assert_eq!(shown(&forms), "2");
}

#[test]
fn a_system_surface_takes_its_files_from_the_application() {
    let admit = |template: &str| {
        let source = format!(
            r#"{{
            "kind":"lunco.runtime-ui-manifest.v1","surfaces":[
              {{"id":"prompt","owner":"system","namespace":"prompt","template":"{template}","stylesheet":"a.css","placement":{{"mode":"viewport"}}}}
            ]}}"#
        );
        let manifest = super::parse_runtime_ui_manifest("test manifest", &source).unwrap();
        manifest_state::require_application_files(&manifest.surfaces[0])
    };
    assert!(admit("ui/prompt.html").is_ok());
    assert!(admit("twin://someone/ui/prompt.html").is_err());
}

#[test]
fn a_window_too_tall_for_the_target_keeps_the_distance_to_its_edge() {
    let mut window = Window::default();
    window.resolution.set(1280.0, 633.0);
    let placement = RuntimeUiPlacement::Window {
        anchor: RuntimeUiWindowAnchor::TopLeft,
        region: RuntimeUiWindowRegion::Application,
        offset: Vec2::new(132.0, 94.0),
        width: 440.0,
        height: 760.0,
    };

    let rect = resolve_placement(&placement, None, None, Some(&window), 1.0)
        .unwrap()
        .rect;

    assert_eq!((rect.min.x, rect.min.y), (132.0, 94.0));
    assert_eq!((rect.width(), rect.max.y), (440.0, 633.0));
}
