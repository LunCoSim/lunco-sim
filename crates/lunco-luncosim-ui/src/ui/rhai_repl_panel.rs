//! Data and commands of the Rhai Console: run snippets in the live app and see
//! their output, on web *and* native.
//!
//! A snippet is a `RunRhai` command, as from the API, MCP or the native
//! `luncosim rhai` client, and its answer is that command's outcome.
//!
//! The panel is `assets/ui/rhai_repl.html`. Its two `<code>` elements show the
//! texts [`INPUT`] and [`OUTPUT`].

use bevy::prelude::*;
use lunco_core::{CommandOutcome, CommandResults};
use lunco_exposure_core::EngineExposures;
use lunco_scripting_rhai_runtime::commands::RunRhai;
use lunco_ui::{CodeOptions, RuntimeUiCapabilities, RuntimeUiCodeText, RuntimeUiCodeTexts};

/// Panel id and exposure namespace.
const REPL: &str = "rhai_repl";
const INPUT: &str = "rhai_repl.input";
const OUTPUT: &str = "rhai_repl.output";

/// Run the script typed into the Rhai Console.
#[lunco_core::Command(default, window)]
pub struct RunRhaiConsole {}

/// Remove the scripts and answers that the Rhai Console shows. Scripts that
/// have not answered yet stay.
#[lunco_core::Command(default, window)]
pub struct ClearRhaiConsole {}

struct Submitted {
    /// Command that runs the script.
    id: u64,
    code: String,
    answer: Option<String>,
}

/// Scripts in the order they were submitted.
#[derive(Resource, Default)]
struct RhaiConsole {
    scripts: Vec<Submitted>,
}

pub(super) fn install(app: &mut App) {
    RuntimeUiCapabilities::provide(app, "rhai-console");
    register_all_commands(app);
    app.init_resource::<RhaiConsole>()
        .add_systems(Startup, open_texts)
        .add_systems(Update, show_answers);
}

fn open_texts(mut texts: ResMut<RuntimeUiCodeTexts>, mut exposures: ResMut<EngineExposures>) {
    let wrapped = CodeOptions {
        wrap: true,
        ..default()
    };
    texts.open(INPUT, RuntimeUiCodeText::new("", wrapped.clone()));
    let output = CodeOptions {
        read_only: true,
        ..wrapped
    };
    texts.open(OUTPUT, RuntimeUiCodeText::new("", output));
    exposures.retain_across_scenes(REPL);
    let mut surface = exposures.writer(REPL);
    surface.property("empty", true);
    surface.visible(true);
}

#[lunco_core::on_command(RunRhaiConsole)]
fn on_run_rhai_console(
    _trigger: On<RunRhaiConsole>,
    mut texts: ResMut<RuntimeUiCodeTexts>,
    mut commands: Commands,
) -> Result<lunco_command_contracts::Ack, String> {
    let input = texts
        .get_mut(INPUT)
        .ok_or("the Rhai Console is not ready")?;
    let code = input.text();
    if code.trim().is_empty() {
        return Err("there is no script to run".into());
    }
    input.set_text("");
    input.request_focus();
    commands.queue(move |world: &mut World| {
        let id = lunco_api::executor::submit_user_command(world, RunRhai { code: code.clone() });
        world.resource_mut::<RhaiConsole>().scripts.push(Submitted {
            id,
            code,
            answer: None,
        });
    });
    Ok(lunco_command_contracts::Ack::default())
}

#[lunco_core::on_command(ClearRhaiConsole)]
fn on_clear_rhai_console(_trigger: On<ClearRhaiConsole>, mut console: ResMut<RhaiConsole>) {
    console.scripts.retain(|script| script.answer.is_none());
}

lunco_core::register_commands!(on_run_rhai_console, on_clear_rhai_console);

fn show_answers(
    results: Res<CommandResults>,
    mut console: ResMut<RhaiConsole>,
    mut texts: ResMut<RuntimeUiCodeTexts>,
    mut exposures: ResMut<EngineExposures>,
) {
    let answered = |script: &Submitted| {
        let waits = script.answer.is_none();
        waits && !matches!(results.get(script.id), Some(CommandOutcome::Pending))
    };
    if console.scripts.iter().any(answered) {
        for script in console.scripts.iter_mut().filter(|script| answered(script)) {
            script.answer = Some(answer(results.get(script.id)));
        }
    }
    if !console.is_changed() {
        return;
    }
    let shown: Vec<String> = console
        .scripts
        .iter()
        .map(|script| {
            let answer = script.answer.as_deref().unwrap_or("Running…");
            format!("› {}\n{answer}\n", script.code)
        })
        .collect();
    exposures.writer(REPL).property("empty", shown.is_empty());
    if let Some(output) = texts.get_mut(OUTPUT) {
        output.set_text(&shown.join("\n"));
        let end = output.end();
        output.select(end, end);
    }
}

/// What a script that has ended printed and returned, or why it failed.
fn answer(outcome: Option<&CommandOutcome>) -> String {
    match outcome {
        Some(CommandOutcome::Succeeded(ack)) => {
            let printed = ack.data.as_ref().and_then(|data| data.get("stdout"));
            match printed.and_then(|printed| printed.as_str()) {
                Some(printed) if !printed.is_empty() => printed.to_owned(),
                _ => "ok".into(),
            }
        }
        Some(CommandOutcome::Failed(message)) => format!("error: {message}"),
        Some(CommandOutcome::Rejected(reason)) => format!("error: {reason}"),
        Some(CommandOutcome::Pending) | None => "error: the answer is no longer available".into(),
    }
}
