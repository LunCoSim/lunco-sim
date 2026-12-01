//! Document management for Modelica files.

pub mod apply;
pub mod core;
pub mod ops;

pub use core::{AstCache, ModelicaDocument, SyntaxCache, parse_diag_from_error};
pub use ops::{CHANGE_HISTORY_CAPACITY, FreshAst, ModelicaChange, ModelicaOp, OpKind};

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_doc::{DocumentHost, DocumentId, Reject};
    use lunco_modelica_ast::pretty::ComponentDecl;

    fn doc() -> DocumentHost<ModelicaDocument> {
        DocumentHost::new(ModelicaDocument::new(
            DocumentId::new(1),
            "model Empty end Empty;\n",
        ))
    }

    #[test]
    fn fresh_document_state() {
        let host = doc();
        // A fresh document starts at generation 1: the constructor seeds an
        // empty placeholder SyntaxCache at gen 0 and bumps the doc to gen 1 so
        // the AST reads as stale and the lazy parse / index rebuild fires.
        assert_eq!(host.generation(), 1);
        assert_eq!(host.document().source(), "model Empty end Empty;\n");
        assert_eq!(host.document().id_owned(), DocumentId::new(1));
        assert!(!host.can_undo());
        assert!(!host.can_redo());
        assert!(!host.document().is_empty());
    }

    #[test]
    fn replace_source_mutates_and_bumps_generation() {
        let mut host = doc();
        host.apply(ModelicaOp::ReplaceSource {
            new: "model NewModel end NewModel;".into(),
        })
        .unwrap();
        assert_eq!(host.document().source(), "model NewModel end NewModel;");
        assert_eq!(host.generation(), 2); // gen 1 fresh + 1 mutation
        assert!(host.can_undo());
    }

    #[test]
    fn validated_syntax_retires_when_source_changes() {
        let mut host = doc();
        let source = host.document().source_snapshot();
        let syntax = SyntaxCache::from_source(&source, host.generation());
        assert!(
            !host
                .document_mut()
                .offer_validated_syntax("model Different end Different;", syntax.ast.clone(),)
        );
        assert!(
            host.document_mut()
                .offer_validated_syntax(&source, syntax.ast)
        );
        let queued = host.document().prepared_syntax().unwrap().clone();
        host.apply(ModelicaOp::ReplaceSource {
            new: "model Replacement end Replacement;".into(),
        })
        .unwrap();
        host.document_mut().install_parse_results(queued);
        assert!(host.document().prepared_syntax().is_none());
        assert!(host.document().syntax_is_stale());
        host.document_mut().refresh_ast_now();
        assert!(
            host.document()
                .ast()
                .ast()
                .classes
                .contains_key("Replacement")
        );
        assert!(!host.document().ast().ast().classes.contains_key("Empty"));
    }

    #[test]
    fn undo_restores_previous_source() {
        let mut host = doc();
        host.apply(ModelicaOp::ReplaceSource {
            new: "replaced".into(),
        })
        .unwrap();
        host.undo().unwrap();
        assert_eq!(host.document().source(), "model Empty end Empty;\n");
    }

    #[test]
    fn redo_reapplies_replaced_source() {
        let mut host = doc();
        host.apply(ModelicaOp::ReplaceSource {
            new: "replaced".into(),
        })
        .unwrap();
        host.undo().unwrap();
        host.redo().unwrap();
        assert_eq!(host.document().source(), "replaced");
    }

    #[test]
    fn multi_step_undo_redo_round_trip() {
        let mut host = doc();
        host.apply(ModelicaOp::ReplaceSource { new: "a".into() })
            .unwrap();
        host.apply(ModelicaOp::ReplaceSource { new: "b".into() })
            .unwrap();
        host.apply(ModelicaOp::ReplaceSource { new: "c".into() })
            .unwrap();
        assert_eq!(host.document().source(), "c");
        assert_eq!(host.generation(), 4); // gen 1 fresh + 3 mutations

        host.undo().unwrap();
        host.undo().unwrap();
        host.undo().unwrap();
        assert_eq!(host.document().source(), "model Empty end Empty;\n");

        host.redo().unwrap();
        host.redo().unwrap();
        host.redo().unwrap();
        assert_eq!(host.document().source(), "c");
    }

    #[test]
    fn generation_monotonic_across_undo_redo() {
        let mut host = doc();
        host.apply(ModelicaOp::ReplaceSource { new: "a".into() })
            .unwrap();
        assert_eq!(host.generation(), 2); // gen 1 fresh + 1 mutation
        host.undo().unwrap();
        assert_eq!(host.generation(), 3);
        host.redo().unwrap();
        assert_eq!(host.generation(), 4);
    }

    #[test]
    fn new_apply_clears_redo_branch() {
        let mut host = doc();
        host.apply(ModelicaOp::ReplaceSource {
            new: "first".into(),
        })
        .unwrap();
        host.undo().unwrap();
        assert!(host.can_redo());

        host.apply(ModelicaOp::ReplaceSource {
            new: "second".into(),
        })
        .unwrap();
        assert!(!host.can_redo());
        assert_eq!(host.document().source(), "second");
    }

    #[test]
    fn ast_cache_refreshes_after_mutation() {
        let mut host = doc();
        host.apply(ModelicaOp::ReplaceSource {
            new: "model Foo end Foo;".into(),
        })
        .unwrap();
        host.document_mut().refresh_ast_now();
        let cache = host.document().ast();
        assert_eq!(cache.generation, 2); // gen 1 fresh + 1 mutation, then refreshed
        let ast = host.document().strict_ast().expect("strict_ast Some");
        assert!(ast.classes.contains_key("Foo"));
        assert!(!ast.classes.contains_key("Empty"));
    }

    #[test]
    fn ast_stays_stale_until_refresh() {
        let mut host = doc();
        host.apply(ModelicaOp::ReplaceSource {
            new: "model Foo end Foo;".into(),
        })
        .unwrap();
        assert!(
            host.document().ast_is_stale(),
            "AST should be stale right after apply_patch"
        );
        assert_eq!(host.document().ast().generation, 0); // empty placeholder, never refreshed
        host.document_mut().refresh_ast_now();
        assert!(!host.document().ast_is_stale());
        assert_eq!(host.document().ast().generation, 2); // gen 1 fresh + 1 mutation, then refreshed
    }

    #[test]
    fn edit_text_replaces_range_and_is_invertible() {
        let mut host = doc();
        host.apply(ModelicaOp::EditText {
            range: 6..11,
            replacement: "Thing".into(),
        })
        .unwrap();
        assert_eq!(host.document().source(), "model Thing end Empty;\n");
        assert_eq!(host.generation(), 2); // gen 1 fresh + 1 mutation

        host.undo().unwrap();
        assert_eq!(host.document().source(), "model Empty end Empty;\n");
    }

    #[test]
    fn edit_text_supports_insertion_and_deletion() {
        let mut host = DocumentHost::new(ModelicaDocument::new(
            DocumentId::new(1),
            "abcdef".to_string(),
        ));
        host.apply(ModelicaOp::EditText {
            range: 3..3,
            replacement: "XYZ".into(),
        })
        .unwrap();
        assert_eq!(host.document().source(), "abcXYZdef");

        host.apply(ModelicaOp::EditText {
            range: 3..6,
            replacement: String::new(),
        })
        .unwrap();
        assert_eq!(host.document().source(), "abcdef");

        host.undo().unwrap();
        assert_eq!(host.document().source(), "abcXYZdef");
        host.undo().unwrap();
        assert_eq!(host.document().source(), "abcdef");
    }

    #[test]
    fn edit_text_rejects_out_of_bounds_range() {
        let mut host = doc();
        let err = host
            .apply(ModelicaOp::EditText {
                range: 0..999,
                replacement: String::new(),
            })
            .unwrap_err();
        assert!(matches!(err, Reject::InvalidOp(_)));
        assert_eq!(host.document().source(), "model Empty end Empty;\n");
        assert_eq!(host.generation(), 1); // rejected op leaves the fresh gen 1 untouched
    }

    #[test]
    fn add_component_appends_before_end_when_no_equation_section() {
        let mut host = DocumentHost::new(ModelicaDocument::new(
            DocumentId::new(1),
            "model M\n  Real a;\nend M;\n".to_string(),
        ));
        // Parsing is lazy: refresh so the AST holds class M before the
        // structural mutation (the live app parses async after construction).
        host.document_mut().refresh_ast_now();
        host.apply(ModelicaOp::AddComponent {
            class: "M".into(),
            decl: ComponentDecl {
                type_name: "Real".into(),
                name: "b".into(),
                modifications: vec![],
                placement: None,
            },
        })
        .unwrap();
        assert_eq!(
            host.document().source(),
            "model M\n  Real a;\n  Real b;\nend M;\n"
        );
        host.document_mut().refresh_ast_now();
        let ast = host.document().strict_ast().expect("parse ok");
        assert!(ast.classes.get("M").unwrap().components.contains_key("b"));
    }

    #[test]
    fn a_structured_parameter_edit_is_described_without_a_reparse() {
        // A design parameter promotion: one batch adds the parameter and binds
        // the station to it. Consumers describe the class right away, before
        // any background reparse, so the edited AST must report the binding.
        let mut host = DocumentHost::new(ModelicaDocument::new(
            DocumentId::new(1),
            "model W\n  Cart cart1(rate = 1.2, capacityKg = 4.0);\nend W;\n"
                .to_string(),
        ));
        host.document_mut().refresh_ast_now();
        host.apply(ModelicaOp::AddComponent {
            class: "W".into(),
            decl: ComponentDecl {
                type_name: "DesignParameter".into(),
                name: "cart1_capacityKg".into(),
                modifications: vec![("value".into(), "4.0".into())],
                placement: None,
            },
        })
        .unwrap();
        host.apply(ModelicaOp::SetParameter {
            class: "W".into(),
            component: "cart1".into(),
            param: "capacityKg".into(),
            value: "cart1_capacityKg.value".into(),
        })
        .unwrap();
        assert!(!host.document().syntax_is_stale());
        assert!(host.document().source().contains("capacityKg = cart1_capacityKg.value"));
        let ast = host.document().strict_ast().expect("edited AST");
        let class = lunco_modelica_ast::ModelicaDefinitionExt::class_by_path(&*ast, "W").expect("class W");
        let described = lunco_modelica_ast::ast_extract::extract_components_for_class(class);
        let cart = described.iter().find(|c| c.name == "cart1").expect("cart1");
        assert_eq!(cart.modifications["capacityKg"], "cart1_capacityKg.value");
        assert_eq!(cart.modifications["rate"], "1.2");
        assert!(described.iter().any(|c| c.name == "cart1_capacityKg"));
    }

    #[test]
    fn add_component_is_invertible() {
        let original = "model M\n  Real a;\nend M;\n";
        let mut host = DocumentHost::new(ModelicaDocument::new(
            DocumentId::new(1),
            original.to_string(),
        ));
        // Parsing is lazy: refresh so the AST holds class M before the mutation.
        host.document_mut().refresh_ast_now();
        host.apply(ModelicaOp::AddComponent {
            class: "M".into(),
            decl: ComponentDecl {
                type_name: "Real".into(),
                name: "b".into(),
                modifications: vec![],
                placement: None,
            },
        })
        .unwrap();
        host.undo().unwrap();
        assert_eq!(host.document().source(), original);
    }
}
