//! The one constructor of a Rhai engine in the workspace.

use std::sync::LazyLock;

use rhai::packages::{Package, StandardPackage};
use rhai::{Engine, Position};

/// Rhai's own default for the number of strings an engine interns.
const MAX_STRINGS_INTERNED: usize = 256;

/// The standard library of Rhai. It is read-only and has more than a thousand
/// functions, so all engines of the process share it.
static STANDARD: LazyLock<StandardPackage> = LazyLock::new(StandardPackage::new);

/// An engine with the standard library of Rhai, which resolves no `import`.
///
/// `rhai::Engine::new` builds a copy of the library for each engine and installs
/// a resolver that reads any file relative to the working directory. A caller
/// that supports `import` installs its own scoped resolver.
#[must_use]
pub fn new_engine() -> Engine {
    let mut engine = Engine::new_raw();
    engine.set_module_resolver(rhai::module_resolvers::DummyModuleResolver::new());
    engine.set_max_strings_interned(MAX_STRINGS_INTERNED);
    engine.on_print(|text| println!("{text}"));
    engine.on_debug(|text, source, position| match (source, position) {
        (Some(source), Position::NONE) => println!("{source} | {text}"),
        (Some(source), position) => println!("{source} @ {position:?} | {text}"),
        (None, Position::NONE) => println!("{text}"),
        (None, position) => println!("{position:?} | {text}"),
    });
    STANDARD.register_into_engine(&mut engine);
    engine
}

#[cfg(test)]
mod tests {
    use super::new_engine;

    #[test]
    fn it_has_the_functions_of_the_default_engine() {
        let signatures = |engine: &rhai::Engine| {
            let mut names = engine.gen_fn_signatures(true);
            names.sort();
            names
        };
        let own = signatures(&new_engine());
        assert!(own.len() > 100);
        assert_eq!(own, signatures(&rhai::Engine::new()));
    }

    #[test]
    fn a_function_of_one_engine_stays_out_of_another() {
        let mut first = new_engine();
        first.register_fn("only_here", || 1_i64);
        assert_eq!(first.eval::<i64>("only_here()").unwrap(), 1);
        assert!(new_engine().eval::<i64>("only_here()").is_err());
    }

    #[test]
    fn it_reads_no_file_through_import() {
        let directory = std::env::temp_dir().join(format!("lunco-engine-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("library.rhai"), "const ANSWER = 42;").unwrap();
        let path = directory.join("library").display().to_string();
        let result = new_engine().run(&format!("import {path:?} as library;"));
        std::fs::remove_dir_all(&directory).unwrap();
        assert!(result.unwrap_err().to_string().contains("not found"));
    }
}
