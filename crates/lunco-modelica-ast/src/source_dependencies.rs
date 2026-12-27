//! Source-root facts projected from parsed Modelica names.

use std::collections::BTreeSet;
use std::ops::ControlFlow;

use crate::ModelicaDefinitionExt;
use rumoca_ir_ast::{
    ClassDef, ComponentReference, Expression, ExpressionContext, FunctionCallContext, Import, Name,
    StoredDefinition, Visitor, walk_class_def_default,
};

/// External source roots referenced by one parsed source file: by its imports,
/// base classes, component types and dotted function calls.
///
/// Rumoca owns full name resolution. This source-level inventory only decides
/// which registered roots to admit before the compile session resolves those
/// names. Local declarations and import aliases are interpreted from the AST.
/// The sorted result depends only on `definition`, never on registry or scene
/// state, so cold and warm loads request the same roots.
pub fn required_source_roots(definition: &StoredDefinition) -> BTreeSet<String> {
    let class_paths = definition.class_paths();
    let local_classes = class_paths.iter().cloned().collect::<BTreeSet<_>>();
    let within = definition
        .within
        .as_ref()
        .map(name_parts)
        .unwrap_or_default();
    let mut roots = BTreeSet::new();
    for class_path in class_paths {
        let path = crate::modelica_path_parts(&class_path);
        let classes = (within.len() + 1..=path.len())
            .rev()
            .filter_map(|length| definition.class_by_path(&path[..length].join(".")))
            .collect::<Vec<_>>();
        let Some(class) = classes.first().copied() else {
            continue;
        };
        let scope = LexicalScope {
            path,
            classes,
            within: &within,
            local_classes: &local_classes,
        };
        collect_class_references(class, &scope, &mut roots);
    }
    roots
}

/// Where the names of one class are looked up, as far as its file shows.
struct LexicalScope<'a> {
    /// Qualified path of the class.
    path: Vec<String>,
    /// The class, then the classes of the file that enclose it, outwards.
    classes: Vec<&'a ClassDef>,
    /// Segments of the file's `within` clause.
    within: &'a [String],
    /// Qualified paths of all classes in the file.
    local_classes: &'a BTreeSet<String>,
}

impl LexicalScope<'_> {
    fn imports(&self, name: &str) -> bool {
        self.classes
            .iter()
            .flat_map(|class| &class.imports)
            .any(|import| match import {
                Import::Qualified { path, .. } => path
                    .name
                    .last()
                    .is_some_and(|token| token.text.as_ref() == name),
                Import::Renamed { alias, .. } => alias.text.as_ref() == name,
                Import::Selective { names, .. } => {
                    names.iter().any(|token| token.text.as_ref() == name)
                }
                Import::Unqualified { .. } => false,
            })
    }

    fn has_component(&self, name: &str) -> bool {
        self.classes
            .iter()
            .any(|class| class.components.contains_key(name))
    }

    /// Whether names can also come from another file: an enclosing package, a
    /// base class or an `import A.*`.
    fn sees_other_files(&self) -> bool {
        !self.within.is_empty()
            || self.classes.iter().any(|class| {
                !class.extends.is_empty()
                    || class
                        .imports
                        .iter()
                        .any(|import| matches!(import, Import::Unqualified { .. }))
            })
    }

    /// Whether the target of a dotted call names an external source root.
    ///
    /// A name this file does not declare is a top-level package, unless
    /// another file can declare it. Then a target of two segments is taken as
    /// the short relative form, such as `Medium.density` or `Frames.resolve2`,
    /// and only a longer one as a path from a top-level package.
    fn calls_external_root(&self, target: &[String]) -> bool {
        let Some(root) = target.first() else {
            return false;
        };
        if rumoca_core::BUILTIN_VARIABLES.contains(&root.as_str())
            || self.has_component(root)
            || self.imports(root)
            || self.within.iter().skip(1).any(|segment| segment == root)
        {
            return false;
        }
        target.len() > 2 || self.within.first() == Some(root) || !self.sees_other_files()
    }
}

fn collect_class_references(
    class: &ClassDef,
    scope: &LexicalScope<'_>,
    roots: &mut BTreeSet<String>,
) {
    for import in &class.imports {
        let (path, global_scope) = match import {
            Import::Qualified {
                path, global_scope, ..
            }
            | Import::Renamed {
                path, global_scope, ..
            }
            | Import::Unqualified {
                path, global_scope, ..
            }
            | Import::Selective {
                path, global_scope, ..
            } => (name_parts(path), *global_scope),
        };
        add_root(
            &path,
            &scope.path,
            global_scope,
            true,
            scope.local_classes,
            roots,
        );
    }

    for extended in &class.extends {
        add_reference(&extended.base_name, scope, roots);
    }
    for component in class.components.values() {
        add_reference(&component.type_name, scope, roots);
        if let Some(constraint) = &component.constrainedby {
            add_reference(constraint, scope, roots);
        }
    }
    if let Some(constraint) = &class.constrainedby {
        add_reference(constraint, scope, roots);
    }

    // The collector never stops the walk.
    let _ = walk_class_def_default(&mut CallCollector { scope, roots }, class);
}

