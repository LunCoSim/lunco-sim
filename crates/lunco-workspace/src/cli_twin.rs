//! The `twin` command of the application: the Twins that a Twin uses. It never
//! waits for an answer, and no app is built.

use crate::dependency_edit::{
    DependencyEditError, add_dependency, find_twin_root, remove_overrides, set_override,
};
use crate::dependency_fetch::{Fetched, downloaded_twins, fetch};
use crate::dependency_update::{Change, NewSource, add_source, pin, update};
use lunco_twin::downloads::{LOCK_FILENAME, LockedSource, SourceRequest};
use lunco_twin::overrides::{NO_OVERRIDES_FLAG, OVERRIDE_FLAG, read_project_overrides};
use lunco_twin::{DependencyStatus, MANIFEST_FILENAME, TwinDependencies, TwinManifest};
use std::path::{Path, PathBuf};

const USAGE: &str = "\
usage: luncosim twin add FOLDER [--name NAME] [--add-uuid] [--twin DIR]
       luncosim twin add ADDRESS [--version V | --rev R | --branch B]
                [--subdir DIR] [--name NAME] [--yes] [--twin DIR]
       luncosim twin fetch [--yes] [--no-data] [--twin DIR]
       luncosim twin update [NAME…] [--dry-run] [--yes] [--twin DIR]
       luncosim twin pin NAME [--yes] [--twin DIR]
       luncosim twin status [--json] [--twin DIR]
       luncosim twin override NAME FOLDER [--twin DIR]
       luncosim twin override NAME --remove [--twin DIR]
       luncosim twin override --remove-all [--twin DIR]
       luncosim twin override --list [--twin DIR]

