//! `luncosim run FILE.rhai [ARGS…]`: one Rhai tool, from the command line.
//!
//! The tool runs from its first line to its last in an engine of its own. There
//! is no Bevy app, no world, no window and no port, so none of the functions of
//! a scenario exist here (`cmd`, `query`, `find`). It has the values, maths,
//! vectors and profiles of every LunCoSim script, and in addition:
//!
//! - `args()` and `exit(code)`;
//! - `read_text`, `write_text`, `file_exists` and `list_files` below the folder
//!   of its Twin ([`files`]);
//! - `import` of files of that folder and of `lunco://` ([`imports`]);
//! - numbers and meshes of USD text ([`usd_text`]);
//! - the limits of `lunco_hooks_rhai::tool_limits`.

#![forbid(unsafe_code)]

mod files;
mod imports;
mod usd_text;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rhai::{Array, Dynamic, Engine, EvalAltResult, ImmutableString, Position};

use files::Folder;
use imports::{Library, ToolImports};

/// Parses a USD text and composes it as the file it is for. Returns the
/// warnings, or why the text is refused. The program supplies it, because the
/// check belongs to the crates that read USD.
pub type UsdCheck = fn(&Path, &str) -> Result<Vec<String>, String>;

/// The script failed.
const FAILED: i32 = 1;
/// The command line is wrong; nothing ran.
const WRONG_USE: i32 = 2;

const USAGE: &str = "\
usage: luncosim run FILE.rhai [ARGS...]

Runs a Rhai tool without a simulation, a window or a port. The tool reads and
writes files below the folder of its Twin: the nearest one above FILE with a
twin.toml, else the folder of FILE. args() gives it ARGS as a list of strings.
Exit code: 0, 1 when the script fails, or the code of exit(code).";

/// Run the tool named by `args` (what follows `luncosim run`) and return the
/// exit code of the process.
pub fn run(args: &[String], check_usd: UsdCheck) -> i32 {
    match args.first().map(String::as_str) {
        None => {
            eprintln!("{USAGE}");
            WRONG_USE
        }
        Some("--help" | "-h") => {
            println!("{USAGE}");
            0
        }
        Some(option) if option.starts_with('-') => {
            eprintln!("luncosim run: unknown option '{option}'\n{USAGE}");
            WRONG_USE
        }
        Some(file) => match run_file(Path::new(file), &args[1..], check_usd, shipped_library) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("luncosim run: {error}");
                FAILED
            }
        },
    }
}

fn shipped_library() -> Result<PathBuf, String> {
    lunco_assets_core::assets_dir_abs().map_err(|error| error.to_string())
}

fn fail(message: impl Into<String>) -> Box<EvalAltResult> {
    Box::new(EvalAltResult::ErrorRuntime(
        Dynamic::from(message.into()),
        Position::NONE,
    ))
}

fn run_file(
    file: &Path,
    arguments: &[String],
    check_usd: UsdCheck,
    library: Library,
) -> Result<i32, String> {
    let script = lunco_storage::canonicalize_file_path(file)
        .map_err(|error| format!("{}: {error}", file.display()))?;
    let folder = Arc::new(Folder::of_script(&script)?);
    let path = script
        .strip_prefix(folder.root())
        .map(lunco_assets_path::slashed)
        .map_err(|_| format!("{} is outside its folder", script.display()))?;
    let id = imports::own_address(&path);
    let text = folder.read_text(&path)?;
    let engine = engine(Arc::clone(&folder), arguments, check_usd, library);
    let result = imports::compile(&engine, &text, &id).and_then(|script| engine.run_ast(&script));
    match result {
        Ok(()) => Ok(0),
        Err(error) => ended(*error, id, folder.root()),
    }
}

fn engine(
    folder: Arc<Folder>,
    arguments: &[String],
    check_usd: UsdCheck,
    library: Library,
) -> Engine {
    let mut engine = lunco_hooks_rhai::new_engine();
    lunco_hooks_rhai::tool_limits::apply(&mut engine);
    lunco_hooks_rhai::register_json(&mut engine);
    lunco_hooks_rhai::register_value_functions(&mut engine);
    lunco_scripting_rhai_core::rhai_math::register(&mut engine);
    usd_text::register(&mut engine);

    let arguments: Array = arguments.iter().cloned().map(Dynamic::from).collect();
    engine.register_fn("args", move || arguments.clone());

    // Rhai's own `exit` ends a script like its last line does, and its value is
    // lost. These take its place: functions of the engine come before packages.
    let stop = |code| {
        Err::<Dynamic, _>(Box::new(EvalAltResult::ErrorTerminated(
            code,
            Position::NONE,
        )))
    };
    engine.register_fn("exit", move || stop(Dynamic::UNIT));
    engine.register_fn("exit", move |code: Dynamic| stop(code));

    let place = Arc::clone(&folder);
    engine.register_fn("read_text", move |path: ImmutableString| {
        place.read_text(&path).map_err(fail)
    });
    let place = Arc::clone(&folder);
    engine.register_fn("file_exists", move |path: ImmutableString| {
        place.exists(&path).map_err(fail)
    });
    let place = Arc::clone(&folder);
    engine.register_fn("list_files", move |path: ImmutableString| {
        place
            .list(&path)
            .map(|names| names.into_iter().map(Dynamic::from).collect::<Array>())
            .map_err(fail)
    });
    let place = Arc::clone(&folder);
    engine.register_fn(
        "write_text",
        move |path: ImmutableString, text: ImmutableString| {
            let warnings = place.write_text(&path, &text, check_usd).map_err(fail)?;
            for warning in &warnings {
                eprintln!("{path}: warning: {warning}");
            }
            Ok::<Array, Box<EvalAltResult>>(warnings.into_iter().map(Dynamic::from).collect())
        },
    );
    engine.set_module_resolver(ToolImports::new(folder, library));
    engine
}

