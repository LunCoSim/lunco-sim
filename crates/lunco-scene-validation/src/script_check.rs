//! Checks the Rhai sources that a validated scene and its Twin name.
//!
//! A script that does not parse stops its scene at run time
//! (`scenario-source-failed`). A call to a function that does not exist parses,
//! and stops the script when the run reaches it. Pre-flight reads the same
//! files, compiles them with the parser limits of the running engine, and
//! compares their calls with the functions of that engine ([`ScriptFunctions`]),
//! so the author learns both before a run.
//!
//! Only a call whose callee is certain without running is judged. Method calls,
//! function pointers, computed import paths, imports and namespaces of the tool
//! registry, and names that the script itself tests with `is_def_fn` are not.
//!
//! The deprecated operators `**` and `**=` are warnings: they work, but their
//! last digit depends on the computer.

use crate::validate::ValidationReport;
use lunco_usd_bevy_stage::UsdRead;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Function names with the argument counts they accept.
type FunctionSet = BTreeMap<String, BTreeSet<usize>>;

/// Calls that the language itself answers, with any argument count.
const LANGUAGE_CALLS: &[&str] = &[
    "Fn",
    "call",
    "curry",
    "debug",
    "eval",
    "is_def_fn",
    "is_def_var",
    "is_shared",
    "print",
    "type_of",
];

/// The functions a script can call without defining or importing them.
#[derive(Debug, Clone, Default)]
pub struct ScriptFunctions {
    global: FunctionSet,
    modules: BTreeMap<String, FunctionSet>,
}

impl ScriptFunctions {
    /// Every function that `engine` offers: native functions, the standard
    /// packages, and its global and named modules.
    pub fn of_engine(engine: &rhai::Engine) -> Self {
        let registered = engine.collect_fn_metadata(
            None,
            |function| {
                Some((
                    function.namespace.to_string(),
                    function.metadata.name.to_string(),
                    function.metadata.num_params,
                    function.metadata.namespace.is_global_namespace(),
                ))
            },
            true,
        );
        let mut functions = Self::default();
        for (module, name, arguments, is_global) in registered {
            if module.is_empty() || is_global {
                add(&mut functions.global, &name, arguments);
            }
            if !module.is_empty() {
                add(
                    functions.modules.entry(module).or_default(),
                    &name,
                    arguments,
                );
            }
        }
        functions
    }

    /// Add a function that only some hosts of a script provide.
    pub fn with_function(mut self, name: &str, arguments: usize) -> Self {
        add(&mut self.global, name, arguments);
        self
    }
}

fn add(functions: &mut FunctionSet, name: &str, arguments: usize) {
    functions
        .entry(name.to_owned())
        .or_default()
        .insert(arguments);
}

