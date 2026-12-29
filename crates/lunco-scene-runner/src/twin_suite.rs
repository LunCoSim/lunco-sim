//! `luncosim test-twin --twin <PATH>`: one pass/fail answer for a whole Twin.
//!
//! The suite runs the `ValidateTwin` preflight, then every `[verification]`
//! case of the Twin manifest. Each case runs in its own `luncosim test --scene
//! <scene> --verification <name>` process, so a case gets the exact production
//! scene-test path and cannot leak state into the next one. Cases may run side
//! by side (`--jobs`); each writes its whole output to its own log file, and the
//! results are printed in the manifest's order. The summary names the engine
//! build that produced it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Flags forwarded unchanged to every case process.
const FORWARDED: &[&str] = &[
    "--max-ticks",
    "--tick-hz",
    "--threads",
    "--jitter",
    "--seed",
    "--readiness-timeout",
    lunco_twin::overrides::OVERRIDE_FLAG,
];

/// Flags without a value, forwarded unchanged to every case process.
const FORWARDED_SWITCHES: &[&str] = &["--datasets", lunco_twin::overrides::NO_OVERRIDES_FLAG];

/// The verdict of one case process, read from its exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaseVerdict {
    Pass,
    Fail,
    NoVerdict,
    /// The case was stopped at `--case-timeout`.
    Timeout,
}

impl CaseVerdict {
    fn of(code: Option<i32>) -> Self {
        match code {
            Some(0) => Self::Pass,
            Some(1) => Self::Fail,
            _ => Self::NoVerdict,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::NoVerdict => "NO-VERDICT",
            Self::Timeout => "TIMEOUT",
        }
    }
}

fn usage() -> &'static str {
    "\
luncosim test-twin — run a Twin's preflight and every [verification] case.

USAGE:
    luncosim test-twin --twin <PATH> [--case TEXT]... [--jobs N] [--case-timeout SECS]
               [--logs DIR] [--max-ticks N] [--tick-hz HZ] [--threads N]
               [--jitter FRAC] [--seed U64] [--readiness-timeout SECS]
               [--datasets] [--twin-override NAME=FOLDER]... [--no-twin-overrides]

    --twin PATH          REQUIRED. Twin folder whose twin.toml declares [verification] cases.
    --case TEXT          Run only the cases whose name contains TEXT. May be repeated.
    --jobs N             Run N cases side by side (default 1).
    --case-timeout SECS  Stop a case that is still running after SECS seconds of
                         wall time and count it as TIMEOUT (default: no limit).
    --logs DIR           Folder for one log file per case (default: a new folder
                         in the system's temporary directory).
    Other flags are forwarded to each `luncosim test` case process.

EXIT CODES:
    0  the preflight passed and every selected case emitted PASS
    1  the preflight or any case failed, gave no verdict, or timed out
    2  bad arguments, the Twin declares no verification case, or --case selects none"
}

struct SuiteArgs {
    twin: PathBuf,
    forwarded: Vec<String>,
    /// Name parts; a case runs when its name contains any of them. Empty: all.
    cases: Vec<String>,
    jobs: usize,
    case_timeout: Option<Duration>,
    logs: Option<PathBuf>,
}

impl SuiteArgs {
    fn selects(&self, case: &lunco_twin::VerificationCase) -> bool {
        self.cases.is_empty()
            || self
                .cases
                .iter()
                .any(|part| case.name.contains(part.as_str()))
    }
}