/// How a script ended that did not reach its last line: the code of `exit`, or
/// the message of an error with the file, line and column it comes from and the
/// calls that led there.
fn ended(error: EvalAltResult, script: String, root: &Path) -> Result<i32, String> {
    let place = |id: &str, position: Position| {
        let file = imports::own_path(id).map_or_else(
            || id.to_owned(),
            |path| root.join(path).display().to_string(),
        );
        match (position.line(), position.position()) {
            (Some(line), Some(column)) => format!("{file}:{line}:{column}"),
            (Some(line), None) => format!("{file}:{line}"),
            _ => file,
        }
    };
    let mut source = script;
    let mut error = error;
    let mut calls = Vec::new();
    loop {
        error = match error {
            EvalAltResult::ErrorInFunctionCall(name, from, inner, position) => {
                let name = if name.starts_with("anon$") {
                    "a closure".to_owned()
                } else {
                    format!("`{name}`")
                };
                calls.push(format!(
                    "  in {name}, called at {}",
                    place(&source, position)
                ));
                if !from.is_empty() {
                    source = from;
                }
                *inner
            }
            EvalAltResult::ErrorInModule(id, inner, position) => {
                calls.push(format!("  imported at {}", place(&source, position)));
                // A file that could not be read has no line of its own.
                source = id;
                *inner
            }
            EvalAltResult::ErrorTerminated(value, position) => {
                return exit_code(&value)
                    .map_err(|error| format!("{}: {error}", place(&source, position)));
            }
            mut last => {
                let position = last.take_position();
                let mut message = format!("{}: {last}", place(&source, position));
                for call in calls.iter().rev() {
                    message.push('\n');
                    message.push_str(call);
                }
                return Err(message);
            }
        };
    }
}

