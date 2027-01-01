//! Writes the shader modules that come from Modelica models.
//!
//! `cargo run -p lunco-modelica-solver --example gen_shader_functions` writes them all;
//! with `-- --check` it only compares them and fails on a difference.
//! `-- <folder of a package> <class> <file.wesl>` writes one module, also for a Twin.

use std::path::{Path, PathBuf};

/// Class and the module it becomes, from `assets/`.
const MODULES: [(&str, &str); 1] = [(
    "LunCo.Effects.CloudLumps",
    "shaders/modelica/cloud_lumps.wesl",
)];

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> Result<()> {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [package, class, target] => write(
            Path::new(target),
            &module(&package_files(Path::new(package))?, class)?,
        ),
        [] | ["--check"] => {
            let files = package_files(&assets.join("models/LunCo"))?;
            for (class, target) in MODULES {
                let path = assets.join(target);
                let module = module(&files, class)?;
                if arguments.is_empty() {
                    write(&path, &module)?;
                } else if std::fs::read_to_string(&path)?.replace("\r\n", "\n") != module {
                    return Err(format!("{target} is not what {class} gives").into());
                }
            }
            Ok(())
        }
        _ => Err("arguments: nothing, --check, or <package folder> <class> <file.wesl>".into()),
    }
}

fn package_files(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut open = vec![folder.to_owned()];
    while let Some(folder) = open.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let path = entry?.path();
            if path.is_dir() {
                open.push(path);
            } else if path.extension().is_some_and(|extension| extension == "mo") {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

fn module(files: &[PathBuf], class: &str) -> Result<String> {
    let mut session = rumoca_compile::Session::default();
    for path in files {
        let name = path.to_string_lossy();
        if let Some(error) = session.update_document(&name, &std::fs::read_to_string(path)?) {
            return Err(format!("{name}: {error}").into());
        }
    }
    let model = session.compile_model(class)?;
    Ok(lunco_modelica_solver::shader_function::wesl_module(
        &model.dae, class,
    )?)
}

fn write(path: &Path, module: &str) -> Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(path, module)?;
    println!("wrote {}", path.display());
    Ok(())
}
