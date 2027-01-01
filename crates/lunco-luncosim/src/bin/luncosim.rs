//! The LunCoSim process entry point. GUI composition is delegated to
//! `lunco-luncosim-ui`; the headless `luncosim-server` uses the runtime
//! package directly.

#![cfg_attr(all(windows, feature = "ui"), windows_subsystem = "windows")]

#[cfg(not(target_arch = "wasm32"))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() -> lunco_luncosim_core::AppExit {
    // The JavaScript bindings start the module, and so `main`, on every thread
    // of the page. A thread gets its work from the page.
    #[cfg(target_family = "wasm")]
    if !lunco_wasm_thread::is_page() {
        return lunco_luncosim_core::AppExit::Success;
    }

    #[cfg(all(windows, feature = "ui"))]
    lunco_luncosim_ui::initialize_windows_console();

    #[cfg(not(target_family = "wasm"))]
    if std::env::args_os().any(|argument| argument.to_str().is_none()) {
        eprintln!("luncosim: command-line arguments must be valid Unicode");
        std::process::exit(2);
    }
    // The updater package owns the Velopack process hook. It must see the original
    // process before CLI dispatch. It does not perform the GitHub update check;
    // that remains an explicit native GUI operation in the Updates menu.
    #[cfg(all(feature = "ui", feature = "updates", not(target_arch = "wasm32")))]
    lunco_updater::initialize_velopack();

    // The command line can replace a used Twin for this run. Every mode below
    // reads Twins, so the flags are read before any of them starts.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if let Err(error) = lunco_luncosim_runtime::admit_twin_overrides(&args) {
            eprintln!("luncosim: {error}");
            std::process::exit(2);
        }
        // `luncosim twin …` reads or changes the Twins that a Twin uses. It has a
        // `--version` of its own, so it comes before the one of the program.
        if args.first().is_some_and(|arg| arg == "twin") {
            std::process::exit(lunco_luncosim_runtime::run_twin_command(&args[1..]));
        }
        // `luncosim run FILE.rhai …` runs a Rhai tool and exits; no app is built.
        // The arguments after the file are the tool's own, so it comes before
        // the modes that search every argument for their name.
        if args.first().is_some_and(|arg| arg == "run") {
            std::process::exit(lunco_rhai_run::run(
                &args[1..],
                lunco_scene_validation::layer_text::check_usd_text,
            ));
        }
    }

    #[cfg(not(target_family = "wasm"))]
    if lunco_luncosim_core::print_version_if_requested() {
        return lunco_luncosim_core::AppExit::Success;
    }

    // `luncosim datasets …` downloads, prepares or lists the datasets of a Twin
    // and exits; no app is built. The modes below search every argument for
    // their name, so this one is matched first: a Twin folder may be named `test`.
    #[cfg(not(target_arch = "wasm32"))]
    if std::env::args().nth(1).as_deref() == Some("datasets") {
        #[cfg(feature = "datasets")]
        {
            let args: Vec<String> = std::env::args().skip(2).collect();
            std::process::exit(lunco_assets::cli_datasets::run(&args));
        }
        #[cfg(not(feature = "datasets"))]
        {
            eprintln!("luncosim datasets needs a build with the `datasets` feature");
            std::process::exit(2);
        }
    }

    #[cfg(not(target_family = "wasm"))]
    if std::env::args()
        .skip(1)
        .any(|a| a == "test" || a == "test-component" || a == "test-twin")
    {
        std::process::exit(lunco_scene_runner::run() as i32);
    }

    // `luncosim rhai [...]` is a client mode: talk to an already-running
    // instance over its `--api` port instead of opening a second window.
    #[cfg(not(target_family = "wasm"))]
    if let Some(code) = lunco_rhai_repl::run_if_requested() {
        std::process::exit(code);
    }

    // `luncosim sun …` answers from the ephemeris and exits; no app is built.
    #[cfg(not(target_arch = "wasm32"))]
    if std::env::args().nth(1).as_deref() == Some("sun") {
        let args: Vec<String> = std::env::args().skip(2).collect();
        match sun_report(&args) {
            Ok(report) => {
                println!("{report}");
                std::process::exit(0);
            }
            Err(error) => {
                eprintln!("luncosim sun: {error}\n{SUN_USAGE}");
                std::process::exit(2);
            }
        }
    }

    // `luncosim --validate <path>…` is a one-shot pre-flight. It must run before
    // the app is built, so validation never opens a window or initializes GPU.
    #[cfg(not(target_family = "wasm"))]
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if let Some(pos) = args.iter().position(|a| a == "--validate") {
            let paths: Vec<String> = args[pos + 1..]
                .iter()
                .take_while(|a| !a.starts_with("--"))
                .cloned()
                .collect();
            if paths.is_empty() {
                eprintln!(
                    "--validate needs at least one path (.mo/.usda/.sysml/.kerml/.wesl/.rhai)"
                );
                std::process::exit(2);
            }
            // The app is intentionally not constructed for pre-flight. Resolve
            // the same authored application policy manifest used at startup,
            // but keep its derived registry local to this one-shot command.
            let hooks = match lunco_scripting_rhai_world::policy::load_preflight_hooks() {
                Ok(hooks) => hooks,
                Err(error) => {
                    eprintln!("--validate cannot load application policies: {error}");
                    std::process::exit(1);
                }
            };
            let functions = match lunco_scene_runner::preflight_script_functions(&hooks) {
                Ok(functions) => functions,
                Err(error) => {
                    eprintln!("--validate cannot build the scripting engine: {error}");
                    std::process::exit(1);
                }
            };
            #[cfg(feature = "ui")]
            let shaders: Option<lunco_scene_validation::shader_check::ShaderCheck> =
                Some(lunco_luncosim_ui::check_shaders);
            #[cfg(not(feature = "ui"))]
            let shaders = None;
            std::process::exit(lunco_scene_validation::validate::run_cli(
                &hooks, &functions, &paths, shaders,
            ));
        }
    }

    // Every argument of a launch is a launch option or the value of one. The
    // check runs before anything is built, so a refused launch and `--help`
    // never open a window, start the GPU or load a scene.
    #[cfg(not(target_family = "wasm"))]
    {
        use lunco_luncosim_core::launch_options;
        let build = launch_options::Build {
            ui: cfg!(feature = "ui"),
            offscreen: cfg!(all(feature = "ui", feature = "api-transport")),
            ..lunco_luncosim_runtime::launch_build()
        };
        if let Some(exit) = launch_options::answer_launch(launch_options::Command::Luncosim, &build)
        {
            return exit;
        }
    }
    lunco_luncosim::run()
}

