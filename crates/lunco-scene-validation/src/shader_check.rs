//! Compiles the shaders of a validated scene.
//!
//! Composition needs the engine's shader modules, which only the renderer
//! links. The windowed application therefore passes its compiler in as a
//! [`ShaderCheck`]; this module selects the shaders and reads their files.

use crate::validate::ValidationReport;
use lunco_usd_bevy_stage::UsdRead;
use std::cell::RefCell;
use std::path::{Path, PathBuf};

/// Compile shaders by asset path, reading files through the second argument.
/// Returns the path and error of each one that does not compile.
pub type ShaderCheck = fn(&[String], &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)>;

/// Every WESL source that a material of the stage names.
pub(crate) fn stage_shaders(view: &impl UsdRead) -> Result<Vec<String>, String> {
    let mut shaders = std::collections::BTreeSet::new();
    for prim in view.prim_paths() {
        for property in ["info:wesl:sourceAsset", "info:wesl:vertexAsset"] {
            let identifier = view
                .asset_identifier(&prim, property)
                .map_err(|error| error.to_string())?;
            shaders.extend(identifier.filter(|identifier| !identifier.is_empty()));
        }
    }
    Ok(shaders.into_iter().collect())
}

/// Asset paths of native files. A file of the engine library has its
/// `lunco://` path; any other is read below the folder that owns it.
struct Files {
    engine: Option<PathBuf>,
    twin: Option<PathBuf>,
    folders: RefCell<Vec<PathBuf>>,
}

impl Files {
    fn asset_path(&self, identifier: &str) -> Result<String, String> {
        if lunco_assets_core::parse_lunco_uri(identifier).is_some() {
            return Ok(identifier.to_owned());
        }
        let file = match lunco_assets_core::parse_twin_uri(identifier) {
            Some((_, relative)) => self
                .twin
                .as_ref()
                .map(|root| root.join(relative))
                .ok_or_else(|| format!("`{identifier}` needs its Twin folder"))?,
            None => lunco_assets_core::resolve_asset_input(
                identifier,
                lunco_storage::StorageEntryKind::File,
            )
            .map_err(|error| format!("{identifier}: {error}"))?,
        };
        if let Some(relative) = self
            .engine
            .as_ref()
            .and_then(|root| file.strip_prefix(root).ok())
        {
            return Ok(lunco_assets_core::engine_asset_uri(&slashed(relative)));
        }
        let folder = self
            .twin
            .clone()
            .filter(|root| file.starts_with(root))
            .or_else(|| owner_folder(&file))
            .ok_or_else(|| format!("`{identifier}` has no folder"))?;
        let mut folders = self.folders.borrow_mut();
        let index = match folders.iter().position(|known| *known == folder) {
            Some(index) => index,
            None => {
                folders.push(folder.clone());
                folders.len() - 1
            }
        };
        let relative = file.strip_prefix(&folder).map_err(|e| e.to_string())?;
        Ok(format!("files{index}://{}", slashed(relative)))
    }

    fn read(&self, asset_path: &str) -> Option<String> {
        let file = match asset_path.strip_prefix("files") {
            Some(rest) => {
                let (index, relative) = rest.split_once("://")?;
                let folder = self
                    .folders
                    .borrow()
                    .get(index.parse::<usize>().ok()?)?
                    .clone();
                folder.join(relative)
            }
            None => lunco_assets_core::resolve_asset_input(
                asset_path,
                lunco_storage::StorageEntryKind::File,
            )
            .ok()?,
        };
        crate::validate::read_native_text_bounded(&file).ok()
    }

    /// The message with the folders an author knows.
    fn native(&self, message: String) -> String {
        let folders = self.folders.borrow();
        folders
            .iter()
            .enumerate()
            .fold(message, |message, (index, folder)| {
                message.replace(
                    &format!("files{index}://"),
                    &format!("{}/", slashed(folder)),
                )
            })
    }
}

fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The Twin folder around a file, or the folder it is in.
fn owner_folder(file: &Path) -> Option<PathBuf> {
    file.ancestors()
        .skip(1)
        .find(|folder| folder.join("twin.toml").is_file())
        .or_else(|| file.parent())
        .map(Path::to_path_buf)
}

/// Compile the shaders of each report and add what fails to its errors.
pub(crate) fn check_reports(
    reports: &mut [&mut ValidationReport],
    twin: Option<&Path>,
    check: ShaderCheck,
) {
    let files = Files {
        engine: crate::validate::engine_assets_root().ok(),
        twin: twin.map(Path::to_path_buf),
        folders: RefCell::default(),
    };
    let mut paths = std::collections::BTreeSet::new();
    let mut used = Vec::new();
    for report in reports.iter_mut() {
        let mut own = Vec::new();
        for shader in std::mem::take(&mut report.shaders) {
            match files.asset_path(&shader) {
                Ok(path) => {
                    paths.insert(path.clone());
                    own.push(path);
                }
                Err(error) => report.errors.push(format!("shader {error}")),
            }
        }
        used.push(own);
    }
    if paths.is_empty() {
        return;
    }
    let failures = check(&paths.into_iter().collect::<Vec<_>>(), &|path| {
        files.read(path)
    });
    for (report, own) in reports.iter_mut().zip(used) {
        for (_, error) in failures.iter().filter(|(path, _)| own.contains(path)) {
            let error = files.native(error.clone());
            report
                .errors
                .push(format!("shader does not compile: {error}"));
        }
        report.ok = report.errors.is_empty();
    }
}