/// Adds the roots of the functions one class calls in its declarations,
/// equations and algorithms.
struct CallCollector<'a> {
    scope: &'a LexicalScope<'a>,
    roots: &'a mut BTreeSet<String>,
}

impl Visitor for CallCollector<'_> {
    /// A nested class has its own entry in the class inventory and its own scope.
    fn visit_class_def(&mut self, _class: &ClassDef) -> ControlFlow<()> {
        ControlFlow::Continue(())
    }

    /// An annotation is not translated, so it needs no library.
    fn visit_expression_ctx(
        &mut self,
        expr: &Expression,
        ctx: ExpressionContext,
    ) -> ControlFlow<()> {
        match ctx {
            ExpressionContext::ComponentAnnotation
            | ExpressionContext::ClassAnnotation
            | ExpressionContext::ExtendAnnotation
            | ExpressionContext::ExternalAnnotation => ControlFlow::Continue(()),
            _ => self.visit_expression(expr),
        }
    }

    fn enter_expr_function_call(
        &mut self,
        target: &ComponentReference,
        _args: &[Expression],
        _ctx: FunctionCallContext,
    ) -> ControlFlow<()> {
        let path = target
            .parts
            .iter()
            .map(|part| part.ident.text.to_string())
            .collect::<Vec<_>>();
        // `local` marks a leading dot, which starts the lookup at the top level.
        if target.local || self.scope.calls_external_root(&path) {
            add_root(
                &path,
                &self.scope.path,
                target.local,
                false,
                self.scope.local_classes,
                self.roots,
            );
        }
        ControlFlow::Continue(())
    }
}

fn add_reference(name: &Name, scope: &LexicalScope<'_>, roots: &mut BTreeSet<String>) {
    let path = name_parts(name);
    if path.len() < 2 || scope.imports(&path[0]) {
        return;
    }
    add_root(&path, &scope.path, false, false, scope.local_classes, roots);
}

fn add_root(
    path: &[String],
    scope: &[String],
    global_scope: bool,
    include_unqualified: bool,
    local_classes: &BTreeSet<String>,
    roots: &mut BTreeSet<String>,
) {
    if path.is_empty() || (!include_unqualified && path.len() < 2) {
        return;
    }
    let root = &path[0];
    if rumoca_core::is_builtin_type(root)
        || resolves_locally(path, scope, global_scope, local_classes)
    {
        return;
    }
    roots.insert(root.clone());
}

fn resolves_locally(
    path: &[String],
    scope: &[String],
    global_scope: bool,
    local_classes: &BTreeSet<String>,
) -> bool {
    let first_scope = if global_scope { 0 } else { scope.len() };
    (0..=first_scope).rev().any(|length| {
        let mut candidate = scope[..length].to_vec();
        candidate.extend_from_slice(path);
        if local_classes.contains(&candidate.join(".")) {
            return true;
        }

        // A local package or class owns its qualified descendants even when
        // the referenced leaf is declared in another file of that source set.
        // A merely matching parent scope does not own arbitrary new children.
        let mut local_root = scope[..length].to_vec();
        local_root.push(path[0].clone());
        local_classes.contains(&local_root.join("."))
    })
}

