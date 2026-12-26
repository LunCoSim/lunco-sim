//! LunCo projections over Rumoca's public parsed-source queries.
//!
//! Rumoca owns parsing, class identity, lexical type candidates, and inherited
//! member selection. This module combines those public results with the source
//! AST facts LunCo's authoring and diagram consumers need.

use std::collections::{HashMap, HashSet};

use rumoca_compile::Session;
use rumoca_ir_ast::{ClassDef, Component, StoredDefinition};

use crate::{Causality, ClassType, ModelicaDefinitionExt, PredefinedComponentType};

/// Parses exact source text through Rumoca and returns its AST and expanded
/// text together, preserving the source coordinates authored consumers read.
#[derive(Default)]
pub struct SourceFileParser {
    session: Session,
}

/// LunCo's serializable source facts paired with Rumoca's source-bearing
/// parsed document for compiler-session admission.
#[derive(Debug, Clone)]
pub struct ParsedSourceFile {
    pub snapshot: crate::resource_uri::SourceFileSnapshot,
    pub rumoca_document: rumoca_compile::compile::ParsedSourceDocument,
}

impl SourceFileParser {
    pub fn parse(
        &mut self,
        source_uri: impl Into<String>,
        source: impl Into<String>,
    ) -> Result<crate::resource_uri::SourceFileSnapshot, String> {
        self.parse_with_document(source_uri, source)
            .map(|parsed| parsed.snapshot)
    }

    /// Parse once through Rumoca and retain its source text alongside the
    /// serializable LunCo snapshot used by asset and authoring consumers.
    pub fn parse_with_document(
        &mut self,
        source_uri: impl Into<String>,
        source: impl Into<String>,
    ) -> Result<ParsedSourceFile, String> {
        let source_uri = source_uri.into();
        let source = source.into();
        let rumoca_document =
            rumoca_compile::compile::ParsedSourceDocument::parse(source_uri.clone(), source)
                .map_err(|error| format!("could not parse {source_uri}: {error}"))?;
        self.session
            .add_in_memory_parsed_batch(vec![rumoca_document.clone()]);
        let result = (|| {
            let definition = self
                .session
                .parsed_file_query(&source_uri)
                .cloned()
                .ok_or_else(|| format!("Rumoca did not retain parsed source `{source_uri}`"))?;
            let expanded = self
                .session
                .document_source_text(&source_uri)
                .ok_or_else(|| format!("Rumoca did not retain source text `{source_uri}`"))?;
            Ok(ParsedSourceFile {
                snapshot: crate::resource_uri::SourceFileSnapshot::new(
                    source_uri.clone(),
                    expanded.to_string(),
                    definition,
                ),
                rumoca_document: rumoca_document.clone(),
            })
        })();
        self.session.remove_document(&source_uri);
        result
    }
}

/// A component declaration projected for LunCo's authoring and diagram views.
#[derive(Debug, Clone)]
pub struct ResolvedComponentDeclaration {
    pub declaring_class: String,
    pub type_name: String,
    pub component: Component,
    pub effective_causality: Causality,
    pub scalar_type: Option<PredefinedComponentType>,
    pub has_type_dimensions: bool,
}

/// Type facts assembled from Rumoca's scoped type candidates and source AST.
#[derive(Debug, Clone)]
pub struct ResolvedTypePrefixes {
    pub qualified_type_name: String,
    pub causality: Causality,
    pub scalar_type: Option<PredefinedComponentType>,
    pub has_dimensions: bool,
}

/// Source declaration facts for one dotted component reference.
#[derive(Debug, Clone)]
pub struct ResolvedComponentReference {
    pub declaration: ResolvedComponentDeclaration,
    pub effective_variability: rumoca_core::Variability,
    pub is_indexed: bool,
    pub is_protected: bool,
    pub is_final: bool,
}

/// Retrieve a class from the exact documents admitted to a Rumoca session.
pub fn class_definition(session: &mut Session, class_name: &str) -> Option<ClassDef> {
    class_definition_ref(session, class_name).cloned()
}

fn class_definition_ref<'a>(session: &'a mut Session, class_name: &str) -> Option<&'a ClassDef> {
    let target = resolve_class_name(session, class_name)?;
    let uri = declaring_uri(session, &target)?;
    declared_class(session.get_document(&uri)?.parsed()?, &target)
}