/// Every Rhai source that a program of the stage names.
pub(crate) fn stage_scripts(view: &impl UsdRead) -> Result<Vec<String>, String> {
    let mut scripts = BTreeSet::new();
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

/// What the check of one Rhai file finds.
#[derive(Default)]
struct Findings {
    /// What a run would refuse.
    errors: Vec<String>,
    /// What runs, and should be written in another way.
    warnings: Vec<String>,
}

/// Check one Rhai file. `identifier` is the asset address of the file; its
/// relative imports start there.
fn problems(
    file: &Path,
    identifier: &str,
    twin: Option<&Path>,
    functions: &ScriptFunctions,
) -> Findings {
    let ast = match crate::validate::read_native_text_bounded(file)
        .and_then(|text| crate::validate::compile_rhai(&text))
    {
        Ok(ast) => ast,
        Err(error) => {
            return Findings {
                errors: vec![error],
                ..Findings::default()
            };
        }
    };
    Findings {
        errors: unknown_calls(&ast, functions, |path| {
            imported_functions(path, identifier, twin, functions)
        }),
        warnings: power_operators(&ast),
    }
}

/// The uses of `**` and `**=`. Rhai calculates them with the C library of the
/// computer and never looks for a registered function, so only `pow` gives the
/// same bits everywhere.
fn power_operators(ast: &rhai::AST) -> Vec<String> {
    let mut found = BTreeSet::new();
    ast.walk(&mut |path: &[rhai::ASTNode]| {
        match path.last() {
            Some(rhai::ASTNode::Stmt(rhai::Stmt::FnCall(call, position)))
            | Some(rhai::ASTNode::Expr(rhai::Expr::FnCall(call, position)))
                if call.is_operator_call() && call.name.as_str() == "**" =>
            {
                found.insert((*position, "**"));
            }
            Some(rhai::ASTNode::Stmt(rhai::Stmt::Assignment(assignment)))
                if assignment
                    .0
                    .get_op_assignment_info()
                    .is_some_and(|(.., syntax)| syntax == "**") =>
            {
                found.insert((assignment.0.position(), "**="));
            }
            _ => {}
        }
        true
    });
    found
        .into_iter()
        .map(|(position, operator)| {
            format!(
                "rhai: `{operator}` is deprecated, because its last digit depends on the \
                 computer; use `pow(x, y)` ({position})"
            )
        })
        .collect()
}

/// The functions of the module that `import path` binds in the script
/// `importer`, or `None` when they are not known without running.
fn imported_functions(
    path: &str,
    importer: &str,
    twin: Option<&Path>,
    functions: &ScriptFunctions,
) -> Option<FunctionSet> {
    // The tool registry answers a bare name before a file beside the importer.
    if !path.contains('/') {
        return functions.modules.get(path).cloned();
    }
    let identifier = lunco_assets_runtime::script_source::ScriptSources::canonical_id(
        path,
        Some(importer),
        "rhai",
    );
    let file = crate::validate::native_asset_file(&identifier, twin).ok()?;
    let text = crate::validate::read_native_text_bounded(&file).ok()?;
    let ast = crate::validate::compile_rhai(&text).ok()?;
    Some(script_functions(&ast, false))
}

/// The functions a script defines. A private one is only for its own script.
fn script_functions(ast: &rhai::AST, with_private: bool) -> FunctionSet {
    let mut functions = FunctionSet::new();
    for function in ast.iter_functions() {
        if with_private || function.access == rhai::FnAccess::Public {
            add(&mut functions, function.name, function.params.len());
        }
    }
    functions
}

/// One call by name, as written.
struct Call {
    position: rhai::Position,
    module: Option<String>,
    name: String,
    arguments: usize,
}

/// The calls of a script to functions that do not exist, in source order.
fn unknown_calls(
    ast: &rhai::AST,
    functions: &ScriptFunctions,
    imported: impl Fn(&str) -> Option<FunctionSet>,
) -> Vec<String> {
    let mut calls = Vec::new();
    // Module name to the paths imported under it; `None` is a computed path.
    let mut imports: BTreeMap<String, BTreeSet<Option<String>>> = BTreeMap::new();
    let mut tested = BTreeSet::new();
    ast.walk(&mut |path: &[rhai::ASTNode]| {
        let (call, position) = match path.last() {
            Some(rhai::ASTNode::Stmt(rhai::Stmt::Import(import, _))) => {
                let source = match &import.0 {
                    rhai::Expr::StringConstant(source, _) => Some(source.to_string()),
                    _ => None,
                };
                imports
                    .entry(import.1.name.to_string())
                    .or_default()
                    .insert(source);
                return true;
            }
            Some(rhai::ASTNode::Stmt(rhai::Stmt::FnCall(call, position)))
            | Some(rhai::ASTNode::Expr(rhai::Expr::FnCall(call, position))) => (call, *position),
            _ => return true,
        };
        if call.is_operator_call() {
            return true;
        }
        if call.name.as_str() == "is_def_fn" {
            tested.extend(call.args.iter().filter_map(|argument| match argument {
                rhai::Expr::StringConstant(name, _) => Some(name.to_string()),
                _ => None,
            }));
        }
        let module = match call.namespace.path.len() {
            0 => None,
            1 => Some(call.namespace.path[0].name.to_string()),
            // A module inside a module.
            _ => return true,
        };
        calls.push(Call {
            position,
            module,
            name: call.name.to_string(),
            arguments: call.args.len(),
        });
        true
    });
    calls.sort_by_key(|call| call.position);

    let own = script_functions(ast, true);
    let modules: BTreeMap<String, Option<FunctionSet>> = imports
        .into_iter()
        .map(|(name, sources)| {
            let mut all = FunctionSet::new();
            for source in sources {
                let Some(functions) = source.and_then(|source| imported(&source)) else {
                    return (name, None);
                };
                for (function, arguments) in functions {
                    all.entry(function).or_default().extend(arguments);
                }
            }
            (name, Some(all))
        })
        .collect();

    calls
        .into_iter()
        .filter_map(|call| {
            let candidates = match &call.module {
                None if LANGUAGE_CALLS.contains(&call.name.as_str())
                    || tested.contains(&call.name) =>
                {
                    return None;
                }
                None => vec![&own, &functions.global],
                Some(module) => vec![match modules.get(module) {
                    Some(imported) => imported.as_ref()?,
                    None => functions.modules.get(module)?,
                }],
            };
            let accepted: BTreeSet<usize> = candidates
                .into_iter()
                .filter_map(|functions| functions.get(&call.name))
                .flatten()
                .copied()
                .collect();
            if accepted.contains(&call.arguments) {
                return None;
            }
            let name = match &call.module {
                Some(module) => format!("{module}::{}", call.name),
                None => call.name.clone(),
            };
            let detail = if accepted.is_empty() {
                "no such function".to_owned()
            } else {
                let accepted: Vec<_> = accepted.iter().map(usize::to_string).collect();
                format!("the function takes {}", accepted.join(" or "))
            };
            Some(format!(
                "rhai call: `{name}` with {} argument(s): {detail} ({})",
                call.arguments, call.position
            ))
        })
        .collect()
}

/// Check the scripts of each report. One file named by several scenes is
/// checked once. What a scene's script gets wrong is an error of the scene. A
/// `.rhai` file validated by itself may be a part of a larger program, so an
/// unknown call in it is a warning.
pub(crate) fn check_reports(
    reports: &mut [&mut ValidationReport],
    twin: Option<&Path>,
    functions: &ScriptFunctions,
) {
    let mut known: BTreeMap<PathBuf, Findings> = BTreeMap::new();
    for report in reports.iter_mut() {
        for script in std::mem::take(&mut report.scripts) {
            let file = match crate::validate::native_asset_file(&script, twin) {
                Ok(file) => file,
                Err(error) => {
                    report.errors.push(format!("script {error}"));
                    continue;
                }
            };
            let found = known
                .entry(file.clone())
                .or_insert_with(|| problems(&file, &script, twin, functions));
            if report.kind == "rhai" {
                report
                    .warnings
                    .extend(found.errors.iter().chain(&found.warnings).cloned());
            } else {
                let shown = shown(&file, twin);
                let named = |finding: &String| format!("script {shown}: {finding}");
                report.errors.extend(found.errors.iter().map(named));
                report.warnings.extend(found.warnings.iter().map(named));
            }
        }
        report.ok = report.errors.is_empty();
    }
}

/// Check Twin-relative scripts that no scene names (the observers of
/// `[verification]` cases) and return what fails.
pub(crate) fn check_files(
    root: &Path,
    source_name: &str,
    relative: impl IntoIterator<Item = PathBuf>,
    functions: &ScriptFunctions,
) -> Vec<String> {
    let files: BTreeSet<_> = relative.into_iter().collect();
    files
        .into_iter()
        .flat_map(|relative| {
            let file = root.join(&relative);
            let identifier = lunco_assets_core::twin_uri(
                source_name,
                &relative.to_string_lossy().replace('\\', "/"),
            );
            let shown = shown(&file, Some(root));
            problems(&file, &identifier, Some(root), functions)
                .errors
                .into_iter()
                .map(move |error| format!("script {shown}: {error}"))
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The unknown calls of `source` on an engine with one native function, one
    /// prelude function and one tool module. `lib/shots` is an import that can
    /// be read; every other import is unknown.
    fn unknown(source: &str) -> Vec<String> {
        let mut engine = rhai::Engine::new();
        engine.register_fn("throttle", |engine: &str, value: f64| {
            engine.len() as f64 * value
        });
        let module = |engine: &rhai::Engine, source: &str| {
            let ast = engine.compile(source).unwrap();
            rhai::Module::eval_ast_as_new(rhai::Scope::new(), &ast, engine).unwrap()
        };
        let prelude = module(&engine, "fn drive_to(target) { target }");
        engine.register_global_module(prelude.into());
        let tool = module(&engine, "fn inspect(path) { path }");
        engine.register_static_module("assembly", tool.into());

        let ast = crate::validate::compile_rhai(source).unwrap();
        unknown_calls(&ast, &ScriptFunctions::of_engine(&engine), |path| {
            (path == "lib/shots").then(|| {
                let ast =
                    crate::validate::compile_rhai("fn wide(a, b) { a + b } private fn cut() { }")
                        .unwrap();
                script_functions(&ast, false)
            })
        })
    }

    #[test]
    fn calls_that_exist_are_accepted() {
        let found = unknown(
            r#"
            import "lib/shots" as shots;
            private fn local(a) { a + 1 }
            fn on_start(me, ctx) {
                let values = [1, 2, 3];
                let limit = 2;
                values.push(local(4));
                let far = values.filter(|value| value > limit && 2 in values);
                print(`${far.len()} ${type_of(me)}`);
                if !(limit != 2) { throttle("main", sqrt(4.0)); }
                drive_to(shots::wide(1, 2));
                assembly::inspect("/Rover");
            }
            "#,
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn calls_that_do_not_exist_are_reported_where_they_stand() {
        let found = unknown(
            "import \"lib/shots\" as shots;\n\
             fn local(a) { a }\n\
             fn on_start(me, ctx) {\n\
                 trottle(\"main\", 1.0);\n\
                 let x = local(1, 2) + 1;\n\
                 drive_to(shots::wide(1));\n\
                 shots::cut();\n\
                 assembly::inspekt(\"/Rover\");\n\
                 let later = || misspelled();\n\
             }\n",
        );
        for (line, expected) in [
            (4, "`trottle` with 2 argument(s): no such function"),
            (5, "`local` with 2 argument(s): the function takes 1"),
            (6, "`shots::wide` with 1 argument(s): the function takes 2"),
            (7, "`shots::cut` with 0 argument(s): no such function"),
            (
                8,
                "`assembly::inspekt` with 1 argument(s): no such function",
            ),
            (9, "`misspelled` with 0 argument(s): no such function"),
        ] {
            assert!(
                found
                    .iter()
                    .any(|error| error.contains(expected)
                        && error.contains(&format!("(line {line}, "))),
                "line {line} {expected}: {found:?}"
            );
        }
        assert_eq!(found.len(), 6, "{found:?}");
    }

    #[test]
    fn the_power_operators_are_deprecated_and_pow_is_not() {
        let ast = crate::validate::compile_rhai(
            "// 2 ** 3 in a comment\n\
             fn on_start(me, ctx) {\n\
                 let area = me.radius ** 2;\n\
                 area **= 0.5;\n\
                 area *= pow(me.radius, 2) * 3;\n\
                 print(\"a ** b\");\n\
             }\n",
        )
        .unwrap();
        let found = power_operators(&ast);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].contains("`**` is deprecated") && found[0].contains("(line 3, "));
        assert!(found[1].contains("`**=` is deprecated") && found[1].contains("(line 4, "));
    }

    #[test]
    fn a_callee_known_only_at_run_time_is_not_judged() {
        let found = unknown(
            r#"
            import "assembly_edit" as edit;
            fn on_start(me, ctx) {
                let path = "lib/" + me;
                import path as chosen;
                chosen::anything(1);
                edit::anything(1);
                twin_tool::anything(1);
                me.anything(1);
                let action = Fn("anything");
                action.call(1);
                call(action, 1);
                if is_def_fn("mission", 2) { mission(me, ctx); }
            }
            "#,
        );
        assert!(found.is_empty(), "{found:?}");
    }
}
