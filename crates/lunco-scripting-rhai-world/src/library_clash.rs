//! Warns when a program and a library it uses define the same function and both
//! call it.
//!
//! Rhai remembers which function a name means for the whole evaluation, over the
//! border between a program and a library. Once one side has called `place(x)`
//! twice, the other side's `place(x)` runs the same function, whoever defines
//! it. The result is wrong without an error, so the load names both files.

use lunco_tools::ToolRegistry;
use rhai::{AST, ASTNode, Expr, Stmt};
use std::collections::BTreeSet;

/// Functions by name and argument count.
pub(crate) type Signatures = BTreeSet<(String, usize)>;

/// The functions that `ast` both defines and calls without a namespace.
pub(crate) fn self_called(ast: &AST) -> Signatures {
    let defined: Signatures = ast
        .iter_functions()
        .map(|function| (function.name.to_owned(), function.params.len()))
        .collect();
    let mut called = Signatures::new();
    ast.walk(&mut |path: &[ASTNode]| {
        if let Some(
            ASTNode::Stmt(Stmt::FnCall(call, _))
            | ASTNode::Expr(Expr::FnCall(call, _) | Expr::MethodCall(call, _)),
        ) = path.last()
        {
            let signature = (call.name.to_string(), call.args.len());
            if call.namespace.path.is_empty() && defined.contains(&signature) {
                called.insert(signature);
            }
        }
        true
    });
    called
}

/// The tools that `source` may reach, directly or through another tool, with
/// their sources. Tools are named by `tool::` or by `import "tool"`.
fn reached_tools(source: &str, tools: &ToolRegistry) -> Vec<(String, String)> {
    let names = tools.names();
    let mut found: Vec<(String, String)> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut pending = vec![source.to_owned()];
    while let Some(text) = pending.pop() {
        for name in &names {
            if seen.contains(name) || !names_tool(&text, name) {
                continue;
            }
            seen.insert(name.clone());
            if let Some(source) = tools.source(name) {
                pending.push(source.clone());
                found.push((name.clone(), source));
            }
        }
    }
    found.sort();
    found
}

fn names_tool(text: &str, name: &str) -> bool {
    text.contains(&format!("\"{name}\""))
        || text.match_indices(&format!("{name}::")).any(|(at, _)| {
            !text[..at].ends_with(|before: char| before.is_alphanumeric() || before == '_')
        })
}

/// One message for each library of `program` that clashes with it. `own` is
/// [`self_called`] of the program; `modules` are its imported files.
pub(crate) fn clashes<'a>(
    program: &str,
    own: &Signatures,
    source: &str,
    prelude: &AST,
    modules: impl IntoIterator<Item = (&'a str, &'a AST)>,
    tools: &ToolRegistry,
    compile: impl Fn(&str) -> Option<AST>,
) -> Vec<String> {
    if own.is_empty() {
        return Vec::new();
    }
    let mut messages = Vec::new();
    let mut check = |library: &str, ast: &AST| {
        let shared: Vec<String> = self_called(ast)
            .intersection(own)
            .map(|(name, arguments)| format!("`{name}` with {arguments} argument(s)"))
            .collect();
        if !shared.is_empty() {
            messages.push(format!(
                "{program} and {library} both define and call {}; one of them may run the function of the other. Rename it in one of the two",
                shared.join(", ")
            ));
        }
    };
    check("the prelude", prelude);
    let mut imported = BTreeSet::new();
    for (id, ast) in modules {
        imported.insert(
            id.trim_end_matches(".rhai")
                .rsplit('/')
                .next()
                .unwrap_or(id),
        );
        check(id, ast);
    }
    for (name, text) in reached_tools(source, tools) {
        if imported.contains(name.as_str()) {
            continue;
        }
        // Compile only a tool that mentions one of the names as a function.
        if own
            .iter()
            .any(|(function, _)| text.contains(&format!("fn {function}(")))
            && let Some(ast) = compile(&text)
        {
            check(&format!("tool `{name}`"), &ast);
        }
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(program: &str, library: &str) -> Vec<String> {
        let engine = rhai::Engine::new();
        let program_ast = engine.compile(program).unwrap();
        let library = engine.compile(library).unwrap();
        clashes(
            "twin://t/main.rhai",
            &self_called(&program_ast),
            program,
            &AST::empty(),
            [("twin://t/lib.rhai", &library)],
            &ToolRegistry::default(),
            |_| None,
        )
    }

    #[test]
    fn names_both_files_when_both_sides_call_their_own_function() {
        let library = "fn place(x) { x } fn all(x) { place(x) }";
        let clash = found(
            "fn place(x) { x + 1 } fn on_tick(me) { place(me); }",
            library,
        );
        assert_eq!(clash.len(), 1, "{clash:?}");
        for part in ["twin://t/main.rhai", "twin://t/lib.rhai", "`place` with 1"] {
            assert!(clash[0].contains(part), "{clash:?}");
        }
        // Another argument count, a function only one side calls, and a call
        // into the library are no clash.
        for program in [
            "fn place(x, y) { x } fn on_tick(me) { place(me, 1); }",
            "fn place(x) { x + 1 } fn on_tick(me) { }",
            "fn on_tick(me) { lib::place(me); }",
        ] {
            assert!(found(program, library).is_empty(), "{program}");
        }
    }

    #[test]
    fn a_tool_is_reached_by_namespace_or_import_only() {
        assert!(names_tool("let x = eden::place(1);", "eden"));
        assert!(names_tool("import \"eden\" as e;", "eden"));
        assert!(!names_tool("let x = old_eden::place(1);", "eden"));
    }
}