#[cfg(not(target_arch = "wasm32"))]
const SUN_USAGE: &str =
    "usage: luncosim sun --lat DEG --lon DEG --utc YYYY-MM-DDTHH:MM:SSZ [--body moon|earth]";

/// Where the Sun stands over a place at a UTC moment, and the epoch to author.
#[cfg(not(target_arch = "wasm32"))]
fn sun_report(args: &[String]) -> Result<String, String> {
    let (mut lat, mut lon, mut utc, mut body) = (None, None, None, 301);
    let mut args = args.iter();
    while let Some(name) = args.next() {
        let value = args.next().ok_or_else(|| format!("{name} needs a value"))?;
        let degrees = |limit: f64| {
            value
                .parse::<f64>()
                .ok()
                .filter(|degrees| degrees.abs() <= limit)
                .ok_or_else(|| format!("{name} needs degrees within ±{limit}, got '{value}'"))
        };
        match name.as_str() {
            "--lat" => lat = Some(degrees(90.0)?),
            "--lon" => lon = Some(degrees(360.0)?),
            "--utc" => utc = Some(value),
            "--body" => {
                body = match value.as_str() {
                    "moon" => 301,
                    "earth" => 399,
                    _ => return Err(format!("--body is moon or earth, got '{value}'")),
                }
            }
            _ => return Err(format!("unknown option '{name}'")),
        }
    }
    let (Some(lat), Some(lon), Some(utc)) = (lat, lon, utc) else {
        return Err("--lat, --lon and --utc are required".to_owned());
    };
    let epoch_jd = lunco_time::utc_string_to_tdb_jd(utc)
        .map_err(|error| format!("--utc '{utc}' is not a UTC date and time: {error}"))?;
    let site = lunco_celestial_ephemeris::Geodetic::new(lat, lon, 0.0);
    let (azimuth, elevation) =
        lunco_celestial_ephemeris::sun_azimuth_elevation_deg(body, &site, epoch_jd)
            .ok_or("the ephemeris has no Sun position for that date")?;
    Ok(format!(
        "azimuth {azimuth:.3} deg (clockwise from north)\n\
         elevation {elevation:.3} deg\n\
         lunco:time:epochJd = {epoch_jd:.9}"
    ))
}
