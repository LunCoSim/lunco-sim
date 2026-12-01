use std::path::PathBuf;

use lunco_assets_core::{transitive_file_closure, transitive_file_closure_with};
use lunco_assets_path::normalize;
use lunco_usd_compose::{compose_file_to_stage_with_roots, is_usd_layer, layer_dependency_arcs};

#[test]
fn follows_composition_and_asset_attribute_dependencies() {
    let dir = tempfile::tempdir().unwrap();
    let scene = dir.path().join("scene.usda");
    let rover = dir.path().join("rover.usda");
    let model = dir.path().join("Drive.mo");
    lunco_storage::write_file_sync(
        &scene,
        b"#usda 1.0\ndef Xform \"R\" (prepend references = @rover.usda@) {}\n",
    )
    .unwrap();
    lunco_storage::write_file_sync(
        &rover,
        b"#usda 1.0\ndef Xform \"P\" { asset info:sourceAsset = @Drive.mo@ }\n",
    )
    .unwrap();
    lunco_storage::write_file_sync(&model, b"model Drive end Drive;\n").unwrap();

    let closure = transitive_file_closure(
        &[scene],
        &lunco_assets_core::FileClosureLimits::default(),
        is_usd_layer,
        |bytes| layer_dependency_arcs(bytes).map_err(|error| error.to_string()),
    )
    .expect("valid fixture closure");
    assert!(closure.contains(&normalize(&rover)), "{closure:?}");
    assert!(closure.contains(&normalize(&model)), "{closure:?}");
}

#[test]
fn delegates_schemed_reference_resolution_to_the_asset_caller() {
    let dir = tempfile::tempdir().unwrap();
    let assets = dir.path().join("assets");
    let scene = dir.path().join("scene.usda");
    let rover = assets.join("vessels/rover.usda");
    lunco_storage::ensure_directory_sync(rover.parent().unwrap()).unwrap();
    lunco_storage::write_file_sync(
        &scene,
        b"#usda 1.0\ndef Xform \"R\" (prepend references = @lunco://vessels/rover.usda@) {}\n",
    )
    .unwrap();
    lunco_storage::write_file_sync(&rover, b"#usda 1.0\n").unwrap();

    let closure = transitive_file_closure_with(
        &[PathBuf::from(&scene)],
        &lunco_assets_core::FileClosureLimits::default(),
        |arc, _| lunco_assets_core::parse_lunco_uri(arc).map(|relative| assets.join(relative)),
        is_usd_layer,
        |bytes| layer_dependency_arcs(bytes).map_err(|error| error.to_string()),
    )
    .expect("valid fixture closure");
    assert!(closure.contains(&normalize(&rover)), "{closure:?}");
}

#[test]
fn composes_available_siblings_when_one_layer_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let scene = dir.path().join("scene café.usda");
    let available = dir.path().join("available #%.usda");
    lunco_storage::write_file_sync(
        &scene,
        br#"#usda 1.0
(
    subLayers = [
        @missing.usda@,
        @available #%.usda@
    ]
)
def Xform "Root" {}
"#,
    )
    .unwrap();
    lunco_storage::write_file_sync(
        &available,
        br#"#usda 1.0
def Xform "Available" {}
"#,
    )
    .unwrap();

    let stage =
        compose_file_to_stage_with_roots(&scene, None, None, openusd_schemas::schema_registry())
            .expect("a missing sibling layer must not discard available USD content");
    assert!(stage.prim("/Root").unwrap().is_defined().unwrap());
    assert!(stage.prim("/Available").unwrap().is_defined().unwrap());
    assert!(!stage.prim("/Missing").unwrap().is_defined().unwrap());

    let root_id = lunco_storage::file_path_to_uri(&scene).unwrap();
    for invalid in [
        "file:///invalid%00.usda",
        "file:///invalid%GG.usda",
        "file:///invalid.usda?query",
    ] {
        let source = format!("#usda 1.0\n(subLayers = [@{invalid}@])\ndef Xform \"Root\" {{}}\n");
        let error = lunco_usd_compose::compose_source_to_stage_with_roots(
            &root_id,
            &source,
            None,
            None,
            openusd_schemas::schema_registry(),
        )
        .err()
        .expect("invalid file URI must reject composition");
        assert!(error.to_string().contains("file URI"), "{error}");
    }
}

#[test]
fn native_dependency_discovery_excludes_inactive_reference_items() {
    let source = r#"#usda 1.0
def Xform "Root" (
    prepend references = @active.usda@
    delete references = @deleted.usda@
    reorder references = @reordered.usda@
) {
    asset info:sourceAsset = @Program.mo@
}
"#;
    let dependencies = layer_dependency_arcs(source.as_bytes()).unwrap();
    assert_eq!(dependencies, ["Program.mo", "active.usda"]);
    let layer =
        openusd::sdf::Layer::from_bytes("dependencies.usda", source.as_bytes().to_vec()).unwrap();
    let parsed = lunco_usd_compose::layer_dependency_paths(layer.data()).unwrap();
    assert_eq!(parsed, dependencies);
    let format = openusd::sdf::LayerRegistry::find_by_extension("usdc").unwrap();
    let binary = format.write_bytes(layer.data()).unwrap();
    assert_eq!(
        layer_dependency_arcs(binary.bytes.as_ref()).unwrap(),
        dependencies
    );
    assert!(lunco_usd_compose::layer_dependency_paths(&openusd::sdf::Data::default()).is_err());
}
