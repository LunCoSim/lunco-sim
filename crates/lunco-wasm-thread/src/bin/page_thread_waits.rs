//! Finish a linked module that a browser page and its threads share.
//!
//! A page must not run `memory.atomic.wait32`: the browser throws. The standard
//! library's locks contain it, compiled into every module. This program
//! replaces each one by a call of `lunco_thread_wait32`, which sleeps on
//! a thread and returns at once on the page.
//!
//! `page_thread_waits <linked.wasm> <finished.wasm>`, before `wasm-bindgen`.

use wasm_encoder::reencode::{Error, Reencode};
use wasm_encoder::{CodeSection, ExportSection, Instruction, Module};
use wasmparser::{Export, ExternalKind, FunctionBody, Operator, Parser, Payload};

/// The function every wait goes through (`src/wait.rs`).
const WAIT: &str = "lunco_thread_wait32";

struct Waits {
    /// The index of [`WAIT`] among all functions, and among those with a body.
    wait: u32,
    wait_body: u32,
    body: u32,
    replaced: usize,
}

impl Reencode for Waits {
    type Error = String;

    fn parse_function_body(
        &mut self,
        code: &mut CodeSection,
        body: FunctionBody<'_>,
    ) -> Result<(), Error<String>> {
        let is_wait = self.body == self.wait_body;
        self.body += 1;
        let mut function = self.new_function_with_parsed_locals(&body)?;
        let mut operators = body.get_operators_reader()?;
        while !operators.eof() {
            match operators.read()? {
                Operator::MemoryAtomicWait32 { memarg } if !is_wait => {
                    let offset = u32::try_from(memarg.offset)
                        .map_err(|_| Error::UserError("a wait beyond 4 GiB".to_owned()))?;
                    function.instruction(&Instruction::I32Const(offset.cast_signed()));
                    function.instruction(&Instruction::Call(self.wait));
                    self.replaced += 1;
                }
                Operator::MemoryAtomicWait64 { .. } => {
                    return Err(Error::UserError(
                        "memory.atomic.wait64 has no replacement".to_owned(),
                    ));
                }
                operator => {
                    let instruction = self.instruction(operator)?;
                    function.instruction(&instruction);
                }
            }
        }
        code.function(&function);
        Ok(())
    }

    fn parse_export(
        &mut self,
        exports: &mut ExportSection,
        export: Export<'_>,
    ) -> Result<(), Error<String>> {
        // The export only named the function for this program.
        if export.name == WAIT {
            return Ok(());
        }
        wasm_encoder::reencode::utils::parse_export(self, exports, export)
    }
}

fn finish(linked: &[u8]) -> Result<(Vec<u8>, usize), String> {
    let mut imported = 0;
    let mut wait = None;
    for payload in Parser::new(0).parse_all(linked) {
        match payload.map_err(|error| error.to_string())? {
            Payload::ImportSection(imports) => {
                for import in imports {
                    let import = import.map_err(|error| error.to_string())?;
                    imported += u32::from(matches!(import.ty, wasmparser::TypeRef::Func(_)));
                }
            }
            Payload::ExportSection(exports) => {
                for export in exports {
                    let export = export.map_err(|error| error.to_string())?;
                    if export.name == WAIT && export.kind == ExternalKind::Func {
                        wait = Some(export.index);
                    }
                }
            }
            _ => {}
        }
    }
    let wait = wait.ok_or_else(|| {
        format!("the module does not export {WAIT}; link it with --export={WAIT}")
    })?;
    let mut waits = Waits {
        wait,
        wait_body: wait
            .checked_sub(imported)
            .ok_or_else(|| format!("{WAIT} is an import"))?,
        body: 0,
        replaced: 0,
    };
    let mut module = Module::new();
    waits
        .parse_core_module(&mut module, Parser::new(0), linked)
        .map_err(|error| error.to_string())?;
    Ok((module.finish(), waits.replaced))
}

fn main() -> Result<(), String> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let [linked, finished] = arguments.as_slice() else {
        return Err("usage: page_thread_waits <linked.wasm> <finished.wasm>".to_owned());
    };
    let module = std::fs::read(linked).map_err(|error| format!("{}: {error}", linked.display()))?;
    let (module, replaced) = finish(&module)?;
    std::fs::write(finished, module).map_err(|error| format!("{}: {error}", finished.display()))?;
    println!("page_thread_waits: {replaced} waits go through {WAIT}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_encoder::{
        EntityType, ExportKind, Function, FunctionSection, ImportSection, MemArg, MemoryType,
        TypeSection,
    };

    /// An imported function, a function that waits at offset 4 and `WAIT`.
    fn linked(export: &str) -> Vec<u8> {
        use wasm_encoder::ValType::{I32, I64};
        let mut types = TypeSection::new();
        types.ty().function([], []);
        types.ty().function([I32, I32, I64], [I32]);
        types.ty().function([I32, I32, I64, I32], [I32]);
        let mut imports = ImportSection::new();
        imports.import("env", "log", EntityType::Function(0));
        imports.import(
            "env",
            "memory",
            MemoryType {
                minimum: 1,
                maximum: Some(2),
                memory64: false,
                shared: true,
                page_size_log2: None,
            },
        );
        let mut functions = FunctionSection::new();
        functions.function(1).function(2);
        let mut exports = ExportSection::new();
        exports.export("sleep", ExportKind::Func, 1);
        exports.export(export, ExportKind::Func, 2);
        let mut code = CodeSection::new();
        for offset in [4, 0] {
            let mut function = Function::new([]);
            function
                .instructions()
                .local_get(0)
                .local_get(1)
                .local_get(2)
                .memory_atomic_wait32(MemArg {
                    offset,
                    align: 2,
                    memory_index: 0,
                })
                .end();
            code.function(&function);
        }
        let mut module = Module::new();
        module
            .section(&types)
            .section(&imports)
            .section(&functions)
            .section(&exports)
            .section(&code);
        module.finish()
    }

    #[test]
    fn every_wait_but_the_owners_calls_the_owner_with_its_offset() {
        let (module, replaced) = finish(&linked(WAIT)).expect("a linked module");
        assert_eq!(replaced, 1);
        let mut bodies = Vec::new();
        for payload in Parser::new(0).parse_all(&module) {
            match payload.expect("a valid module") {
                Payload::CodeSectionEntry(body) => bodies.push(
                    body.get_operators_reader()
                        .expect("a body")
                        .into_iter()
                        .map(|operator| format!("{:?}", operator.expect("an operator")))
                        .collect::<Vec<_>>(),
                ),
                Payload::ExportSection(exports) => {
                    let names: Vec<_> = exports
                        .into_iter()
                        .map(|e| e.expect("export").name)
                        .collect();
                    assert_eq!(names, ["sleep"]);
                }
                _ => {}
            }
        }
        assert_eq!(bodies[0][3], "I32Const { value: 4 }");
        assert_eq!(bodies[0][4], "Call { function_index: 2 }");
        assert!(bodies[1][3].starts_with("MemoryAtomicWait32"));
    }

    #[test]
    fn a_module_without_the_owner_is_refused() {
        assert!(finish(&linked("other")).is_err());
    }
}
