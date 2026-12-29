//! The datasets one Twin declares: the `datasets` command of the application
//! and the Twin catalog access shared with the asset manager.
use crate::{cli_download, cli_process};
use lunco_assets_datasets::{AssetCatalog, DatasetEntry, DatasetRegistry, DatasetScope};
use lunco_settings::DownloadSettings;
use std::path::{Path, PathBuf};

const USAGE: &str = "\
usage: luncosim datasets fetch --twin DIR [--dataset NAME]...
       luncosim datasets list --twin DIR

fetch   Download, verify and prepare the datasets that the Twin's Assets.toml
        declares, or only the named ones. Exits 0 when each of them is available.
list    Print every declared dataset and whether it is installed.

Exit codes: 0 success, 1 failure, 2 wrong arguments.";

/// Answer `datasets ARGS…` and return the exit code of the process.
pub fn run(args: &[String]) -> i32 {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return 0;
    }
    let command = match DatasetsCommand::parse(args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("luncosim datasets: {error}\n{USAGE}");
            return 2;
        }
    };
    match command.execute() {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("luncosim datasets: {error}");
            1
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    /// Make the named datasets available, or all of them when none is named.
    Fetch(Vec<String>),
    List,
}

#[derive(Debug, PartialEq, Eq)]
struct DatasetsCommand {
    twin: PathBuf,
    action: Action,
}

impl DatasetsCommand {
    fn parse(args: &[String]) -> Result<Self, String> {
        let (action, options) = args
            .split_first()
            .ok_or("an action is required: fetch or list")?;
        let fetch = match action.as_str() {
            "fetch" => true,
            "list" => false,
            other => return Err(format!("unknown action '{other}': fetch or list")),
        };
        let mut twin = None;
        let mut names = Vec::new();
        let mut options = options.iter();
        while let Some(option) = options.next() {
            let mut value = || {
                options
                    .next()
                    .filter(|value| !value.is_empty() && !value.starts_with("--"))
                    .ok_or_else(|| format!("{option} needs a value"))
            };
            match option.as_str() {
                "--twin" => {
                    if twin.replace(PathBuf::from(value()?)).is_some() {
                        return Err("--twin is given twice".to_owned());
                    }
                }
                "--dataset" if fetch => names.push(value()?.clone()),
                other => return Err(format!("unknown option '{other}' of {action}")),
            }
        }
        Ok(Self {
            twin: twin.ok_or("--twin DIR is required")?,
            action: if fetch {
                Action::Fetch(names)
            } else {
                Action::List
            },
        })
    }

    fn execute(&self) -> Result<(), String> {
        let root = lunco_storage::canonicalize_file_path(&self.twin)
            .map_err(|error| format!("Twin folder '{}': {error}", self.twin.display()))?;
        match &self.action {
            Action::Fetch(names) => fetch(
                &root,
                names,
                &lunco_settings::load_section_from_disk::<DownloadSettings>(),
            ),
            Action::List => cli_download::list_for_twin(&root).map_err(|error| error.to_string()),
        }
    }
}

/// Download and prepare every dataset that the Twin in `root` declares. A Twin
/// without a catalog needs none.
pub fn fetch_all(root: &Path) -> Result<(), String> {
    if let Err(error) = lunco_assets_catalog::load_twin(root)
        && error.kind() == std::io::ErrorKind::NotFound
    {
        return Ok(());
    }
    fetch(
        root,
        &[],
        &lunco_settings::load_section_from_disk::<DownloadSettings>(),
    )
}

/// Download and prepare the selected datasets that are not available yet, then
/// check each artifact the way the runtime does before it reads one.
fn fetch(root: &Path, names: &[String], settings: &DownloadSettings) -> Result<(), String> {
    let registry = twin_registry(root)?;
    let selected = select(registry.entries(), names)?;
    if selected.is_empty() {
        println!("The Twin {} declares no datasets.", root.display());
        return Ok(());
    }
    let (ready, needed): (Vec<_>, Vec<_>) = selected
        .into_iter()
        .partition(|entry| entry.available() && !entry.is_stale());
    for entry in ready {
        println!("  ✓ {} is already available", entry.key);
    }
    if needed.is_empty() {
        return Ok(());
    }
    cli_download::download_for_twin(
        root,
        needed
            .iter()
            .map(|entry| (entry.key.clone(), entry.spec.clone()))
            .collect(),
        settings.max_parallel_downloads,
        settings,
    )
    .map_err(|error| error.to_string())?;
    let decode_budget = cli_process::decode_budget(Some(root))?;
    for entry in needed {
        if let Some(config) = &entry.spec.process {
            let source = lunco_assets_datasets::source_cache_path(
                &entry.spec,
                &entry.scope.local_cache_root(),
            )
            .map_err(|error| format!("{}: {error}", entry.key))?;
            cli_process::process_entry(
                &entry.key,
                &entry.spec,
                config,
                &source,
                Some(root),
                cli_process::Quality::Good,
                false,
                decode_budget,
            )?;
        }
        let artifact = entry
            .installed_artifact()
            .and_then(|artifact| artifact.ok_or_else(|| entry.delivery_error()))
            .map_err(|error| format!("{}: {error}", entry.key))?;
        println!("  ✓ {} is available at {}", entry.key, artifact.display());
    }
    Ok(())
}

