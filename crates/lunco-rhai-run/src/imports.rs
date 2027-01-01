//! `import` for a tool: files of its Twin, and the shipped `lunco://` library.
//!
//! An import path gets its address from `lunco-assets-path`, as everywhere, and
//! the modules are evaluated by [`AssetModuleResolver`]. A simulation fills the
//! registry of that resolver through the asset server; a tool has none, so this
//! resolver reads the file first.

use std::path::PathBuf;
use std::sync::Arc;

use lunco_assets_path::{LUNCO_SCHEME, TWIN_SCHEME, split_scheme, uri};
use lunco_assets_runtime::script_source::ScriptSources;
use lunco_scripting_rhai_core::compile_with_script_consts;
use lunco_scripting_rhai_core::module_resolver::{AssetModuleResolver, PreparedModuleAsts};
use rhai::{Engine, EvalAltResult, Module, ModuleResolver, Position, Shared};

use crate::fail;
use crate::files::Folder;

/// The name of the tool's own Twin in the addresses of its scripts.
const OWN: &str = "this";

/// Where the shipped library is. It is looked up at the first import from it.
pub(crate) type Library = fn() -> Result<PathBuf, String>;

pub(crate) struct ToolImports {
    folder: Arc<Folder>,
    library: Library,
    sources: ScriptSources,
    prepared: PreparedModuleAsts,
    modules: AssetModuleResolver,
}

impl ToolImports {
    pub(crate) fn new(folder: Arc<Folder>, library: Library) -> Self {
        let sources = ScriptSources::default();
        let prepared = PreparedModuleAsts::default();
        Self {
            folder,
            library,
            modules: AssetModuleResolver::with_prepared_modules(sources.clone(), prepared.clone()),
            sources,
            prepared,
        }
    }

    fn read(&self, id: &str) -> Result<String, String> {
        // `/path` has no scheme: it starts at the root of the library.
        let (scheme, path) = split_scheme(id).unwrap_or((LUNCO_SCHEME, id));
        match scheme {
            TWIN_SCHEME => match path.split_once('/') {
                Some((OWN, path)) => self.folder.read_text(path),
                _ => Err("a tool imports files of its own Twin, not of another".to_owned()),
            },
            LUNCO_SCHEME => Folder::open(&(self.library)()?)?.read_text(path),
            _ => Err("a tool imports files of its Twin and of `lunco://`".to_owned()),
        }
    }
}

impl ModuleResolver for ToolImports {
    fn resolve(
        &self,
        engine: &Engine,
        source: Option<&str>,
        path: &str,
        pos: Position,
    ) -> Result<Shared<Module>, Box<EvalAltResult>> {
        let id = ScriptSources::canonical_id(path, source, "rhai");
        if self.sources.get(&id).is_none() {
            // Rhai drops the reason of an `ErrorModuleNotFound`, so every
            // failure is an error inside the module.
            let in_module = |error| Box::new(EvalAltResult::ErrorInModule(id.clone(), error, pos));
            let text = self
                .read(&id)
                .map_err(|error| in_module(fail(format!("cannot import \"{path}\": {error}"))))?;
            let ast = compile(engine, &text, &id).map_err(in_module)?;
            self.sources.insert(id.clone(), text.clone());
            self.prepared.insert(id, text, ast);
        }
        self.modules.resolve(engine, source, path, pos)
    }
}

/// Compile a script under its address, which errors and relative imports use.
pub(crate) fn compile(
    engine: &Engine,
    text: &str,
    id: &str,
) -> Result<rhai::AST, Box<EvalAltResult>> {
    let mut ast = compile_with_script_consts(engine, text)
        .map_err(|error| Box::new(EvalAltResult::from(error)))?;
    ast.set_source(id);
    Ok(ast)
}

/// The address of the file `path`, relative to the folder of the tool.
pub(crate) fn own_address(path: &str) -> String {
    uri(TWIN_SCHEME, &format!("{OWN}/{path}"))
}

/// The path that [`own_address`] was made from.
pub(crate) fn own_path(id: &str) -> Option<&str> {
    let (scheme, rest) = split_scheme(id)?;
    let (owner, path) = rest.split_once('/')?;
    (scheme == TWIN_SCHEME && owner == OWN).then_some(path)
}