/// Resolve a class name to its declared identity. A class declared under the
/// exact name owns it; otherwise an unqualified name must be a unique suffix in
/// Rumoca's session index.
pub fn resolve_class_name(session: &mut Session, class_name: &str) -> Option<String> {
    if session.class_declaration_uri_query(class_name).is_some() {
        return Some(class_name.to_owned());
    }
    session.class_lookup_query(class_name)
}

/// Document that declares exactly `target`, including its `within` prefix.
pub fn declaring_uri(session: &mut Session, target: &str) -> Option<String> {
    session
        .class_declaration_uri_query(target)
        .map(str::to_owned)
}

fn declared_class<'a>(definition: &'a StoredDefinition, target: &str) -> Option<&'a ClassDef> {
    if let Some(within) = definition.within.as_ref().map(ToString::to_string)
        && !within.is_empty()
        && !target
            .strip_prefix(within.as_str())
            .is_some_and(|relative| relative.starts_with('.'))
    {
        return None;
    }
    definition.class_by_path(target)
}

/// Project Rumoca's inherited member selection into the source facts consumed
/// by LunCo. Unresolved types and cyclic aliases reject the complete projection.
pub fn component_declarations(
    session: &mut Session,
    class_name: &str,
) -> Option<Vec<ResolvedComponentDeclaration>> {
    component_declarations_inner(session, class_name, &mut HashSet::new())
}

fn component_declarations_inner(
    session: &mut Session,
    class_name: &str,
    visiting: &mut HashSet<String>,
) -> Option<Vec<ResolvedComponentDeclaration>> {
    let Some(target) = session.class_lookup_query(class_name) else {
        return top_level_component_declarations(session, class_name, visiting);
    };
    // Rumoca's member query omits the members of a base it cannot resolve, so
    // an unresolved `extends` would otherwise read as a complete interface.
    if !bases_resolve(session, &target, &mut HashSet::new()) {
        return None;
    }
    let members = session.class_component_members_query(&target);
    let mut declarations = Vec::with_capacity(members.len());
    // Inherited members share a few declaring classes; locate each document once.
    let mut declaring_uris = HashMap::<String, String>::new();
    for (name, _) in members {
        let (declaring_class, _) = session.class_component_member_info_query(&target, &name)?;
        let uri = match declaring_uris.get(&declaring_class) {
            Some(uri) => uri.clone(),
            None => {
                let uri = declaring_uri(session, &declaring_class)?;
                declaring_uris.insert(declaring_class.clone(), uri.clone());
                uri
            }
        };
        let component = declared_class(session.get_document(&uri)?.parsed()?, &declaring_class)?
            .components
            .get(&name)?
            .clone();
        declarations.push(project_component(session, declaring_class, component)?);
    }
    Some(declarations)
}

/// Whether every `extends` base of `class_name`, transitively, resolves in its
/// declaring scope or is a predefined type. A cycle is unresolved.
fn bases_resolve(session: &mut Session, class_name: &str, visiting: &mut HashSet<String>) -> bool {
    if !visiting.insert(class_name.to_owned()) {
        return false;
    }
    let Some(class) = class_definition(session, class_name) else {
        return false;
    };
    let resolved = class.extends.iter().all(|extend| {
        let base = extend.base_name.to_string();
        // A short class such as `connector Demand = input Real` extends a
        // predefined type, which is not a session class.
        rumoca_core::is_builtin_type(&base)
            || resolve_class_in_scope(session, class_name, &base)
                .is_some_and(|base| bases_resolve(session, &base, visiting))
    });
    visiting.remove(class_name);
    resolved
}

/// Members of a top-level class whose short name is also declared inside a
/// package. Rumoca's name-keyed member queries cannot address that class, so
/// its own declarations are joined to the members selected for each base.
fn top_level_component_declarations(
    session: &mut Session,
    class_name: &str,
    visiting: &mut HashSet<String>,
) -> Option<Vec<ResolvedComponentDeclaration>> {
    let class = class_definition(session, class_name)?;
    if !visiting.insert(class_name.to_owned()) {
        return None;
    }
    let mut declarations = Vec::<ResolvedComponentDeclaration>::new();
    for extend in &class.extends {
        let base = resolve_class_in_scope(session, class_name, &extend.base_name.to_string())?;
        for member in component_declarations_inner(session, &base, visiting)? {
            declarations.retain(|known| known.component.name != member.component.name);
            declarations.push(member);
        }
        declarations.retain(|member| !extend.break_names.contains(&member.component.name));
    }
    for component in class.components.values() {
        declarations.retain(|known| known.component.name != component.name);
        declarations.push(project_component(
            session,
            class_name.to_owned(),
            component.clone(),
        )?);
    }
    visiting.remove(class_name);
    Some(declarations)
}