/// The entries with the given names, or every entry when no name is given.
fn select<'a>(
    entries: &'a [DatasetEntry],
    names: &[String],
) -> Result<Vec<&'a DatasetEntry>, String> {
    if let Some(unknown) = names
        .iter()
        .find(|name| !entries.iter().any(|entry| entry.key == **name))
    {
        let known: Vec<_> = entries.iter().map(|entry| entry.key.as_str()).collect();
        return Err(format!(
            "no dataset '{unknown}' to fetch; the Twin declares: {}",
            if known.is_empty() {
                "none".to_owned()
            } else {
                known.join(", ")
            }
        ));
    }
    Ok(entries
        .iter()
        .filter(|entry| names.is_empty() || names.contains(&entry.key))
        .collect())
}

/// Validate the same authored/cache selection used by the runtime registry.
pub fn verify_twin(root: &Path, only_key: Option<&str>) -> Result<(), String> {
    let registry = twin_registry(root)?;
    let selected: Vec<_> = registry
        .entries()
        .iter()
        .filter(|entry| only_key.map_or(entry.recommended, |key| entry.key == key))
        .collect();
    if selected.is_empty() {
        return Err("no matching required datasets".to_string());
    }
    for entry in selected {
        if !entry.available() {
            return Err(format!(
                "{}: artifact '{}' in Twin '{}' is incomplete or stale",
                entry.key,
                entry.artifact_rel,
                entry.scope.label()
            ));
        }
        println!("  verified {}", entry.artifact_path.display());
    }
    Ok(())
}

/// Open a folder as the owner of a dataset catalog.
pub(crate) fn open_twin(root: &Path) -> Result<lunco_twin::Twin, String> {
    match lunco_twin::TwinMode::open(root).map_err(|error| error.to_string())? {
        lunco_twin::TwinMode::Twin(twin) | lunco_twin::TwinMode::Folder(twin) => Ok(twin),
        lunco_twin::TwinMode::Orphan(path) => {
            Err(format!("{} is a file, not a Twin folder", path.display()))
        }
    }
}

/// The catalog a Twin folder declares and the scope that owns its entries.
pub(crate) fn twin_catalog(root: &Path) -> Result<(AssetCatalog, DatasetScope), String> {
    let twin = open_twin(root)?;
    let catalog = lunco_assets_catalog::load_twin(root).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            format!("the Twin has no dataset catalog: {error} not found")
        } else {
            error.to_string()
        }
    })?;
    let scope = DatasetScope::Twin {
        source_identity: lunco_assets_core::logical_twin_source_identity(&twin),
        authority: None,
        display_name: twin.display_name(),
        root: root.to_path_buf(),
    };
    Ok((catalog, scope))
}