fn parse(args: &[String]) -> Result<SuiteArgs, String> {
    let mut twin = None;
    let mut forwarded = Vec::new();
    let mut cases = Vec::new();
    let mut jobs = 1;
    let mut case_timeout = None;
    let mut logs = None;
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let value = || {
            args.get(i + 1)
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match flag {
            "test-twin" => i += 1,
            "-h" | "--help" => {
                println!("{}", usage());
                std::process::exit(0);
            }
            "--twin" => {
                twin = Some(PathBuf::from(value()?));
                i += 2;
            }
            "--case" => {
                cases.push(value()?);
                i += 2;
            }
            "--jobs" => {
                jobs = value()?
                    .parse::<usize>()
                    .ok()
                    .filter(|jobs| *jobs > 0)
                    .ok_or("--jobs needs a whole number of 1 or more")?;
                i += 2;
            }
            "--case-timeout" => {
                case_timeout = Some(
                    value()?
                        .parse::<f64>()
                        .ok()
                        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
                        .map(Duration::from_secs_f64)
                        .ok_or("--case-timeout needs a number of seconds above 0")?,
                );
                i += 2;
            }
            "--logs" => {
                logs = Some(PathBuf::from(value()?));
                i += 2;
            }
            _ if FORWARDED.contains(&flag) => {
                forwarded.extend([flag.to_owned(), value()?]);
                i += 2;
            }
            _ if FORWARDED_SWITCHES.contains(&flag) => {
                forwarded.push(flag.to_owned());
                i += 1;
            }
            other => {
                return Err(format!(
                    "unknown test-twin argument `{other}`\n\n{}",
                    usage()
                ));
            }
        }
    }
    Ok(SuiteArgs {
        twin: twin.ok_or_else(|| format!("test-twin requires --twin <PATH>\n\n{}", usage()))?,
        forwarded,
        cases,
        jobs,
        case_timeout,
        logs,
    })
}

/// The verdict and detail lines a case process printed.
fn verdict_lines(output: &str) -> Vec<&str> {
    output
        .lines()
        .filter(|line| {
            let line = line.trim_start();
            line.starts_with("luncosim test ") || line.starts_with("verification selection failed")
        })
        .collect()
}

/// Name every local folder that replaces a declared Twin, so that a result shows
/// what was tested. `path` is the Twin or a file of it.
pub(crate) fn print_overrides(path: &std::path::Path) {
    let Some(root) = path
        .ancestors()
        .find(|folder| folder.join(lunco_twin::MANIFEST_FILENAME).is_file())
    else {
        return;
    };
    // A Twin that cannot be read fails where it is opened.
    let Ok(dependencies) = lunco_twin::TwinDependencies::read(root) else {
        return;
    };
    for row in dependencies.status("") {
        if let (Some(source), Some(folder)) = (row.overridden_by, row.folder) {
            println!(
                "luncosim test uses override  {}={}  from={source}",
                row.address,
                folder.display()
            );
        }
    }
}