fn component_declaration(
    session: &mut Session,
    class_name: &str,
    name: &str,
) -> Option<ResolvedComponentDeclaration> {
    if session.class_lookup_query(class_name).is_none() {
        return component_declarations(session, class_name)?
            .into_iter()
            .find(|member| member.component.name == name);
    }
    let (declaring_class, _) = session.class_component_member_info_query(class_name, name)?;
    let class = class_definition_ref(session, &declaring_class)?;
    let component = class.components.get(name)?.clone();
    project_component(session, declaring_class, component)
}

fn project_component(
    session: &mut Session,
    declaring_class: String,
    component: Component,
) -> Option<ResolvedComponentDeclaration> {
    let prefixes =
        resolve_type_prefixes(session, &declaring_class, &component.type_name.to_string())?;
    let effective_causality = if matches!(component.causality, Causality::Empty) {
        prefixes.causality
    } else {
        component.causality.clone()
    };
    Some(ResolvedComponentDeclaration {
        declaring_class,
        type_name: prefixes.qualified_type_name,
        component,
        effective_causality,
        scalar_type: prefixes.scalar_type,
        has_type_dimensions: prefixes.has_dimensions,
    })
}

/// Resolve one authored component reference by composing Rumoca's class
/// identity, inherited-member and scoped-type queries.
pub fn component_reference(
    session: &mut Session,
    class_name: &str,
    reference: &str,
) -> Option<ResolvedComponentReference> {
    let mut current_class = resolve_class_name(session, class_name)?;
    let mut inherited_variability = None;
    let mut is_indexed = false;
    let mut is_protected = false;
    let mut is_final = false;
    let mut resolved = None;

    for segment in crate::modelica_path_parts(reference) {
        let component_name = match rumoca_core::parse_scalar_name(&segment) {
            Some(scalar) => {
                is_indexed = true;
                scalar.base.to_owned()
            }
            None => segment,
        };
        let declaration = component_declaration(session, &current_class, &component_name)?;
        let component = &declaration.component;
        let variability = if matches!(component.variability, rumoca_core::Variability::Empty) {
            inherited_variability
                .clone()
                .unwrap_or_else(|| component.variability.clone())
        } else {
            component.variability.clone()
        };
        is_protected |= component.is_protected;
        is_final |= component.is_final;
        inherited_variability = Some(variability);
        current_class = declaration.type_name.clone();
        resolved = Some(declaration);
    }

    Some(ResolvedComponentReference {
        declaration: resolved?,
        effective_variability: inherited_variability?,
        is_indexed,
        is_protected,
        is_final,
    })
}

/// Resolve a type spelling in its declaring class and follow primitive aliases.
pub fn resolve_type_prefixes(
    session: &mut Session,
    scope: &str,
    raw_name: &str,
) -> Option<ResolvedTypePrefixes> {
    resolve_type_prefixes_inner(session, scope, raw_name, &mut HashSet::new())
}

fn resolve_type_prefixes_inner(
    session: &mut Session,
    scope: &str,
    raw_name: &str,
    visiting: &mut HashSet<String>,
) -> Option<ResolvedTypePrefixes> {
    if rumoca_core::is_builtin_type(raw_name) {
        return Some(ResolvedTypePrefixes {
            qualified_type_name: raw_name.to_owned(),
            causality: Causality::Empty,
            scalar_type: PredefinedComponentType::from_name(raw_name),
            has_dimensions: false,
        });
    }

    let (uri, qualified) = match lexical_class(session, scope, raw_name) {
        Some(found) => found,
        None => {
            let qualified = resolve_class_name(session, raw_name)?;
            (declaring_uri(session, &qualified)?, qualified)
        }
    };
    if !visiting.insert(qualified.clone()) {
        return None;
    }

    let class = declared_class(session.get_document(&uri)?.parsed()?, &qualified)?.clone();
    let primitive_alias = class.components.is_empty()
        && matches!(
            class.class_type,
            ClassType::Type | ClassType::Connector | ClassType::Class
        );
    let mut result = ResolvedTypePrefixes {
        qualified_type_name: qualified.clone(),
        causality: class.causality.clone(),
        scalar_type: None,
        has_dimensions: !class.array_subscripts.is_empty(),
    };

    for base in &class.extends {
        let inherited = resolve_type_prefixes_inner(
            session,
            &qualified,
            &base.base_name.to_string(),
            visiting,
        )?;
        result.has_dimensions |= inherited.has_dimensions;
        if primitive_alias {
            if result.scalar_type.is_some()
                && inherited.scalar_type.is_some()
                && result.scalar_type != inherited.scalar_type
            {
                return None;
            }
            result.scalar_type = result.scalar_type.or(inherited.scalar_type);
        }
        if matches!(result.causality, Causality::Empty) {
            result.causality = inherited.causality;
        } else if !matches!(inherited.causality, Causality::Empty)
            && std::mem::discriminant(&result.causality)
                != std::mem::discriminant(&inherited.causality)
        {
            return None;
        }
    }
    visiting.remove(&qualified);
    Some(result)
}

