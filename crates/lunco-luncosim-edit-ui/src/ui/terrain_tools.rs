//! Data and commands of the Tools panel: the terrain brushes and the script
//! tools that act on a click in the scene.
//!
//! The panel is `assets/ui/tools.html`; [`publish_tools`] fills its
//! `tools_palette` namespace. A script tool is a `.rhai` with `on_click/1` in
//! `assets/scripting/tools/`: adding or deleting the file adds or removes its
//! option, and nothing here knows what it does.

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_interaction_core::ArmedScriptTool;
use lunco_luncosim_edit_core::terrain_tools::{TerrainTool, TerrainToolState};
use lunco_tools::ToolRegistry;
use lunco_ui::RuntimeUiForms;
use lunco_workbench_core::{PanelId, WorkbenchSnapshot};

/// Panel id, exposure namespace and form id.
const TOOLS: &str = "tools_palette";

/// The option that arms nothing.
const OFF: &str = "off";

/// The brushes with their names and what a click does.
const BRUSHES: [(TerrainTool, &str, &str, &str); 5] = [
    (
        TerrainTool::None,
        OFF,
        "Off",
        "Pick a brush, then click the terrain.",
    ),
    (
        TerrainTool::Sculpt,
        "sculpt",
        "Sculpt",
        "Click raises, Alt+click digs, Ctrl+click flattens.",
    ),
    (
        TerrainTool::Flatten,
        "flatten",
        "Flatten",
        "Click levels the surface to the clicked height.",
    ),
    (
        TerrainTool::Crater,
        "crater",
        "Crater",
        "Click stamps one crater whose rim has the brush radius.",
    ),
    (
        TerrainTool::Rock,
        "rock",
        "Rock",
        "Click places one boulder with the brush radius.",
    ),
];

/// Arm a terrain brush or change its size. Omitted fields stay as they are.
#[Command(default, window)]
pub struct SetTerrainBrush {
    /// `sculpt`, `flatten`, `crater`, `rock` or `off`.
    pub tool: Option<String>,
    /// Radius in metres, 0.5 to 200.
    pub radius: Option<f64>,
    /// Height change of one click in metres, 0.05 to 50.
    pub strength: Option<f64>,
}

#[on_command(SetTerrainBrush)]
fn on_set_terrain_brush(
    trigger: On<SetTerrainBrush>,
    mut state: ResMut<TerrainToolState>,
) -> Result<Ack, String> {
    let request = trigger.event();
    let tool = match &request.tool {
        None => state.tool,
        Some(name) => {
            BRUSHES
                .iter()
                .find(|brush| brush.1 == name)
                .ok_or_else(|| format!("there is no terrain brush `{name}`"))?
                .0
        }
    };
    let (radius, strength) = TerrainToolState::sizes(
        request.radius.unwrap_or(f64::from(state.radius)),
        request.strength.unwrap_or(f64::from(state.strength)),
    )?;
    *state = TerrainToolState {
        tool,
        radius,
        strength,
    };
    Ok(Ack::new(OpId::new()))
}

/// Arm a script tool: the next clicks on scene objects run its `on_click`.
#[Command(default, window)]
pub struct ArmScriptTool {
    /// The tool's name. Empty or `off` disarms.
    pub tool: String,
}

#[on_command(ArmScriptTool)]
fn on_arm_script_tool(
    trigger: On<ArmScriptTool>,
    tools: Option<Res<ToolRegistry>>,
    mut armed: ResMut<ArmedScriptTool>,
) -> Result<Ack, String> {
    let name = &trigger.event().tool;
    armed.0 = if name.is_empty() || name == OFF {
        None
    } else if tools.is_some_and(|tools| tools.ui_click_tools().iter().any(|t| t.name == *name)) {
        Some(name.clone())
    } else {
        return Err(format!("there is no script tool `{name}` with `on_click`"));
    };
    Ok(Ack::new(OpId::new()))
}

register_commands!(on_set_terrain_brush, on_arm_script_tool);

fn tools_visible(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|snapshot| snapshot.is_panel_visible(PanelId(TOOLS)))
}

fn option(key: &str, label: &str) -> ExposureValue {
    ExposureValue::Map(vec![
        ("key".to_owned(), key.into()),
        ("label".to_owned(), label.into()),
    ])
}

fn publish_tools(
    mut exposures: ResMut<EngineExposures>,
    mut forms: ResMut<RuntimeUiForms>,
    brush: Res<TerrainToolState>,
    tools: Option<Res<ToolRegistry>>,
    armed: Res<ArmedScriptTool>,
) {
    let (_, name, _, hint) = BRUSHES
        .into_iter()
        .find(|entry| entry.0 == brush.tool)
        .unwrap_or(BRUSHES[0]);
    let script_tools = tools
        .map(|tools| tools.ui_click_tools())
        .unwrap_or_default();

    exposures.retain_across_scenes(TOOLS);
    let mut surface = exposures.writer(TOOLS);
    surface.property(
        "brushes",
        ExposureValue::Array(BRUSHES.iter().map(|b| option(b.1, b.2)).collect()),
    );
    surface.property("brush_hint", hint);
    surface.property("has_script_tools", !script_tools.is_empty());
    surface.property(
        "script_tools",
        ExposureValue::Array(
            std::iter::once(option(OFF, "Off"))
                .chain(
                    script_tools
                        .iter()
                        .map(|tool| option(&tool.name, &title_case(&tool.name))),
                )
                .collect(),
        ),
    );
    surface.property("script_armed", armed.armed());
    surface.visible(true);
    forms.bypass_change_detection().follow_application(
        TOOLS,
        [
            ("brush", name.to_owned()),
            ("radius", brush.radius.to_string()),
            ("strength", brush.strength.to_string()),
            (
                "script_tool",
                armed.0.clone().unwrap_or_else(|| OFF.to_owned()),
            ),
        ],
    );
}

/// `waypoint_editor` as `Waypoint editor`: a tool's name is the stem of its file.
fn title_case(name: &str) -> String {
    let name = name.replace('_', " ");
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
    app.add_systems(
        Update,
        publish_tools
            .in_set(lunco_workbench_core::view_model::ViewModelSet)
            .after(lunco_workbench_core::WorkbenchSnapshotPublishSet)
            .run_if(tools_visible)
            .run_if(super::publication_due()),
    );
}