/// `exit()` is success; `exit(code)` takes what every system can report.
fn exit_code(value: &Dynamic) -> Result<i32, String> {
    if value.is_unit() {
        return Ok(0);
    }
    value
        .as_int()
        .ok()
        .and_then(|code| u8::try_from(code).ok())
        .map(i32::from)
        .ok_or_else(|| format!("exit needs a whole number from 0 to 255, got {value}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Refuses what the real check would: a text that is no USD.
    fn check(_: &Path, text: &str) -> Result<Vec<String>, String> {
        if text.starts_with("#usda 1.0") {
            Ok(vec!["a warning".to_owned()])
        } else {
            Err("line 1: no USD".to_owned())
        }
    }

    fn no_library() -> Result<PathBuf, String> {
        Err("no library in this test".to_owned())
    }

    /// Write `files` and run the first one.
    fn run_tool(files: &[(&str, &str)], arguments: &[&str]) -> (tempfile::TempDir, Outcome) {
        let twin = tempfile::tempdir().unwrap();
        for (file, text) in files {
            lunco_storage::write_file_sync(&twin.path().join(file), text.as_bytes()).unwrap();
        }
        let arguments: Vec<String> = arguments.iter().map(ToString::to_string).collect();
        let outcome = run_file(&twin.path().join(files[0].0), &arguments, check, no_library);
        (twin, outcome)
    }

    type Outcome = Result<i32, String>;

    fn outcome(script: &str) -> Outcome {
        run_tool(&[("tool.rhai", script)], &["one", "two words"]).1
    }

    #[test]
    fn the_exit_code_is_that_of_the_script() {
        assert_eq!(outcome("let x = 1;"), Ok(0));
        // The value of the last statement is not an exit code.
        assert_eq!(outcome("41 + 1"), Ok(0));
        assert_eq!(outcome("exit(); throw \"not reached\";"), Ok(0));
        assert_eq!(outcome("fn stop() { exit(3); } stop(); throw 1;"), Ok(3));
        for wrong in ["exit(256)", "exit(-1)", "exit(\"no\")"] {
            let error = outcome(wrong).unwrap_err();
            assert!(error.contains("0 to 255"), "{wrong}: {error}");
        }
    }

    #[test]
    fn a_wrong_command_line_has_its_own_code() {
        let run = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(ToString::to_string).collect();
            run(&args, check)
        };
        assert_eq!(run(&[]), WRONG_USE);
        assert_eq!(run(&["--fast"]), WRONG_USE);
        assert_eq!(run(&["--help"]), 0);
        assert_eq!(run(&["/there/is/no/such/tool.rhai"]), FAILED);
    }

    #[test]
    fn the_arguments_reach_every_function() {
        let script = "
            fn second() { args()[1] }
            if args().len != 2 || second() != \"two words\" { throw \"wrong arguments\"; }
        ";
        assert_eq!(outcome(script), Ok(0));
    }

    #[test]
    fn an_error_names_its_file_and_line() {
        let error = outcome("let x = 1;\nlet y = ;").unwrap_err();
        assert!(error.contains("tool.rhai:2:"), "{error}");
        let error = outcome("let x = 1;\n\nthrow \"no ground\";").unwrap_err();
        assert!(error.contains("tool.rhai:3:"), "{error}");
        assert!(error.contains("no ground"), "{error}");
        let error = outcome("\ncmd(\"Exit\", #{});").unwrap_err();
        assert!(error.contains("tool.rhai:2:"), "{error}");
        assert!(error.contains("not found"), "{error}");
    }

    #[test]
    fn an_error_in_an_imported_file_names_that_file_and_the_call() {
        let (_twin, outcome) = run_tool(
            &[
                (
                    "tools/build/scene.rhai",
                    "import \"parts\" as parts;\nparts::mast();",
                ),
                (
                    "tools/build/parts.rhai",
                    "const HIGH = 8;\nfn mast() { inner(HIGH) }\n\nfn inner(high) {\n    throw `mast of ${high}`;\n}",
                ),
                ("twin.toml", "name = \"fixture\"\n"),
            ],
            &[],
        );
        let error = outcome.unwrap_err();
        let first = error.lines().next().unwrap();
        assert!(first.contains("parts.rhai:5:"), "{error}");
        assert!(first.contains("mast of 8"), "{error}");
        assert!(error.contains("in `mast`, called at "), "{error}");
        assert!(error.contains("scene.rhai:2:"), "{error}");
    }

    #[test]
    fn imports_follow_the_folder_of_the_importing_file() {
        let (_twin, outcome) = run_tool(
            &[
                (
                    "tools/build/scene.rhai",
                    "import \"lib/a\" as a;\nimport \"twin:/shared/c.rhai\" as c;\nexit(a::value() + c::value());",
                ),
                (
                    "tools/build/lib/a.rhai",
                    "import \"./b.rhai\" as b;\nfn value() { b::value() + 1 }",
                ),
                ("tools/build/lib/b.rhai", "fn value() { 10 }"),
                ("shared/c.rhai", "fn value() { 100 }"),
                ("twin.toml", "name = \"fixture\"\n"),
            ],
            &[],
        );
        assert_eq!(outcome, Ok(111));
    }

    #[test]
    fn an_import_cannot_leave_the_twin() {
        for (path, reason) in [
            ("absent", "no file"),
            ("../../outside", "`..`"),
            ("twin://other/a", "not of another"),
            ("https://example.com/a", "`lunco://`"),
            ("lunco://scripting/lib/shots", "no library in this test"),
            ("tool", "cycle"),
        ] {
            let error = outcome(&format!("import \"{path}\" as other;")).unwrap_err();
            assert!(error.contains(reason), "{path}: {error}");
            assert!(error.contains("tool.rhai:1:"), "{path}: {error}");
        }
    }

    #[test]
    fn a_tool_writes_checked_layers_below_its_twin() {
        let write = "
            let text = `#usda 1.0\n`;
            let warnings = write_text(\"sim/a.usda\", text);
            if warnings != [\"a warning\"] { throw \"no warning\"; }
            if read_text(\"sim/a.usda\") != text { throw \"other text\"; }
            if list_files(\"sim\") != [\"a.usda\"] { throw \"other files\"; }
            if file_exists(\"sim/b.usda\") { throw \"too many files\"; }
        ";
        let (twin, outcome) = run_tool(&[("tool.rhai", write)], &[]);
        assert_eq!(outcome, Ok(0));
        assert!(twin.path().join("sim/a.usda").is_file());

        let (twin, outcome) = run_tool(
            &[("tool.rhai", "write_text(\"sim/a.usda\", \"broken\");")],
            &[],
        );
        let error = outcome.unwrap_err();
        assert!(error.contains("no USD"), "{error}");
        assert!(error.contains("tool.rhai:1:"), "{error}");
        assert!(!twin.path().join("sim").exists());

        let error = self::outcome("write_text(\"../a.txt\", \"x\");").unwrap_err();
        assert!(error.contains("`..`"), "{error}");
    }

    #[test]
    fn a_tool_can_build_a_scene_of_half_a_megabyte() {
        let script = "
            let prims = [];
            for i in 0..12000 { prims.push(`def Xform \"Prim${i}\"\\n{\\n    double3 xformOp:translate = (0, 0, 0)\\n}\\n`); }
            let text = \"#usda 1.0\\n\";
            for prim in prims { text += prim; }
            if text.len < 600000 { throw `only ${text.len}`; }
            write_text(\"scene.usda\", text);
        ";
        assert_eq!(outcome(script), Ok(0));
    }
}
