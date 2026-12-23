//! `luncosim test-twin --twin <PATH>`: one pass/fail answer for a whole Twin.
//!
//! The suite runs the `ValidateTwin` preflight, then every `[verification]`
//! case of the Twin manifest. Each case runs in its own `luncosim test --scene
//! <scene> --verification <name>` process, so a case gets the exact production
//! scene-test path and cannot leak state into the next one. The summary names
//! the engine build that produced it.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Flags forwarded unchanged to every case process.
const FORWARDED: &[&str] = &[
    "--max-ticks",
    "--tick-hz",
    "--threads",
    "--jitter",
    "--seed",
    "--readiness-timeout",
];

/// Flags without a value, forwarded unchanged to every case process.
const FORWARDED_SWITCHES: &[&str] = &["--datasets"];

/// The verdict of one case process, read from its exit code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaseVerdict {
    Pass,
    Fail,
    NoVerdict,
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
        }
    }
}

fn usage() -> &'static str {
    "\
luncosim test-twin — run a Twin's preflight and every [verification] case.

USAGE:
    luncosim test-twin --twin <PATH> [--max-ticks N] [--tick-hz HZ] [--threads N]
               [--jitter FRAC] [--seed U64] [--readiness-timeout SECS]
               [--datasets]

    --twin PATH   REQUIRED. Twin folder whose twin.toml declares [verification] cases.
    Other flags are forwarded to each `luncosim test` case process.

EXIT CODES:
    0  the preflight passed and every case emitted PASS
    1  the preflight or any case failed, or a case gave no verdict
    2  bad arguments, or the Twin declares no verification case"
}

struct SuiteArgs {
    twin: PathBuf,
    forwarded: Vec<String>,
}

fn parse(args: &[String]) -> Result<SuiteArgs, String> {
    let mut twin = None;
    let mut forwarded = Vec::new();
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
    let cases = twin.verification_cases().to_vec();
    if cases.is_empty() {
        eprintln!(
            "Twin `{}` declares no [verification] case; nothing to run",
            twin.display_name()
        );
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

    // Preflight runs without an application, with the same authored policies
    // as `luncosim --validate <dir>`.
    let hooks = match lunco_scripting_rhai_world::policy::load_preflight_hooks() {
        Ok(hooks) => hooks,
        Err(error) => {
            eprintln!("cannot load application policies: {error}");
            return 1;
        }
    };
    let preflight = lunco_scene_validation::validate::validate_twin(
        &hooks,
        &lunco_tools::ToolRegistry::default(),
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

    let mut failed = !preflight.ok;
    let mut passed = 0;
    for case in &cases {
        let verdict = run_case(&executable, &twin.root, case, &suite.forwarded);
        failed |= verdict != CaseVerdict::Pass;
        passed += usize::from(verdict == CaseVerdict::Pass);
    }
    println!(
        "luncosim test-twin {}  {} of {} cases passed{}",
        if failed { "FAIL" } else { "PASS" },
        passed,
        cases.len(),
        if preflight.ok {
            ""
        } else {
            "; preflight failed"
        }
    );
    u8::from(failed)
}

fn run_case(
    executable: &Path,
    root: &Path,
    case: &lunco_twin::VerificationCase,
    forwarded: &[String],
) -> CaseVerdict {
    let scene = root.join(&case.scene);
    let output = Command::new(executable)
        .arg("test")
        .arg("--scene")
        .arg(&scene)
        .arg("--verification")
        .arg(&case.name)
        .args(forwarded)
        .stdin(Stdio::null())
        .output();
    let output = match output {
        Ok(output) => output,
        Err(error) => {
            println!("  NO-VERDICT  {}  could not start: {error}", case.name);
            return CaseVerdict::NoVerdict;
        }
    };
    let verdict = CaseVerdict::of(output.status.code());
    println!(
        "  {}  {}  ({})",
        verdict.as_str(),
        case.name,
        case.scene.display()
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    for line in verdict_lines(&stdout)
        .into_iter()
        .chain(verdict_lines(&stderr))
    {
        println!("      {}", line.trim());
    }
    verdict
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
    fn a_case_verdict_is_its_exit_code() {
        assert_eq!(CaseVerdict::of(Some(0)), CaseVerdict::Pass);
        assert_eq!(CaseVerdict::of(Some(1)), CaseVerdict::Fail);
        assert_eq!(CaseVerdict::of(Some(2)), CaseVerdict::NoVerdict);
        assert_eq!(CaseVerdict::of(None), CaseVerdict::NoVerdict);
    }
}