fn twin_registry(root: &Path) -> Result<DatasetRegistry, String> {
    let (catalog, scope) = twin_catalog(root)?;
    let group = scope.label().to_owned();
    let mut registry = DatasetRegistry::default();
    registry.register_scoped(catalog, &group, scope);
    let failures = registry.take_pending_failures();
    if failures.is_empty() {
        Ok(registry)
    } else {
        Err(failures.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<DatasetsCommand, String> {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        DatasetsCommand::parse(&args)
    }

    fn one_attempt() -> DownloadSettings {
        DownloadSettings {
            max_attempts: 1,
            ..Default::default()
        }
    }

    #[test]
    fn arguments_select_the_action_the_twin_and_the_datasets() {
        assert_eq!(
            parse(&["list", "--twin", "base"]).unwrap(),
            DatasetsCommand {
                twin: "base".into(),
                action: Action::List,
            }
        );
        assert_eq!(
            parse(&[
                "fetch",
                "--dataset",
                "dem",
                "--twin",
                ".",
                "--dataset",
                "map"
            ])
            .unwrap(),
            DatasetsCommand {
                twin: ".".into(),
                action: Action::Fetch(vec!["dem".into(), "map".into()]),
            }
        );
    }

    #[test]
    fn wrong_arguments_name_the_fault() {
        let cases: [(&[&str], &str); 8] = [
            (&[], "action"),
            (&["get", "--twin", "."], "'get'"),
            (&["fetch"], "--twin DIR is required"),
            (&["fetch", "--twin"], "--twin needs a value"),
            (&["fetch", "--twin", "--dataset"], "--twin needs a value"),
            (&["list", "--twin", "a", "--twin", "b"], "twice"),
            (&["list", "--twin", ".", "--dataset", "dem"], "'--dataset'"),
            (&["fetch", "--twin", ".", "dem"], "'dem'"),
        ];
        for (args, fault) in cases {
            let error = parse(args).unwrap_err();
            assert!(error.contains(fault), "{args:?}: {error}");
        }
    }

    #[test]
    fn an_unknown_twin_folder_or_a_missing_catalog_fails() {
        let folder = tempfile::tempdir().unwrap();
        let unknown = folder.path().join("no-such-twin");
        for action in [Action::List, Action::Fetch(Vec::new())] {
            let command = DatasetsCommand {
                twin: unknown.clone(),
                action,
            };
            let error = command.execute().unwrap_err();
            assert!(error.contains("no-such-twin"), "{error}");
        }
        let command = DatasetsCommand {
            twin: folder.path().to_owned(),
            action: Action::List,
        };
        let error = command.execute().unwrap_err();
        assert!(error.contains("Assets.toml"), "{error}");
    }

    /// A Twin with one pinned dataset, served by a local server that answers
    /// `requests` times with the bytes `data`.
    fn served_twin(
        sha256: &str,
        requests: usize,
    ) -> (tempfile::TempDir, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/input.bin", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for _ in 0..requests {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 4096];
                let _ = stream.read(&mut request).unwrap();
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata",
                    )
                    .unwrap();
            }
        });
        let twin = tempfile::tempdir().unwrap();
        std::fs::write(
            twin.path().join("Assets.toml"),
            format!(
                "[input]\nname = \"Input\"\nurl = \"{url}\"\ndest = \"input.bin\"\nsha256 = \"{sha256}\"\n"
            ),
        )
        .unwrap();
        (twin, server)
    }

    #[test]
    fn fetch_makes_a_declared_dataset_available_once() {
        // The SHA-256 of `data`.
        let (twin, server) = served_twin(
            "3a6eb0790f39ac87c94f3856b2dd2c5d110e6811602261a9a923d3bb23adc8b7",
            1,
        );
        let root = lunco_storage::canonicalize_file_path(twin.path()).unwrap();
        fetch(&root, &[], &one_attempt()).unwrap();
        server.join().unwrap();
        assert!(twin_registry(&root).unwrap().entries()[0].available());
        fetch(&root, &["input".to_owned()], &one_attempt()).unwrap();
    }

    #[test]
    fn datasets_of_a_downloaded_twin_stay_out_of_its_files() {
        let (twin, server) = served_twin(
            "3a6eb0790f39ac87c94f3856b2dd2c5d110e6811602261a9a923d3bb23adc8b7",
            1,
        );
        let cache = lunco_storage::canonicalize_file_path(twin.path()).unwrap();
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let root = lunco_twin::downloads::source_folder(&cache, commit);
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(fetch_all(&root), Ok(()));
        std::fs::rename(cache.join("Assets.toml"), root.join("Assets.toml")).unwrap();
        fetch(&root, &[], &one_attempt()).unwrap();
        server.join().unwrap();
        assert!(twin_registry(&root).unwrap().entries()[0].available());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
    }

    #[test]
    fn fetch_fails_on_an_unknown_name_and_on_a_wrong_checksum() {
        let (twin, server) = served_twin(&"0".repeat(64), 1);
        let root = lunco_storage::canonicalize_file_path(twin.path()).unwrap();
        let error = fetch(&root, &["dem".to_owned()], &one_attempt()).unwrap_err();
        assert!(
            error.contains("'dem'") && error.contains("input"),
            "{error}"
        );
        let error = fetch(&root, &[], &one_attempt()).unwrap_err();
        assert!(error.contains("SHA-256 mismatch"), "{error}");
        server.join().unwrap();
        assert!(!twin_registry(&root).unwrap().entries()[0].available());
    }
}