fn name_parts(name: &Name) -> Vec<String> {
    name.name
        .iter()
        .map(|token| token.text.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::required_source_roots;

    fn roots(source: &str) -> BTreeSet<String> {
        let definition = rumoca_phase_parse::parse_to_ast(source, "roots.mo").unwrap();
        required_source_roots(&definition)
    }

    #[test]
    fn external_imports_and_types_select_their_root_namespaces() {
        assert_eq!(
            roots(concat!(
                "within RunSpace; package P model M ",
                "import Units = Library.Units; ",
                "SampleLibrary.Blocks.Interfaces.RealInput x; ",
                "Units.Temperature t; ",
                "extends LunCo.Controls.Base; ",
                "end M; end P;"
            )),
            BTreeSet::from([
                "Library".to_owned(),
                "LunCo".to_owned(),
                "SampleLibrary".to_owned(),
            ])
        );
    }

    #[test]
    fn top_level_model_keeps_external_component_type_root() {
        assert_eq!(
            roots(concat!(
                "model RoadsterVehicle ",
                "LunCo.Mobility.RoverAckermannDrivetrain steering; ",
                "end RoadsterVehicle;"
            )),
            BTreeSet::from(["LunCo".to_owned()])
        );
    }

    #[test]
    fn local_and_quoted_names_do_not_select_external_roots() {
        assert!(
            roots(concat!(
                "within RunSpace; package P type 'A.B' = Real; ",
                "model M P.'A.B' x; P.Missing y; end M; end P;"
            ))
            .is_empty()
        );
        assert!(roots("model M Real x; end M;").is_empty());
    }

    #[test]
    fn import_forms_keep_external_namespace_roots() {
        assert_eq!(
            roots(concat!(
                "model M import Bare; import A.B.*; ",
                "import C.D.{T,U}; import .Global.T; ",
                "Missing.Type x; end M;"
            )),
            BTreeSet::from(["A", "Bare", "C", "Global", "Missing"].map(str::to_owned))
        );
    }

    #[test]
    fn a_dotted_function_call_selects_its_root_namespace() {
        for source in [
            "model M Real y; equation y = Library.Math.half(1.0); end M;",
            "model M Real y; initial equation y = 2*Library.Math.half(1.0); end M;",
            "model M Real y; algorithm y := if time > 1 then Library.Math.half(1.0) else 0; end M;",
            "model M parameter Real y = max(0, Library.half(1.0)); end M;",
            "model M Real y(start = Library.half(1.0)); end M;",
            "model M equation Library.Math.check(time); end M;",
            "model M Real y; equation y = .Library.half(1.0); end M;",
        ] {
            assert_eq!(
                roots(source),
                BTreeSet::from(["Library".to_owned()]),
                "{source}"
            );
        }
    }

    #[test]
    fn a_library_member_that_only_calls_its_library_selects_it() {
        assert_eq!(
            roots(concat!(
                "within Library.Process; model Sensor Real y; ",
                "algorithm y := Library.Process.whole(1.5); end Sensor;"
            )),
            BTreeSet::from(["Library".to_owned()])
        );
    }

    #[test]
    fn local_and_builtin_call_targets_do_not_select_external_roots() {
        for source in [
            // A member of a component, read and called.
            "model M Part b; Real y; equation y = b.out + b.f(1.0); end M;",
            // Builtins, plain and in the connection-graph namespace.
            "model M Real y = sin(1.0); equation Connections.root(y); end M;",
            // A package inside the calling class.
            concat!(
                "model M package F function f input Real x; output Real y; ",
                "algorithm y := x; end f; end F; Real y = F.f(1.0); end M;"
            ),
            // Short names a base class or an enclosing package can declare.
            "model M extends Base; Real y = Medium.density(1.0); end M;",
            "within Library.Parts; model M Real y = Frames.resolve(1.0); end M;",
            "within Library.Parts; model M Real y = Parts.Frames.resolve(1.0); end M;",
        ] {
            assert!(roots(source).is_empty(), "{source}: {:?}", roots(source));
        }
    }

    #[test]
    fn an_import_alias_stands_for_its_target_in_every_nested_class() {
        assert_eq!(
            roots("model M import F = Library.Functions; Real y = F.half(1.0); end M;"),
            BTreeSet::from(["Library".to_owned()])
        );
        assert_eq!(
            roots(concat!(
                "package P import F = Library.Functions; ",
                "model M F.Kind kind; Real y = F.half(1.0); end M; end P;"
            )),
            BTreeSet::from(["Library".to_owned()])
        );
    }

    #[test]
    fn a_full_path_selects_its_root_beside_a_base_class() {
        assert_eq!(
            roots("model M extends Base; Real y = Library.Math.half(1.0); end M;"),
            BTreeSet::from(["Library".to_owned()])
        );
    }

    #[test]
    fn recovered_package_model_keeps_external_base_namespace() {
        let source = concat!(
            "within LunCo.Propulsion;\n",
            "model RCSJet\n",
            "  extends LunCo.Icons.RCSJet;\n",
            "  parameter Real exit_mach = supersonicExitMach(10.0, 1.2);\n",
            "end RCSJet;\n",
        );
        let syntax = rumoca_phase_parse::parse_to_syntax(source, "RCSJet.mo");
        assert!(
            !syntax.has_errors(),
            "valid package source produced parser diagnostics: {:?}",
            syntax.parse_error()
        );

        assert_eq!(
            required_source_roots(syntax.best_effort()),
            BTreeSet::from(["LunCo".to_owned()])
        );
    }
}
