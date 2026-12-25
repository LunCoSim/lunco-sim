//! Compiles the Rhai sources that a validated scene and its Twin name.
//!
//! A script that does not parse stops its scene at run time
//! (`scenario-source-failed`). Pre-flight reads the same files and compiles
//! them with the parser limits of the running engine, so the author learns it
//! before a run.

use crate::validate::ValidationReport;
use lunco_usd_bevy_stage::UsdRead;
use std::path::Path;

/// Every Rhai source that a program of the stage names.
pub(crate) fn stage_scripts(view: &impl UsdRead) -> Result<Vec<String>, String> {
    let mut scripts = std::collections::BTreeSet::new();
    for prim in view.prim_paths() {
        let identifier = view
            .asset_identifier(&prim, "info:sourceAsset")
            .map_err(|error| error.to_string())?;
        scripts.extend(identifier.filter(|identifier| is_rhai(identifier)));
    }
    Ok(scripts.into_iter().collect())
}

fn is_rhai(identifier: &str) -> bool {
    Path::new(identifier)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("rhai"))
}

/// The compile error of one Rhai file, if it has one.
fn compile_error(file: &Path) -> Option<String> {
    let text = match crate::validate::read_native_text_bounded(file) {
        Ok(text) => text,
        Err(error) => return Some(error),
    };
    crate::validate::rhai_compile_error(&text)
}

/// Compile the scripts of each report and add what fails to its errors. One
/// file named by several scenes is compiled once.
pub(crate) fn check_reports(reports: &mut [&mut ValidationReport], twin: Option<&Path>) {
    let mut known = std::collections::BTreeMap::new();
    for report in reports.iter_mut() {
        for script in std::mem::take(&mut report.scripts) {
            let file = match crate::validate::native_asset_file(&script, twin) {
                Ok(file) => file,
                Err(error) => {
                    report.errors.push(format!("script {error}"));
                    continue;
                }
            };
            let failure = known
                .entry(file.clone())
                .or_insert_with(|| compile_error(&file));
            if let Some(error) = failure {
                report
                    .errors
                    .push(format!("script {}: {error}", shown(&file, twin)));
            }
        }
        report.ok = report.errors.is_empty();
    }
}

/// Compile Twin-relative scripts that no scene names (the observers of
/// `[verification]` cases) and return what fails.
pub(crate) fn check_files(root: &Path, relative: impl IntoIterator<Item = std::path::PathBuf>) -> Vec<String> {
    let files: std::collections::BTreeSet<_> = relative.into_iter().collect();
    files
        .into_iter()
        .filter_map(|relative| {
            let file = root.join(&relative);
            compile_error(&file).map(|error| format!("script {}: {error}", shown(&file, Some(root))))
        })
        .collect()
}

/// The path an author knows: below the Twin where it is one of its files.
fn shown(file: &Path, twin: Option<&Path>) -> String {
    twin.and_then(|root| file.strip_prefix(root).ok())
        .unwrap_or(file)
        .to_string_lossy()
        .replace('\\', "/")
}
