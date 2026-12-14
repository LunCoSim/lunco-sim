//! USD runtime policy values that are shared by headless and UI adapters.

/// Twin-manifest key controlling persistence of generated USD runtime edits.
pub const RUNTIME_PERSISTENCE_SETTING: &str = "usd.runtime_persistence";
lunco_twin::declare_twin_setting! {
    key: RUNTIME_PERSISTENCE_SETTING,
    kind: Bool,
    owner: "lunco-usd-core",
    description: "Load the Twin's saved runtime state when its scene opens.",
}

// Read by the shipped `editor_workflow` Rhai tool, not by Rust; declared here,
// beside the other `usd` key, so the settings check knows the `usd` namespace.
lunco_twin::declare_twin_setting! {
    key: "usd.editor_autosave",
    kind: Bool,
    owner: "assets/scripting/tools/editor_workflow.rhai",
    description: "Save the authored document after each reviewed editor workflow checkpoint.",
}

/// Read the runtime-persistence policy from one Twin manifest.
///
/// The setting is disabled by omission and during an isolated run. A
/// malformed value is returned as an authoring error so callers cannot turn a
/// typo into an unexpected filesystem write.
pub fn runtime_persistence_for_twin(twin: &lunco_twin::Twin) -> Result<bool, String> {
    if lunco_twin::isolated_run_requested() {
        return Ok(false);
    }
    let Some(manifest) = twin.manifest.as_ref() else {
        return Ok(false);
    };
    match manifest.setting(RUNTIME_PERSISTENCE_SETTING) {
        None => Ok(false),
        Some(lunco_twin::TwinSettingValue::Bool(enabled)) => Ok(*enabled),
        Some(value) => Err(format!(
            "`{RUNTIME_PERSISTENCE_SETTING}` must be a boolean, got {value:?}"
        )),
    }
}
