//! Checks a USD text layer before a program that builds no app writes it.

use std::path::Path;

use lunco_usd_compose::layer_text::LayerText;

/// Parse `text` and compose it as the file `path`, which need not exist yet.
/// A file below a `twin.toml` composes as a file of that Twin, so its `twin:/`
/// paths and the Twins it uses resolve. Returns the warnings; a text that does
/// not parse and a reference that leads nowhere are errors. `WriteUsdLayer`
/// makes the same check for the documents of a running application.
pub fn check_usd_text(path: &Path, text: &str) -> Result<Vec<String>, String> {
    let layer = LayerText::parse(text.to_owned())?;
    // The Twin is looked up from a folder that exists: the last folders of a
    // new file are made when it is written.
    let folder = path
        .ancestors()
        .skip(1)
        .find(|folder| folder.is_dir())
        .ok_or_else(|| format!("{} is in no folder", path.display()))?;
    let name = path
        .file_name()
        .ok_or_else(|| format!("{} names no file", path.display()))?;
    let twin = crate::validate::owning_twin(&folder.join(name))?;
    let root_id = lunco_storage::file_path_to_uri(path).map_err(|error| error.to_string())?;
    let assets = crate::validate::engine_assets_root().map_err(|error| error.to_string())?;
    layer.check(
        &root_id,
        Some(assets.as_path()),
        twin.as_ref().map(|twin| &twin.scope),
        lunco_usd_authoring::schema::native_registry(),
    )
}

#[cfg(test)]
mod tests {
    use super::check_usd_text;

    /// A Twin with one component, `parts/crate.usda`.
    fn twin() -> tempfile::TempDir {
        let twin = tempfile::tempdir().unwrap();
        for (file, text) in [
            ("twin.toml", "name = \"fixture\"\nversion = \"0.1.0\"\n"),
            ("parts/crate.usda", "#usda 1.0\ndef Xform \"Crate\"\n{\n}\n"),
        ] {
            lunco_storage::write_file_sync(&twin.path().join(file), text.as_bytes()).unwrap();
        }
        twin
    }

    fn scene(reference: &str) -> String {
        format!(
            "#usda 1.0\ndef Xform \"Yard\" (\n    prepend references = {reference}\n)\n{{\n}}\n"
        )
    }

    #[test]
    fn a_new_layer_is_composed_from_the_place_it_will_have() {
        let twin = twin();
        // Neither the file nor its folder exists.
        let path = twin.path().canonicalize().unwrap().join("scenes/yard.usda");
        for reference in [
            "@../parts/crate.usda@</Crate>",
            "@twin:/parts/crate.usda@</Crate>",
        ] {
            assert_eq!(check_usd_text(&path, &scene(reference)), Ok(Vec::new()));
        }
        assert!(!path.exists(), "a check writes nothing");
    }

    #[test]
    fn a_broken_text_or_reference_is_refused_with_its_line() {
        let twin = twin();
        let path = twin.path().canonicalize().unwrap().join("scenes/yard.usda");
        assert!(check_usd_text(&path, "#usda 1.0\ndef Xform \"Yard\" {").is_err());
        for (reference, reason) in [
            ("@../parts/absent.usda@</Crate>", "was not found"),
            ("@../parts/crate.usda@</Barrel>", "has no such prim"),
        ] {
            let error = check_usd_text(&path, &scene(reference)).unwrap_err();
            assert!(error.contains("line 3"), "{error}");
            assert!(error.contains(reason), "{error}");
        }
    }
}