add       Declare the Twin in FOLDER in twin.toml. Its files are then
          twin://NAME/… for this Twin. --add-uuid gives a Twin without a
          UUID one, in its own twin.toml. With an ADDRESS the Twin is
          downloaded: a zip archive (https://…/file.zip), or a Git repository
          with the lowest version that works, a tag or commit, or a branch.
fetch     Download the Twins that come from Git repositories or zip archives,
          those they use in turn, and their datasets. twin.lock then names
          every commit and archive, so everybody gets the same files; keep it
          in version control. After this the Twin opens without a network. An
          address that twin.lock does not name yet is listed and needs --yes. --no-data leaves the
          datasets out.
update    Take the newest commit of a branch, the newest compatible version and
          the current archive, for every downloaded Twin or the named ones.
          A tag or commit stays. Nothing else ever does this. --dry-run shows
          the changes and makes none.
pin       Go back from a local folder to a shared commit: takes the commit
          that the folder of NAME is at, when everything in it is committed
          and pushed, writes it into twin.toml and removes the override.
status    Print every Twin in use, its folder and what is wrong with it.
          --json prints the same for programs. With the flags for one run
          (see override) it shows what that run would use.
override  Use another FOLDER for a dependency on this computer only. It is
          kept in .lunco/settings.json, which git ignores. NAME is a
          name from twin status, such as griffin+engine for the engine that
          griffin uses, or a UUID. For one run, start LunCoSim with
          --twin-override NAME=FOLDER, or with --no-twin-overrides.

The Twin is the one in the working folder or a folder above it; --twin names
another.

Exit codes: 0 success, 1 failure or an unusable dependency, 2 wrong arguments.
A failure prints its code in brackets.";

/// Downloads the datasets of the Twin in a folder.
pub type FetchDatasets = fn(&Path) -> Result<(), String>;

/// Answer `twin ARGS…` and return the exit code of the process. A build that can
/// download datasets passes `datasets`.
pub fn run(args: &[String], datasets: Option<FetchDatasets>) -> i32 {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return 0;
    }
    let (command, twin) = match parse(args) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("luncosim twin: {error}\n{USAGE}");
            return 2;
        }
    };
    match execute(command, &twin, datasets) {
        Ok(usable) => i32::from(!usable),
        Err(error) => {
            eprintln!("luncosim twin: [{}] {}", error.code, error.message);
            1
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Add {
        folder: PathBuf,
        name: Option<String>,
        add_uuid: bool,
    },
    AddSource {
        source: NewSource,
        accept_new: bool,
    },
    Fetch {
        accept_new: bool,
        data: bool,
    },
    Update {
        names: Vec<String>,
        dry_run: bool,
        accept_new: bool,
    },
    Pin {
        name: String,
        accept_new: bool,
    },
    Status {
        json: bool,
    },
    Override {
        name: String,
        folder: PathBuf,
    },
    RemoveOverrides(Option<String>),
    ListOverrides,
}

const ACTIONS: &str = "add, fetch, update, pin, status or override";

fn parse(args: &[String]) -> Result<(Command, PathBuf), String> {
    let (action, rest) = args
        .split_first()
        .ok_or_else(|| format!("an action is required: {ACTIONS}"))?;
    let mut twin = None;
    let mut name = None;
    let (mut version, mut rev, mut branch, mut subdir) = (None, None, None, None);
    let mut flags = Vec::new();
    let mut values = Vec::new();
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        let target = match arg.as_str() {
            "--twin" => &mut twin,
            "--name" if action == "add" => &mut name,
            "--version" if action == "add" => &mut version,
            "--rev" if action == "add" => &mut rev,
            "--branch" if action == "add" => &mut branch,
            "--subdir" if action == "add" => &mut subdir,
            // The process has read these before this command starts.
            NO_OVERRIDES_FLAG if action == "status" => continue,
            OVERRIDE_FLAG if action == "status" => {
                rest.next();
                continue;
            }
            flag if flag.starts_with("--") => {
                flags.push(flag);
                continue;
            }
            value => {
                values.push(value);
                continue;
            }
        };
        let value = rest
            .next()
            .filter(|value| !value.is_empty() && !value.starts_with("--"))
            .ok_or_else(|| format!("{arg} needs a value"))?;
        if target.replace(value.clone()).is_some() {
            return Err(format!("{arg} is given twice"));
        }
    }
    let from_address = [&version, &rev, &branch, &subdir];
    let from_address = from_address.iter().any(|value| value.is_some());
    let command = match (action.as_str(), values.as_slice(), flags.as_slice()) {
        ("add", [address], [] | ["--yes"]) if is_address(address) => Command::AddSource {
            source: NewSource {
                address: (*address).to_owned(),
                name,
                version,
                rev,
                branch,
                subdir,
            },
            accept_new: !flags.is_empty(),
        },
        ("add", ..) if from_address => {
            return Err("--version, --rev, --branch and --subdir need an address".to_owned());
        }
        ("add", [folder], [] | ["--add-uuid"]) if !is_address(folder) => Command::Add {
            folder: folder.into(),
            name,
            add_uuid: !flags.is_empty(),
        },
        ("fetch", [], flags)
            if flags
                .iter()
                .all(|flag| matches!(*flag, "--yes" | "--no-data")) =>
        {
            Command::Fetch {
                accept_new: flags.contains(&"--yes"),
                data: !flags.contains(&"--no-data"),
            }
        }
        ("update", names, flags)
            if flags
                .iter()
                .all(|flag| matches!(*flag, "--yes" | "--dry-run")) =>
        {
            Command::Update {
                names: names.iter().map(|name| (*name).to_owned()).collect(),
                dry_run: flags.contains(&"--dry-run"),
                accept_new: flags.contains(&"--yes"),
            }
        }
        ("pin", [name], [] | ["--yes"]) => Command::Pin {
            name: (*name).to_owned(),
            accept_new: !flags.is_empty(),
        },
        ("status", [], [] | ["--json"]) => Command::Status {
            json: !flags.is_empty(),
        },
        ("override", [name, folder], []) => Command::Override {
            name: (*name).to_owned(),
            folder: folder.into(),
        },
        ("override", [name], ["--remove"]) => Command::RemoveOverrides(Some((*name).to_owned())),
        ("override", [], ["--remove-all"]) => Command::RemoveOverrides(None),
        ("override", [], ["--list"]) => Command::ListOverrides,
        ("add" | "fetch" | "update" | "pin" | "status" | "override", ..) => {
            return Err(format!("wrong arguments of {action}"));
        }
        (other, ..) => {
            return Err(format!("unknown action '{other}': {ACTIONS}"));
        }
    };
    Ok((command, twin.unwrap_or_else(|| ".".to_owned()).into()))
}

/// Whether an argument of `add` is an address and not a folder.
fn is_address(text: &str) -> bool {
    text.contains("://") || text.starts_with("git@")
}