/// Run the suite and return the process exit code.
pub(crate) fn run() -> u8 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let suite = match parse(&args) {
        Ok(suite) => suite,
        Err(error) => {
            eprintln!("{error}");
            return 2;
        }
    };
    let twin = match lunco_twin::TwinMode::open(&suite.twin) {
        Ok(lunco_twin::TwinMode::Twin(twin) | lunco_twin::TwinMode::Folder(twin)) => twin,
        Ok(lunco_twin::TwinMode::Orphan(path)) => {
            eprintln!(
                "test-twin requires a Twin folder; `{}` is a file",
                path.display()
            );
            return 2;
        }
        Err(error) => {
            eprintln!("cannot open Twin `{}`: {error}", suite.twin.display());
            return 2;
        }
    };
    let declared = twin.verification_cases();
    if declared.is_empty() {
        eprintln!(
            "Twin `{}` declares no [verification] case; nothing to run",
            twin.display_name()
        );
        return 2;
    }
    let cases: Vec<_> = declared
        .iter()
        .filter(|case| suite.selects(case))
        .cloned()
        .collect();
    if cases.is_empty() {
        eprintln!(
            "--case selects none of the {} cases of Twin `{}`: {}",
            declared.len(),
            twin.display_name(),
            declared
                .iter()
                .map(|case| case.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        return 2;
    }
    let logs = suite.logs.clone().unwrap_or_else(|| {
        std::env::temp_dir().join(format!("luncosim-test-twin-{}", std::process::id()))
    });
    if let Err(error) = std::fs::create_dir_all(&logs) {
        eprintln!("cannot create the log folder `{}`: {error}", logs.display());
        return 2;
    }
    let executable = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("cannot locate the luncosim executable: {error}");
            return 2;
        }
    };

    println!(
        "luncosim test-twin  twin={}  engine={} ({})  library=LunCo bundled with engine {}",
        twin.display_name(),
        lunco_luncosim_core::PRODUCT_VERSION,
        lunco_luncosim_core::GIT_SHA,
        lunco_luncosim_core::PRODUCT_VERSION,
    );

    print_overrides(&twin.root);

    // Preflight runs without an application, with the same authored policies
    // as `luncosim --validate <dir>`.
    let hooks = match lunco_scripting_rhai_world::policy::load_preflight_hooks() {
        Ok(hooks) => hooks,
        Err(error) => {
            eprintln!("cannot load application policies: {error}");
            return 1;
        }
    };
    let functions = match crate::preflight_script_functions(&hooks) {
        Ok(functions) => functions,
        Err(error) => {
            eprintln!("cannot build the scripting engine: {error}");
            return 1;
        }
    };
    let preflight = lunco_scene_validation::validate::validate_twin(
        &hooks,
        &lunco_tools::ToolRegistry::default(),
        &functions,
        &twin.root.to_string_lossy(),
        "warn",
    );
    println!(
        "  {}  preflight  ValidateTwin ({} scenes)",
        if preflight.ok { "PASS" } else { "FAIL" },
        preflight.scenes.len()
    );
    for error in &preflight.errors {
        println!("      error: {error}");
    }

    let started = Instant::now();
    let mut failed = !preflight.ok;
    let mut passed = 0;
    let next = AtomicUsize::new(0);
    let (done, results) = mpsc::channel();
    std::thread::scope(|workers| {
        for _ in 0..suite.jobs.min(cases.len()) {
            let done = done.clone();
            let (next, cases, suite, logs) = (&next, &cases, &suite, &logs);
            let (executable, root) = (&executable, &twin.root);
            workers.spawn(move || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(case) = cases.get(index) else { break };
                    let result = run_case(executable, root, case, suite, logs);
                    if done.send((index, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(done);
        // Print in the manifest's order, each case as soon as it and every
        // case before it has finished.
        let mut finished: Vec<Option<CaseResult>> = cases.iter().map(|_| None).collect();
        let mut printed = 0;
        for (index, result) in results {
            finished[index] = Some(result);
            while let Some(result) = finished.get(printed).and_then(Option::as_ref) {
                result.print(&cases[printed]);
                failed |= result.verdict != CaseVerdict::Pass;
                passed += usize::from(result.verdict == CaseVerdict::Pass);
                printed += 1;
            }
        }
    });
    println!(
        "luncosim test-twin {}  {} of {} cases passed in {:.0} s{}  logs={}",
        if failed { "FAIL" } else { "PASS" },
        passed,
        cases.len(),
        started.elapsed().as_secs_f64(),
        if preflight.ok {
            ""
        } else {
            "; preflight failed"
        },
        logs.display()
    );
    u8::from(failed)
}

/// What one case process did.
struct CaseResult {
    verdict: CaseVerdict,
    wall: Duration,
    log: PathBuf,
    /// Why there is no verdict from the process itself.
    note: Option<String>,
}

impl CaseResult {
    fn print(&self, case: &lunco_twin::VerificationCase) {
        println!(
            "  {}  {}  ({})  {:.1} s  log={}",
            self.verdict.as_str(),
            case.name,
            case.scene.display(),
            self.wall.as_secs_f64(),
            self.log.display()
        );
        if let Some(note) = &self.note {
            println!("      {note}");
        }
        let output = std::fs::read(&self.log).unwrap_or_default();
        for line in verdict_lines(&String::from_utf8_lossy(&output)) {
            println!("      {}", line.trim());
        }
    }
}

/// A file name for a case's log: its name with every character that is not a
/// letter, a digit, `-` or `.` replaced.
fn log_name(case: &str) -> String {
    let name: String = case
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{name}.log")
}

fn run_case(
    executable: &Path,
    root: &Path,
    case: &lunco_twin::VerificationCase,
    suite: &SuiteArgs,
    logs: &Path,
) -> CaseResult {
    let started = Instant::now();
    let log = logs.join(log_name(&case.name));
    let no_verdict = |note: String| CaseResult {
        verdict: CaseVerdict::NoVerdict,
        wall: started.elapsed(),
        log: log.clone(),
        note: Some(note),
    };
    let output = match std::fs::File::create(&log).and_then(|out| Ok((out.try_clone()?, out))) {
        Ok(output) => output,
        Err(error) => return no_verdict(format!("could not write the log: {error}")),
    };
    let child = Command::new(executable)
        .arg("test")
        .arg("--scene")
        .arg(root.join(&case.scene))
        .arg("--verification")
        .arg(&case.name)
        .args(&suite.forwarded)
        .stdin(Stdio::null())
        .stdout(output.0)
        .stderr(output.1)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => return no_verdict(format!("could not start: {error}")),
    };
    let deadline = suite.case_timeout.map(|limit| started + limit);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if deadline.is_some_and(|deadline| Instant::now() >= deadline) => {
                let _ = child.kill();
                let _ = child.wait();
                return CaseResult {
                    verdict: CaseVerdict::Timeout,
                    wall: started.elapsed(),
                    log,
                    note: Some("stopped at --case-timeout".to_owned()),
                };
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => return no_verdict(format!("could not wait for the case: {error}")),
        }
    };
    CaseResult {
        verdict: CaseVerdict::of(status.code()),
        wall: started.elapsed(),
        log,
        note: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_only_case_flags_and_requires_a_twin() {
        let args = |list: &[&str]| list.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        let parsed = parse(&args(&["test-twin", "--twin", "t", "--max-ticks", "9"])).unwrap();
        assert_eq!(parsed.twin, PathBuf::from("t"));
        assert_eq!(parsed.forwarded, ["--max-ticks", "9"]);
        let parsed = parse(&args(&["test-twin", "--datasets", "--twin", "t"])).unwrap();
        assert_eq!(parsed.twin, PathBuf::from("t"));
        assert_eq!(parsed.forwarded, ["--datasets"]);
        assert!(parse(&args(&["test-twin"])).is_err());
        assert!(parse(&args(&["test-twin", "--twin", "t", "--scene", "x"])).is_err());
    }

    #[test]
    fn suite_options_select_cases_and_bound_them() {
        let args = |list: &[&str]| list.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
        let parsed = parse(&args(&[
            "test-twin",
            "--twin",
            "t",
            "--case",
            "Orbit",
            "--jobs",
            "6",
            "--case-timeout",
            "90",
            "--logs",
            "out",
        ]))
        .unwrap();
        assert_eq!(parsed.cases, ["Orbit"]);
        assert_eq!(parsed.jobs, 6);
        assert_eq!(parsed.case_timeout, Some(Duration::from_secs(90)));
        assert_eq!(parsed.logs, Some(PathBuf::from("out")));
        assert!(parsed.forwarded.is_empty());
        for bad in [["--jobs", "0"], ["--jobs", "x"], ["--case-timeout", "0"]] {
            assert!(parse(&args(&["test-twin", "--twin", "t", bad[0], bad[1]])).is_err());
        }
        assert_eq!(
            log_name("Starship::OrbitReached"),
            "Starship__OrbitReached.log"
        );
    }

    #[test]
    fn a_case_verdict_is_its_exit_code() {
        assert_eq!(CaseVerdict::of(Some(0)), CaseVerdict::Pass);
        assert_eq!(CaseVerdict::of(Some(1)), CaseVerdict::Fail);
        assert_eq!(CaseVerdict::of(Some(2)), CaseVerdict::NoVerdict);
        assert_eq!(CaseVerdict::of(None), CaseVerdict::NoVerdict);
    }
}
