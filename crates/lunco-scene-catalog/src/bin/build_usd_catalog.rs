//! Writes the scene catalog of a web bundle.
//!
//! ```text
//! cargo run -p lunco-scene-catalog --bin build_usd_catalog -- <dist>/assets
//! ```
//!
//! Run it before `build_asset_manifest`, which packs the table with the other
//! engine sources. A file that does not parse stays in the table with its error.
#![cfg_attr(not(target_arch = "wasm32"), allow(clippy::disallowed_methods))]

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let Some(dir) = std::env::args().nth(1).map(std::path::PathBuf::from) else {
        eprintln!("usage: build_usd_catalog <assets-dir>");
        std::process::exit(2);
    };
    match write_catalog(&dir) {
        Ok(count) => println!("{count} USD file(s) → {}", catalog_path(&dir).display()),
        Err(error) => {
            eprintln!("build_usd_catalog: {error}");
            std::process::exit(1);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn catalog_path(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join(lunco_assets_core::ENGINE_CATALOG_FILE_NAME)
}

#[cfg(not(target_arch = "wasm32"))]
fn write_catalog(dir: &std::path::Path) -> Result<usize, String> {
    let named = |error: std::io::Error| format!("{}: {error}", dir.display());
    let root = std::fs::canonicalize(dir).map_err(named)?;
    let (files, diagnostics) =
        lunco_assets_runtime::discovery::read_files_with_extension(&root, "usda");
    if !diagnostics.is_empty() {
        return Err(diagnostics.join("\n"));
    }
    let mut table = lunco_scene_catalog::spawn_meta::EngineCatalog::new();
    for (path, text) in files {
        let relative = std::path::Path::new(&path)
            .strip_prefix(&root)
            .map_err(|error| format!("{path}: {error}"))?;
        table.insert(
            lunco_assets_path::slashed(relative),
            lunco_scene_catalog::spawn_meta::parse_spawn_meta(&text),
        );
    }
    let json = serde_json::to_vec(&table).map_err(|error| error.to_string())?;
    std::fs::write(catalog_path(dir), json).map_err(named)?;
    Ok(table.len())
}

#[cfg(target_arch = "wasm32")]
fn main() {}