/// Carry out `command`; `false` when a dependency cannot be used.
fn execute(
    command: Command,
    twin: &Path,
    datasets: Option<FetchDatasets>,
) -> Result<bool, DependencyEditError> {
    match command {
        Command::Add {
            folder,
            name,
            add_uuid,
        } => {
            let added = add_dependency(twin, &folder, name.as_deref(), add_uuid)?;
            if added.completed {
                println!("`{}` ({}) now has a UUID.", added.name, added.path);
            } else {
                println!(
                    "Added `{}` ({}). Its files are twin://{}/…",
                    added.name, added.path, added.name
                );
            }
            if added.uuid.is_none() {
                println!(
                    "That Twin has no UUID, so another Twin in the same folder would not be \
                     noticed. To give it one, run this command again with --add-uuid."
                );
            }
            Ok(true)
        }
        Command::AddSource { source, accept_new } => {
            let cache = lunco_storage::cache_dir();
            let (name, fetched) = add_source(twin, &cache, &source, accept_new, starting)?;
            print_downloads(&fetched);
            println!(
                "Added `{name}`. Its files are twin://{name}/…\n\
                 {LOCK_FILENAME} changed. Keep it in version control.\n\
                 If it declares datasets, `luncosim twin fetch` downloads them."
            );
            Ok(true)
        }
        Command::Update {
            names,
            dry_run,
            accept_new,
        } => {
            let cache = lunco_storage::cache_dir();
            let update = update(twin, &cache, &names, dry_run, accept_new, starting)?;
            print_downloads(&update.fetched);
            for change in &update.changes {
                println!("{}", change_line(change));
            }
            for note in &update.notes {
                println!("{note}");
            }
            match (update.changes.is_empty(), dry_run) {
                (true, _) => println!("Nothing to change."),
                (false, true) => println!("Nothing was changed, because of --dry-run."),
                (false, false) => {
                    println!("{LOCK_FILENAME} changed. Keep it in version control.");
                    println!("`luncosim twin fetch` downloads datasets that are new.");
                }
            }
            Ok(true)
        }
        Command::Pin { name, accept_new } => {
            let cache = lunco_storage::cache_dir();
            let pinned = pin(twin, &cache, &name, accept_new, starting)?;
            print_downloads(&pinned.fetched);
            println!(
                "`{name}` is now commit {} of {}, for everybody who uses this Twin.",
                pinned.commit, pinned.address
            );
            println!("{MANIFEST_FILENAME} and {LOCK_FILENAME} changed. Commit both.");
            if let Some(folder) = pinned.override_removed {
                println!(
                    "It is no longer the folder {} here. To work on that again: luncosim twin \
                     override {name} {}",
                    folder.display(),
                    folder.display()
                );
            }
            Ok(true)
        }
        Command::Fetch { accept_new, data } => {
            let root = find_twin_root(twin)?;
            let fetched = fetch(&root, &lunco_storage::cache_dir(), accept_new, starting)?;
            print_downloads(&fetched);
            if fetched.lock_changed {
                println!("{LOCK_FILENAME} changed. Keep it in version control.");
            }
            for folder in downloaded_twins(&fetched.graph).iter().filter(|_| data) {
                let Some(datasets) = datasets else {
                    println!("This build does not download datasets.");
                    break;
                };
                datasets(folder).map_err(|message| DependencyEditError {
                    code: "twin-dataset-not-fetched",
                    message,
                })?;
            }
            status(&root, false)
        }
        Command::Status { json } => status(&find_twin_root(twin)?, json),
        Command::Override { name, folder } => {
            let folder = set_override(twin, &name, &folder)?;
            println!(
                "`{name}` is {} on this computer. Undo: luncosim twin override {name} --remove",
                folder.display()
            );
            Ok(true)
        }
        Command::RemoveOverrides(name) => {
            let removed = remove_overrides(twin, name.as_deref())?;
            if removed.is_empty() {
                println!("There are no overrides.");
            }
            for name in removed {
                println!("Removed the override of `{name}`.");
            }
            Ok(true)
        }
        Command::ListOverrides => {
            let overrides = read_project_overrides(&find_twin_root(twin)?).map_err(|message| {
                DependencyEditError {
                    code: "twin-dependency-overrides-unreadable",
                    message,
                }
            })?;
            if overrides.is_empty() {
                println!("There are no overrides.");
            }
            for (name, folder) in overrides {
                println!("{name}  {}", folder.display());
            }
            Ok(true)
        }
    }
}

fn starting(request: &SourceRequest) {
    println!("Downloading {request} …");
}