/// Resolve a class reference from the lexical scope of `scope`. A name without a
/// lexical declaration may still be a unique suffix in the session index.
pub fn resolve_class_in_scope(
    session: &mut Session,
    scope: &str,
    raw_name: &str,
) -> Option<String> {
    lexical_class(session, scope, raw_name)
        .map(|(_, qualified)| qualified)
        .or_else(|| resolve_class_name(session, raw_name))
}

/// Find the document and identity a reference names by Modelica lexical scope:
/// each enclosing class or package contributes its declarations, then its
/// imports, and the global name comes last. Rumoca's candidate query reads the
/// imports of one class only, while a package's imports also apply to members
/// stored in separate `within` files.
pub(crate) fn lexical_class(
    session: &mut Session,
    scope: &str,
    raw_name: &str,
) -> Option<(String, String)> {
    if let Some(global) = raw_name.strip_prefix('.') {
        return declaring_uri(session, global).map(|uri| (uri, global.to_owned()));
    }
    let scopes: Vec<&str> =
        std::iter::successors((!scope.is_empty()).then_some(scope), |enclosing| {
            crate::modelica_parent_path(enclosing)
        })
        .collect();
    let declared: Vec<String> = scopes
        .iter()
        .map(|enclosing| format!("{enclosing}.{raw_name}"))
        .collect();
    for (enclosing, candidate) in scopes.iter().zip(&declared) {
        if let Some(uri) = declaring_uri(session, candidate) {
            return Some((uri, candidate.clone()));
        }
        let candidates = if crate::modelica_split_last(enclosing).is_some()
            || session.class_lookup_query(enclosing).is_some()
        {
            session.class_type_resolution_candidates_in_class_query(enclosing, raw_name)
        } else if let Some(uri) = declaring_uri(session, enclosing) {
            session.class_type_resolution_candidates_query(&uri, enclosing, raw_name)
        } else {
            continue;
        };
        for imported in candidates {
            if imported == raw_name || declared.contains(&imported) {
                continue;
            }
            if let Some(uri) = declaring_uri(session, &imported) {
                return Some((uri, imported));
            }
        }
    }
    declaring_uri(session, raw_name).map(|uri| (uri, raw_name.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::{component_declarations, resolve_type_prefixes};
    use rumoca_compile::Session;

    #[test]
    fn session_projection_resolves_inherited_members_and_type_aliases() {
        let mut session = Session::default();
        session
            .add_document(
                "fixture.mo",
                "package P type Flag = Boolean; connector InputFlag = input Flag; model Base InputFlag enabled; end Base; model Root extends Base; end Root; end P;",
            )
            .expect("fixture admission");

        let members = component_declarations(&mut session, "P.Root").expect("resolved members");
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].declaring_class, "P.Base");
        assert_eq!(members[0].type_name, "P.InputFlag");
        assert!(matches!(
            members[0].effective_causality,
            rumoca_core::Causality::Input(_)
        ));
        assert_eq!(
            members[0].scalar_type,
            Some(rumoca_core::PredefinedComponentType::Boolean)
        );
    }

    #[test]
    fn type_projection_rejects_alias_cycles() {
        let mut session = Session::default();
        session
            .add_document(
                "cycle.mo",
                "package P type A = B; type B = A; model Root A value; end Root; end P;",
            )
            .expect("fixture admission");
        assert!(resolve_type_prefixes(&mut session, "P.Root", "A").is_none());
    }

    #[test]
    fn source_set_projection_resolves_sibling_types_in_their_within_package() {
        use rumoca_compile::compile::{ParsedSourceDocument, SourceRootKind};

        let mut session = Session::default();
        let documents = [
            (
                "file:///twin/models/FactoryEquipment/package.mo",
                "within; package FactoryEquipment end FactoryEquipment;",
            ),
            (
                "file:///twin/models/FactoryEquipment/Identified.mo",
                "within FactoryEquipment; partial model Identified parameter String assetId=\"\"; end Identified;",
            ),
            (
                "file:///twin/models/FactoryEquipment/LotOut.mo",
                "within FactoryEquipment; connector LotOut Real lotKg; end LotOut;",
            ),
            (
                "file:///twin/models/FactoryEquipment/Feed.mo",
                "within FactoryEquipment; model Feed extends Identified; LotOut outlet; end Feed;",
            ),
            (
                "file:///twin/models/A/package.mo",
                "within; package A end A;",
            ),
            (
                "file:///twin/models/A/Shared.mo",
                "within A; partial model Shared parameter Real aValue=1; end Shared;",
            ),
            (
                "file:///twin/models/A/Feed.mo",
                "within A; model Feed extends Shared; end Feed;",
            ),
            (
                "file:///twin/models/B/package.mo",
                "within; package B end B;",
            ),
            (
                "file:///twin/models/B/Shared.mo",
                "within B; partial model Shared parameter Real bValue=2; end Shared;",
            ),
        ]
        .into_iter()
        .map(|(uri, source)| ParsedSourceDocument::parse(uri, source).expect("fixture parses"))
        .collect();
        session.replace_in_memory_source_set(
            "twin:1:models",
            SourceRootKind::DurableExternal,
            documents,
            None,
        );

        let feed = component_declarations(&mut session, "FactoryEquipment.Feed")
            .expect("same-package declarations resolve");
        assert!(
            feed.iter().any(|member| {
                member.component.name == "assetId" && member.type_name == "String"
            })
        );
        assert!(feed.iter().any(|member| {
            member.component.name == "outlet" && member.type_name == "FactoryEquipment.LotOut"
        }));

        let scoped = component_declarations(&mut session, "A.Feed")
            .expect("lexically scoped duplicate type resolves");
        assert!(
            scoped
                .iter()
                .any(|member| member.component.name == "aValue")
        );
        assert!(
            !scoped
                .iter()
                .any(|member| member.component.name == "bValue")
        );
    }

    #[test]
    fn package_imports_apply_to_members_in_separate_files() {
        let mut session = Session::default();
        for (uri, source) in [
            (
                "Lib/package.mo",
                "within; package Lib import Lib.Units.SI; end Lib;",
            ),
            (
                "Lib/Units.mo",
                "within Lib; package Units package SI type Voltage = Real; end SI; end Units;",
            ),
            (
                "Lib/Parts/package.mo",
                "within Lib; package Parts end Parts;",
            ),
            (
                "Lib/Parts/Source.mo",
                "within Lib.Parts; model Source parameter SI.Voltage V; end Source;",
            ),
            (
                "Lib/Parts/Broken.mo",
                "within Lib.Parts; model Broken parameter SI.Missing V; end Broken;",
            ),
        ] {
            session
                .add_document(uri, source)
                .expect("fixture admission");
        }
        let members = component_declarations(&mut session, "Lib.Parts.Source")
            .expect("enclosing package import resolves");
        assert_eq!(members[0].type_name, "Lib.Units.SI.Voltage");
        assert!(component_declarations(&mut session, "Lib.Parts.Broken").is_none());
    }

    #[test]
    fn renamed_imports_resolve_in_the_class_and_from_its_package() {
        let mut session = Session::default();
        for (uri, source) in [
            (
                "Lib/package.mo",
                "within; package Lib import Quantity = Lib.Units.SI; end Lib;",
            ),
            (
                "Lib/Units.mo",
                "within Lib; package Units package SI type Voltage = Real; type Current = Real; end SI; end Units;",
            ),
            (
                "Lib/Parts/package.mo",
                "within Lib; package Parts end Parts;",
            ),
            (
                "Lib/Parts/Source.mo",
                "within Lib.Parts; model Source import Volt = Lib.Units.SI.Voltage; import U = Lib.Units; parameter Volt direct; parameter U.SI.Current nested; parameter Quantity.Voltage enclosing; end Source;",
            ),
            (
                "Lib/Parts/Broken.mo",
                "within Lib.Parts; model Broken import U = Lib.Units; parameter U.Missing V; end Broken;",
            ),
        ] {
            session
                .add_document(uri, source)
                .expect("fixture admission");
        }
        let members = component_declarations(&mut session, "Lib.Parts.Source")
            .expect("renamed imports resolve");
        let names: Vec<_> = members
            .iter()
            .map(|member| (member.component.name.as_str(), member.type_name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("direct", "Lib.Units.SI.Voltage"),
                ("nested", "Lib.Units.SI.Current"),
                ("enclosing", "Lib.Units.SI.Voltage"),
            ]
        );
        assert!(members.iter().all(|member| {
            member.scalar_type == Some(rumoca_core::PredefinedComponentType::Real)
        }));
        assert!(component_declarations(&mut session, "Lib.Parts.Broken").is_none());
    }

    #[test]
    fn quoted_class_names_resolve_as_component_type_and_base_class() {
        let mut session = Session::default();
        session
            .add_document(
                "quoted.mo",
                "package P connector 'Part.Name' Real v; end 'Part.Name'; model 'Base.Class' 'Part.Name' inherited; end 'Base.Class'; model Root extends 'Base.Class'; 'Part.Name' own; end Root; model Unquoted Part.Name wrong; end Unquoted; end P;",
            )
            .expect("fixture admission");

        let members = component_declarations(&mut session, "P.Root").expect("quoted names resolve");
        let names: Vec<_> = members
            .iter()
            .map(|member| {
                (
                    member.component.name.as_str(),
                    member.declaring_class.as_str(),
                    member.type_name.as_str(),
                )
            })
            .collect();
        assert_eq!(
            names,
            [
                ("inherited", "P.'Base.Class'", "P.'Part.Name'"),
                ("own", "P.Root", "P.'Part.Name'"),
            ]
        );

        let base = component_declarations(&mut session, "P.'Base.Class'")
            .expect("a quoted class name addresses its class");
        assert_eq!(base.len(), 1);
        assert_eq!(base[0].type_name, "P.'Part.Name'");

        // The dotted spelling names a class `Name` in a package `Part`.
        assert!(component_declarations(&mut session, "P.Unquoted").is_none());
    }

    #[test]
    fn quoted_enclosing_package_is_a_lexical_scope() {
        let mut session = Session::default();
        for (uri, source) in [
            (
                "Quoted/package.mo",
                "within; package 'My.Lib' end 'My.Lib';",
            ),
            (
                "Quoted/Inner.mo",
                "within 'My.Lib'; connector Inner Real v; end Inner;",
            ),
            (
                "Quoted/User.mo",
                "within 'My.Lib'; model User Inner part; end User;",
            ),
        ] {
            session
                .add_document(uri, source)
                .expect("fixture admission");
        }
        let members = component_declarations(&mut session, "'My.Lib'.User")
            .expect("a sibling of a quoted package resolves");
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].declaring_class, "'My.Lib'.User");
        assert_eq!(members[0].type_name, "'My.Lib'.Inner");
    }

    #[test]
    fn top_level_class_owns_a_name_reused_inside_a_library() {
        let mut session = Session::default();
        for (uri, source) in [
            (
                "Lib.mo",
                "package Lib model Plant Real library; end Plant; model Base Real kept; Real dropped; end Base; end Lib;",
            ),
            (
                "LibMember.mo",
                "within Lib.Examples; model Plant Real other; end Plant;",
            ),
            (
                "doc.mo",
                "model Plant extends Lib.Base(break dropped); Lib.Plant child; end Plant;",
            ),
        ] {
            session
                .add_document(uri, source)
                .expect("fixture admission");
        }
        let members =
            component_declarations(&mut session, "Plant").expect("exact top-level class resolves");
        let names: Vec<_> = members
            .iter()
            .map(|member| (member.component.name.as_str(), member.type_name.as_str()))
            .collect();
        assert_eq!(names, [("kept", "Real"), ("child", "Lib.Plant")]);

        session.remove_document("doc.mo");
        assert!(component_declarations(&mut session, "Plant").is_none());
    }
}