fn print_downloads(fetched: &Fetched) {
    for (request, download) in &fetched.downloaded {
        println!("Downloaded  {request}, {}", download.id);
        if !download.left_out.is_empty() {
            println!(
                "  Left out, because links and submodules are not followed: {}",
                download.left_out.join(", ")
            );
        }
    }
}

fn change_line(change: &Change) -> String {
    let show = |source: &Option<LockedSource>| match source {
        Some(LockedSource {
            id,
            version: Some(version),
            ..
        }) => format!("{version} ({id})"),
        Some(source) => source.id.clone(),
        None => "not used".to_owned(),
    };
    format!(
        "{}: {} → {}",
        change.request,
        show(&change.before),
        show(&change.after)
    )
}

fn status(root: &Path, json: bool) -> Result<bool, DependencyEditError> {
    let manifest =
        TwinManifest::read(&root.join(MANIFEST_FILENAME)).map_err(|error| DependencyEditError {
            code: "twin-unreadable",
            message: error.to_string(),
        })?;
    let rows = TwinDependencies::resolve(root, &manifest).status(&manifest.name);
    if json {
        #[derive(serde::Serialize)]
        struct Report<'a> {
            twin: &'a str,
            root: &'a Path,
            dependencies: &'a [DependencyStatus],
        }
        let report = serde_json::to_string_pretty(&Report {
            twin: &manifest.name,
            root,
            dependencies: &rows,
        })
        .map_err(|error| DependencyEditError {
            code: "twin-status-not-printable",
            message: error.to_string(),
        })?;
        println!("{report}");
    } else if rows.is_empty() {
        println!("{} uses no other Twin.", manifest.name);
    } else {
        println!("{} uses:", manifest.name);
        for row in &rows {
            println!("  {}", status_line(row));
        }
    }
    Ok(rows.iter().all(|row| row.problem.is_none()))
}

fn status_line(row: &DependencyStatus) -> String {
    let address = &row.address;
    match (&row.message, &row.folder) {
        (Some(message), _) => {
            format!(
                "✗ {address}  [{}] {message}",
                row.problem.unwrap_or_default()
            )
        }
        (None, folder) => {
            let mut line = format!(
                "✓ {address}  {} {}  {}",
                row.twin.as_deref().unwrap_or_default(),
                row.version.as_deref().unwrap_or_default(),
                folder.as_deref().unwrap_or(Path::new("")).display()
            );
            if let (Some(source), Some(revision)) = (&row.source, &row.revision) {
                line.push_str(&format!("  ({source}, {revision})"));
            }
            if let Some(source) = row.overridden_by {
                line.push_str(&format!("  (override: {source})"));
            }
            line
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_line(line: &str) -> Result<(Command, PathBuf), String> {
        parse(&line.split(' ').map(str::to_owned).collect::<Vec<_>>())
    }

    #[test]
    fn arguments_name_one_action() {
        assert_eq!(
            parse_line("add ../griffin --name lander --twin site"),
            Ok((
                Command::Add {
                    folder: "../griffin".into(),
                    name: Some("lander".into()),
                    add_uuid: false
                },
                "site".into()
            ))
        );
        assert_eq!(
            parse_line("override lander --remove"),
            Ok((Command::RemoveOverrides(Some("lander".into())), ".".into()))
        );
        assert_eq!(
            parse_line("fetch --no-data --yes"),
            Ok((
                Command::Fetch {
                    accept_new: true,
                    data: false
                },
                ".".into()
            ))
        );
        let (command, _) = parse_line("add https://a.org/b --version 1.2.0 --yes").unwrap();
        assert!(matches!(
            command,
            Command::AddSource { source, accept_new: true } if source.version.as_deref() == Some("1.2.0")
        ));
        assert_eq!(
            parse_line("update a b+c --dry-run"),
            Ok((
                Command::Update {
                    names: vec!["a".into(), "b+c".into()],
                    dry_run: true,
                    accept_new: false
                },
                ".".into()
            ))
        );
        for wrong in [
            "",
            "add ../x --rev v1",
            "add https://a.org/b --add-uuid",
            "pin",
            "pin a b",
            "update --json",
            "fetch griffin",
            "fetch --json",
            "remove x",
            "add",
            "add a b",
            "status --name x",
            "override lander",
            "override lander ../x --remove",
            "add ../x --twin",
        ] {
            assert!(parse_line(wrong).is_err(), "{wrong}");
        }
    }
}
