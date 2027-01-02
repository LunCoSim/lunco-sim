//! The launch options of `luncosim` and `luncosim-server`.
//!
//! [`LAUNCH_OPTIONS`] is the one list of every option a launch takes: its
//! names, whether a value follows it, the hosts that use it, the build feature
//! it needs and its help text. [`check`] refuses a command line that has an
//! argument the list does not know, and [`help`] prints the list. The value of
//! an option is parsed by the crate that owns that value.
//!
//! The `run`, `test`, `test-component`, `test-twin` and `rhai` subcommands and
//! `--validate` have their own arguments; the launcher dispatches them before
//! it checks the launch options.

use std::fmt;

use crate::AppExit;

/// A way the simulator runs. The options choose it: `luncosim` opens the
/// window, `luncosim --offscreen` renders without one, `luncosim --no-ui` runs
/// without a GPU, and `luncosim-server` is the headless launcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    /// The window application.
    Window,
    /// `--offscreen`: the GPU without a window.
    Offscreen,
    /// `luncosim --no-ui`: no window and no GPU.
    Headless,
    /// The `luncosim-server` launcher.
    Server,
}

impl Host {
    /// The option that selects this host, when one does.
    fn selector(self) -> Option<&'static str> {
        match self {
            Self::Offscreen => Some("--offscreen"),
            Self::Headless => Some("--no-ui"),
            Self::Window | Self::Server => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Window => "the window",
            Self::Offscreen => "--offscreen",
            Self::Headless => "--no-ui",
            Self::Server => "luncosim-server",
        }
    }
}

/// The launcher whose command line is checked. A command accepts the options
/// of each of its hosts, because its options are what select the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// `luncosim`: the window application, `--offscreen` and `--no-ui`.
    Luncosim,
    /// `luncosim-server`.
    Server,
}

impl Command {
    /// The name of the executable.
    pub fn name(self) -> &'static str {
        match self {
            Self::Luncosim => "luncosim",
            Self::Server => "luncosim-server",
        }
    }

    fn hosts(self) -> &'static [Host] {
        match self {
            Self::Luncosim => LUNCOSIM,
            Self::Server => &[Host::Server],
        }
    }
}

/// Whether a value follows an option.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arity {
    /// The option stands alone.
    Flag,
    /// The next argument is the option's value; the text names it in the help.
    Value(&'static str),
    /// The next argument is the option's value only when it is a port number.
    OptionalPort,
}

/// A part of the build that an option needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    /// The window application and its renderer.
    Ui,
    /// The windowless renderer of `--offscreen`.
    Offscreen,
    /// The HTTP command API.
    HttpApi,
    /// Multiplayer sessions.
    Networking,
    /// Dataset provisioning in a headless run.
    Datasets,
}

const FEATURES: &[Feature] = &[
    Feature::Ui,
    Feature::Offscreen,
    Feature::HttpApi,
    Feature::Networking,
    Feature::Datasets,
];

impl Feature {
    fn requirement(self) -> &'static str {
        match self {
            Self::Ui => "the `ui` feature",
            Self::Offscreen => "the `ui` and `api-transport` features",
            Self::HttpApi => "the `transport-http` feature",
            Self::Networking => "the `networking` feature",
            Self::Datasets => "the `datasets` feature",
        }
    }
}

/// What the running executable was built with: the features that decide which
/// options are available, and the default ports the help names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Build {
    /// The window application is compiled in.
    pub ui: bool,
    /// `--offscreen` is compiled in.
    pub offscreen: bool,
    /// The HTTP command API is compiled in.
    pub http_api: bool,
    /// Multiplayer sessions are compiled in.
    pub networking: bool,
    /// Dataset provisioning is compiled in.
    pub datasets: bool,
    /// The port of `--api` without a value.
    pub default_api_port: u16,
    /// The port of `--host` without a value.
    pub default_host_port: u16,
}

impl Build {
    fn has(&self, feature: Feature) -> bool {
        match feature {
            Feature::Ui => self.ui,
            Feature::Offscreen => self.offscreen,
            Feature::HttpApi => self.http_api,
            Feature::Networking => self.networking,
            Feature::Datasets => self.datasets,
        }
    }
}

/// The heading an option is listed under in the help.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    /// Hosts, the API and the startup scene.
    General,
    /// The camera of the run.
    Camera,
    /// Start values of the startup scene.
    StartValues,
    /// Recordings.
    Recording,
    /// Multiplayer sessions.
    Networking,
    /// Rendering budget, pacing and diagnostics.
    Performance,
}

const SECTIONS: &[(Section, &str)] = &[
    (Section::General, "OPTIONS"),
    (Section::Camera, "CAMERA"),
    (Section::StartValues, "START VALUES"),
    (Section::Recording, "RECORDING"),
    (Section::Networking, "NETWORKING"),
    (Section::Performance, "PERFORMANCE"),
];

/// One launch option.
#[derive(Clone, Copy, Debug)]
pub struct LaunchOption {
    /// Every spelling, the long one last.
    pub names: &'static [&'static str],
    /// Whether a value follows.
    pub arity: Arity,
    /// `--name=value` in one argument is accepted as well.
    pub equals: bool,
    /// The hosts that use the option.
    pub hosts: &'static [Host],
    /// The build feature that reads the option, when it is not in every build.
    pub needs: Option<Feature>,
    /// Its heading in the help.
    pub section: Section,
    /// Its help text. `{api_port}` and `{host_port}` stand for the default
    /// ports of the build.
    pub help: &'static str,
}

impl LaunchOption {
    /// The long spelling.
    pub fn name(&self) -> &'static str {
        self.names[self.names.len() - 1]
    }

    fn accepted_by(&self, command: Command) -> bool {
        command.hosts().iter().any(|host| self.hosts.contains(host))
    }

    /// The names and the value as the help shows them.
    fn usage(&self) -> String {
        let names = self.names.join(", ");
        match self.arity {
            Arity::Flag => names,
            Arity::Value(value) => format!("{names} {value}"),
            Arity::OptionalPort => format!("{names} [PORT]"),
        }
    }

    /// The hosts of `command` that use the option, when not all of them do.
    /// The option that selects a host needs no note that it belongs to it.
    fn hosts_note(&self, command: Command) -> Option<String> {
        let all = command.hosts();
        let used: Vec<Host> = all
            .iter()
            .copied()
            .filter(|host| self.hosts.contains(host))
            .collect();
        if used.len() == all.len() {
            return None;
        }
        if let [host] = used.as_slice()
            && host
                .selector()
                .is_some_and(|selector| self.names.contains(&selector))
        {
            return None;
        }
        let labels: Vec<&str> = used.iter().map(|host| host.label()).collect();
        Some(format!("Used by: {}.", labels.join(", ")))
    }

    fn write_help(&self, command: Command, build: &Build, text: &mut String) {
        let indent = if self.names.len() == 1 { 8 } else { 4 };
        let label = format!("{:indent$}{}", "", self.usage());
        let mut lines: Vec<String> = self
            .help
            .lines()
            .map(|line| {
                line.replace("{api_port}", &build.default_api_port.to_string())
                    .replace("{host_port}", &build.default_host_port.to_string())
            })
            .collect();
        lines.extend(self.hosts_note(command));
        let mut lines = lines.into_iter();
        if label.chars().count() < HELP_COLUMN {
            let first = lines.next().unwrap_or_default();
            text.push_str(&format!("{label:<HELP_COLUMN$}{first}\n"));
        } else {
            text.push_str(&label);
            text.push('\n');
        }
        for line in lines {
            text.push_str(&format!("{:HELP_COLUMN$}{line}\n", ""));
        }
    }
}

/// The column at which the help text of an option starts.
const HELP_COLUMN: usize = 25;

const ALL: &[Host] = &[Host::Window, Host::Offscreen, Host::Headless, Host::Server];
const LUNCOSIM: &[Host] = &[Host::Window, Host::Offscreen, Host::Headless];
const RENDERED: &[Host] = &[Host::Window, Host::Offscreen];
const WINDOW: &[Host] = &[Host::Window];
const OFFSCREEN: &[Host] = &[Host::Offscreen];
const HEADLESS: &[Host] = &[Host::Headless, Host::Server];

const HELP_NAMES: &[&str] = &["-h", "--help"];

/// A positional argument that starts with this is an invite link: the window
/// application joins the session it names.
pub const DEEP_LINK_PREFIX: &str = "luncosim:";

/// Every launch option of `luncosim` and `luncosim-server`.
pub static LAUNCH_OPTIONS: &[LaunchOption] = &[
    LaunchOption {
        names: HELP_NAMES,
        arity: Arity::Flag,
        equals: false,
        hosts: ALL,
        needs: None,
        section: Section::General,
        help: "Print this help and exit.",
    },
    LaunchOption {
        names: &["-V", "--version"],
        arity: Arity::Flag,
        equals: false,
        hosts: ALL,
        needs: None,
        section: Section::General,
        help: "Print the version and build identity and exit.",
    },
    LaunchOption {
        names: &["--no-ui"],
        arity: Arity::Flag,
        equals: false,
        hosts: HEADLESS,
        needs: None,
        section: Section::General,
        help: "Run headless: no window and no GPU. Also via\n\
               LUNCO_NO_UI=1. luncosim-server always runs headless.",
    },
    LaunchOption {
        names: &["--api"],
        arity: Arity::OptionalPort,
        equals: false,
        hosts: ALL,
        needs: Some(Feature::HttpApi),
        section: Section::General,
        help: "Serve the HTTP command API (default port {api_port}). No\n\
               other option implies it: without --api there is no API\n\
               port.\n\
               POST /api/commands  {\"type\":\"ExecuteCommand\",\"command\":\"Name\",\"params\":{…}}",
    },
    LaunchOption {
        names: &["--scene"],
        arity: Arity::Value("PATH"),
        equals: false,
        hosts: ALL,
        needs: None,
        section: Section::General,
        help: "Load this USD scene at startup. PATH may be relative to\n\
               assets/, relative to the current directory, or absolute.\n\
               Without a startup scene the run starts with an empty\n\
               persistent world shell.",
    },
    LaunchOption {
        names: &["--twin"],
        arity: Arity::Value("DIR"),
        equals: false,
        hosts: ALL,
        needs: None,
        section: Section::General,
        help: "Open this Twin folder: with --scene FILE the scene FILE\n\
               inside it, alone the Twin's `[usd] default_scene`.",
    },
    LaunchOption {
        names: &["--add-twin-uuid"],
        arity: Arity::Flag,
        equals: false,
        hosts: ALL,
        needs: None,
        section: Section::General,
        help: "Add a UUID to the twin.toml of the --twin folder if it has\n\
               none, then start. A Twin needs one to be hosted.",
    },
    LaunchOption {
        names: &["--load-default-scene"],
        arity: Arity::Flag,
        equals: false,
        hosts: ALL,
        needs: None,
        section: Section::General,
        help: "Enable automatic default-scene loading for this run.",
    },
    LaunchOption {
        names: &["--no-load-default-scene"],
        arity: Arity::Flag,
        equals: false,
        hosts: ALL,
        needs: None,
        section: Section::General,
        help: "Disable automatic default-scene loading for this run.",
    },
    LaunchOption {
        names: &["--twin-override"],
        arity: Arity::Value("NAME=FOLDER"),
        equals: false,
        hosts: ALL,
        needs: None,
        section: Section::General,
        help: "Use the Twin in FOLDER for the dependency NAME in this run.\n\
               May be repeated. `luncosim twin override` does it for every\n\
               run on this computer.",
    },
    LaunchOption {
        names: &["--no-twin-overrides"],
        arity: Arity::Flag,
        equals: false,
        hosts: ALL,
        needs: None,
        section: Section::General,
        help: "Ignore the Twin overrides in .lunco/settings.json.",
    },
    LaunchOption {
        names: &["--datasets"],
        arity: Arity::Flag,
        equals: false,
        hosts: HEADLESS,
        needs: Some(Feature::Datasets),
        section: Section::General,
        help: "Install dataset provisioning, so that the API's\n\
               RequestDataset, ProcessDataset and CancelDataset download\n\
               and prepare engine and Twin data. A run with the GPU\n\
               always has it.",
    },
    LaunchOption {
        names: &["--window-pos"],
        arity: Arity::Value("SPEC"),
        equals: false,
        hosts: WINDOW,
        needs: Some(Feature::Ui),
        section: Section::General,
        help: "Place the OS window on a part of the screen: left, right,\n\
               top-left, top-right, bottom-left or bottom-right. X11\n\
               only.",
    },
    LaunchOption {
        names: &["--fresh-session"],
        arity: Arity::Flag,
        equals: false,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::General,
        help: "Start without the Twin's saved session (open documents,\n\
               layout, views, runtime edits) and leave it unchanged.",
    },
    LaunchOption {
        names: &["--vertical"],
        arity: Arity::Flag,
        equals: false,
        hosts: WINDOW,
        needs: Some(Feature::Ui),
        section: Section::General,
        help: "Open the window at 540x960, for vertical output.",
    },
    LaunchOption {
        names: &["--console"],
        arity: Arity::Flag,
        equals: false,
        hosts: LUNCOSIM,
        needs: Some(Feature::Ui),
        section: Section::General,
        help: "Windows: enable the debug console for this launch.",
    },
    LaunchOption {
        names: &["--camera"],
        arity: Arity::Value("NAME"),
        equals: true,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Camera,
        help: "Show and record the scene through this camera: its full\n\
               USD prim path or its leaf name. It is the operator's\n\
               choice: the scene's script and camera track do not\n\
               take the view back. A name the startup scene does not\n\
               have ends the run.",
    },
    LaunchOption {
        names: &["--set"],
        arity: Arity::Value("PRIM.ATTRIBUTE=VALUE"),
        equals: true,
        hosts: ALL,
        needs: None,
        section: Section::StartValues,
        help: "Start the startup scene with another value of an\n\
               attribute it authors, for this run only; nothing is\n\
               written to the Twin. VALUE is USD text in the\n\
               attribute's type: 12.5, true, '(0, 1, 0)', Track.\n\
               May be given several times. A prim or attribute the\n\
               scene does not author, or a value of another type,\n\
               ends the run.",
    },
    LaunchOption {
        names: &["--record-offline"],
        arity: Arity::Value("DIR|OUT.mp4"),
        equals: true,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Recording,
        help: "Record deterministic frames once the scene is ready:\n\
               a directory gets a PNG sequence; an .mp4/.mkv/.mov\n\
               path streams straight into ffmpeg (refused if ffmpeg\n\
               is not installed).",
    },
    LaunchOption {
        names: &["--record-fps"],
        arity: Arity::Value("N"),
        equals: true,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Recording,
        help: "Recording output frame rate (default 60).",
    },
    LaunchOption {
        names: &["--record-preset"],
        arity: Arity::Value("MODE"),
        equals: true,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Recording,
        help: "Direct-video H.264 preset (default ultrafast; use\n\
               veryfast or medium for archival capture files).",
    },
    LaunchOption {
        names: &["--record-encoder"],
        arity: Arity::Value("NAME"),
        equals: true,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Recording,
        help: "Who compresses a video: x264 on the processor\n\
               (default), or card, the graphics card's encoder\n\
               (NVENC, VAAPI). Without a card that can, x264 does it\n\
               and the log says so.",
    },
    LaunchOption {
        names: &["--record-bitrate"],
        arity: Arity::Value("KBIT_S"),
        equals: true,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Recording,
        help: "Compress a video to a constant data rate, with a key\n\
               frame every two seconds, so that it can be broadcast\n\
               as it is written (default: constant quality).",
    },
    LaunchOption {
        names: &["--record-frames"],
        arity: Arity::Value("N"),
        equals: true,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Recording,
        help: "Stop the recording automatically after N frames.",
    },
    LaunchOption {
        names: &["--record-at"],
        arity: Arity::Value("T1,T2,..."),
        equals: true,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Recording,
        help: "Take one picture at each of these simulation times\n\
               (seconds since the scene's start, ascending) instead\n\
               of one every 1/fps, then stop. Nothing is drawn in\n\
               between.",
    },
    LaunchOption {
        names: &["--record-cameras"],
        arity: Arity::Value("PRIM,PRIM,..."),
        equals: true,
        hosts: OFFSCREEN,
        needs: Some(Feature::Offscreen),
        section: Section::Recording,
        help: "Record several cameras in one run, by their full prim\n\
               paths: /World/CamA,/World/CamB writes OUT-CamA.mp4 and\n\
               OUT-CamB.mp4, or a directory for each camera. Pictures\n\
               of one number show one simulation step. Needs\n\
               --offscreen and --record-offline; not with --camera.",
    },
    LaunchOption {
        names: &["--record-signals"],
        arity: Arity::Value("PRIM.PORT,..."),
        equals: true,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Recording,
        help: "Write these ports to a CSV beside the film, one row per\n\
               picture with its number, simulation time and wall time:\n\
               /World/Rover.speed,/World/Engine.thrust. A prim or port\n\
               the scene does not have ends the take with an error that\n\
               lists similar names.",
    },
    LaunchOption {
        names: &["--record-profile"],
        arity: Arity::Flag,
        equals: false,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Recording,
        help: "Log, when the take ends, where it spent its time.",
    },
    LaunchOption {
        names: &["--record-ui"],
        arity: Arity::Flag,
        equals: false,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Recording,
        help: "Show the labels of prims and the Twin's own panels in\n\
               the pictures. Without it a take, and each picture of\n\
               --offscreen, shows the scene alone.",
    },
    LaunchOption {
        names: &["--presentation"],
        arity: Arity::Flag,
        equals: false,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Recording,
        help: "Show only the surfaces made for a presentation in the\n\
               pictures: those whose visible_in_perspective names\n\
               `presentation`. Menus, notices and panels stay away.",
    },
    LaunchOption {
        names: &["--record-allow-sleep"],
        arity: Arity::Flag,
        equals: false,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Recording,
        help: "Let the computer go to sleep during a take. Without it\n\
               a take keeps the computer awake.",
    },
    LaunchOption {
        names: &["--offscreen"],
        arity: Arity::Flag,
        equals: false,
        hosts: OFFSCREEN,
        needs: Some(Feature::Offscreen),
        section: Section::Recording,
        help: "GPU-full windowless recording: no window opens, the\n\
               scene renders into an offscreen target and the process\n\
               exits when the recording drains. Use with\n\
               --record-offline [--record-frames] for a one-command\n\
               take.",
    },
    LaunchOption {
        names: &["--record-size"],
        arity: Arity::Value("WxH"),
        equals: false,
        hosts: OFFSCREEN,
        needs: Some(Feature::Offscreen),
        section: Section::Recording,
        help: "Offscreen render-target resolution (default 1280x720,\n\
               the windowed default).",
    },
    LaunchOption {
        names: &["--record-scale"],
        arity: Arity::Value("F"),
        equals: false,
        hosts: OFFSCREEN,
        needs: Some(Feature::Offscreen),
        section: Section::Recording,
        help: "Size of the interface in an offscreen take (default 1).\n\
               A layout made for 720x1280 fills 1080x1920 at 1.5.",
    },
    LaunchOption {
        names: &["--windowed-ui"],
        arity: Arity::Flag,
        equals: false,
        hosts: WINDOW,
        needs: Some(Feature::Ui),
        section: Section::Recording,
        help: "Record the window as the user sees it: with its title\n\
               bar, dock, panels and labels.",
    },
    LaunchOption {
        names: &["--host"],
        arity: Arity::OptionalPort,
        equals: true,
        hosts: ALL,
        needs: Some(Feature::Networking),
        section: Section::Networking,
        help: "Host a session over WebTransport (default port\n\
               {host_port}). Without --host or --connect the run has\n\
               no network session.",
    },
    LaunchOption {
        names: &["--connect"],
        arity: Arity::Value("ADDR"),
        equals: true,
        hosts: ALL,
        needs: Some(Feature::Networking),
        section: Section::Networking,
        help: "Join a hosted session (ADDR without a port ⇒ :{host_port}).\n\
               A bare IP skips TLS validation (LAN/dev).",
    },
    LaunchOption {
        names: &["--cert"],
        arity: Arity::Value("PATH"),
        equals: false,
        hosts: ALL,
        needs: Some(Feature::Networking),
        section: Section::Networking,
        help: "TLS cert for --host: a certbot live dir, or a file\n\
               (then --key, else the sibling privkey.pem). Omit both\n\
               for a dev self-signed cert.",
    },
    LaunchOption {
        names: &["--key"],
        arity: Arity::Value("PATH"),
        equals: false,
        hosts: ALL,
        needs: Some(Feature::Networking),
        section: Section::Networking,
        help: "TLS private key, when --cert names a file.",
    },
    LaunchOption {
        names: &["--render-profile"],
        arity: Arity::Value("MODE"),
        equals: true,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Performance,
        help: "`standard` (default) preserves authored PBR rendering;\n\
               `fast` uses unlit, texture-free materials and disables\n\
               HDR, bloom and MSAA. Startup-only; restart to change it.",
    },
    LaunchOption {
        names: &["--render-quality"],
        arity: Arity::Value("MODE"),
        equals: true,
        hosts: RENDERED,
        needs: Some(Feature::Ui),
        section: Section::Performance,
        help: "Graphics quality for this run: `low`, `balanced`, or\n\
               `high`. The saved Graphics setting stays as it is.\n\
               `high` is the highest shipped quality: it raises the\n\
               shadow, sky cubemap, lunar terrain, LOD and tessellation\n\
               budgets. It does not replace the shaders authored by\n\
               the USD scene.",
    },
    LaunchOption {
        names: &["--vsync"],
        arity: Arity::Flag,
        equals: false,
        hosts: WINDOW,
        needs: Some(Feature::Ui),
        section: Section::Performance,
        help: "Pace presentation to the display refresh (FIFO vsync).\n\
               Without it the window presents uncapped.",
    },
    LaunchOption {
        names: &["--no-throttle"],
        arity: Arity::Flag,
        equals: false,
        hosts: WINDOW,
        needs: Some(Feature::Ui),
        section: Section::Performance,
        help: "Keep running at full rate while unfocused.",
    },
    LaunchOption {
        names: &["--headless-max-speed"],
        arity: Arity::Flag,
        equals: false,
        hosts: HEADLESS,
        needs: None,
        section: Section::Performance,
        help: "Run the fixed simulation lattice as fast as CPU and\n\
               causal participants permit. This changes wall-clock\n\
               execution only; it does not fake a transport rate or\n\
               bypass the co-simulation barrier.",
    },
    LaunchOption {
        names: &["--log-diag"],
        arity: Arity::Flag,
        equals: false,
        hosts: ALL,
        needs: None,
        section: Section::Performance,
        help: "Log FPS / frame-time / physics diagnostics.",
    },
];

/// Why a command line is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchOptionError {
    /// The argument is no option and no value of one.
    Unknown {
        /// The argument as it was given.
        argument: String,
        /// The known option whose name is nearest, when one is near.
        nearest: Option<&'static str>,
    },
    /// The argument follows an option with an optional port and is no port.
    NotAPort {
        /// The option before it.
        option: &'static str,
        /// The argument as it was given.
        argument: String,
    },
    /// The option needs a value and none follows it.
    MissingValue {
        /// The option.
        option: &'static str,
        /// The value as the help names it.
        value: &'static str,
    },
    /// A value was attached to an option that takes none.
    TakesNoValue {
        /// The option.
        option: &'static str,
        /// The argument as it was given.
        argument: String,
    },
    /// The option does not accept `--name=value`.
    SeparateValue {
        /// The option.
        option: &'static str,
        /// The value as the help names it.
        value: &'static str,
    },
    /// The argument belongs to the other launcher.
    OtherCommand {
        /// What was given: an option's name, or a kind of argument.
        what: String,
        /// The launcher that was run.
        command: Command,
    },
    /// The argument needs a feature this executable was built without.
    NotInBuild {
        /// What was given: an option's name, or a kind of argument.
        what: String,
        /// The missing feature.
        feature: Feature,
    },
}

impl fmt::Display for LaunchOptionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown { argument, nearest } => {
                write!(
                    formatter,
                    "`{argument}` is not a launch option and not the value of one"
                )?;
                if let Some(nearest) = nearest {
                    write!(formatter, "; did you mean `{nearest}`?")?;
                }
                if argument.contains(char::is_whitespace) {
                    write!(
                        formatter,
                        " An option and its value are two separate arguments."
                    )?;
                }
                Ok(())
            }
            Self::NotAPort { option, argument } => write!(
                formatter,
                "`{argument}` is not a launch option and not a port for `{option}`"
            ),
            Self::MissingValue { option, value } => {
                write!(formatter, "`{option}` needs a value: `{option} {value}`")
            }
            Self::TakesNoValue { option, argument } => {
                write!(formatter, "`{option}` takes no value, got `{argument}`")
            }
            Self::SeparateValue { option, value } => write!(
                formatter,
                "`{option}` takes its value as the next argument: `{option} {value}`"
            ),
            Self::OtherCommand { what, command } => {
                let other = match command {
                    Command::Luncosim => Command::Server,
                    Command::Server => Command::Luncosim,
                };
                write!(
                    formatter,
                    "{what} belongs to `{}`, not to `{}`",
                    other.name(),
                    command.name()
                )
            }
            Self::NotInBuild { what, feature } => write!(
                formatter,
                "{what} is not available in this build: it needs {}",
                feature.requirement()
            ),
        }
    }
}

impl std::error::Error for LaunchOptionError {}

fn find(name: &str) -> Option<&'static LaunchOption> {
    LAUNCH_OPTIONS
        .iter()
        .find(|option| option.names.contains(&name))
}

/// The smallest name similarity that is offered as a hint.
const NEAREST_SIMILARITY: f64 = 0.7;

/// How much two names are alike, when it is enough for a hint.
fn similarity(typed: &str, name: &str) -> Option<f64> {
    Some(strsim::jaro(typed, name)).filter(|similarity| *similarity > NEAREST_SIMILARITY)
}

/// The names most like `typed`, best first and three at most: the hint of a
/// message about a name that does not exist.
pub fn similar_names(typed: &str, names: &[&str]) -> Vec<String> {
    let mut similar: Vec<(f64, &str)> = names
        .iter()
        .filter_map(|&name| Some((similarity(typed, name)?, name)))
        .collect();
    similar.sort_by(|left, right| right.0.total_cmp(&left.0).then(left.1.cmp(right.1)));
    similar.dedup_by_key(|(_, name)| *name);
    similar
        .into_iter()
        .take(3)
        .map(|(_, name)| name.to_owned())
        .collect()
}

/// The option of `command` whose long name is most like the option part of
/// `argument`.
fn nearest(argument: &str, command: Command) -> Option<&'static str> {
    let typed = argument
        .split(|character: char| character == '=' || character.is_whitespace())
        .next()
        .unwrap_or_default()
        .trim_start_matches('-');
    if typed.is_empty() {
        return None;
    }
    LAUNCH_OPTIONS
        .iter()
        .filter(|option| option.accepted_by(command))
        .map(LaunchOption::name)
        .filter_map(|name| Some((similarity(typed, name.trim_start_matches('-'))?, name)))
        .max_by(|left, right| left.0.total_cmp(&right.0))
        .map(|(_, name)| name)
}

/// Refuse what `command` in this `build` cannot use.
fn admit(
    what: impl FnOnce() -> String,
    hosts: &[Host],
    needs: Option<Feature>,
    command: Command,
    build: &Build,
) -> Result<(), LaunchOptionError> {
    if !command.hosts().iter().any(|host| hosts.contains(host)) {
        return Err(LaunchOptionError::OtherCommand {
            what: what(),
            command,
        });
    }
    match needs {
        Some(feature) if !build.has(feature) => Err(LaunchOptionError::NotInBuild {
            what: what(),
            feature,
        }),
        _ => Ok(()),
    }
}

/// The options that `args` gives to `command`, or the first argument that is
/// no known option and no value of one.
fn given(
    args: &[String],
    command: Command,
    build: &Build,
) -> Result<Vec<&'static LaunchOption>, LaunchOptionError> {
    let mut options = Vec::new();
    // The option before this argument, when it could have taken a port and
    // did not.
    let mut without_port: Option<&'static LaunchOption> = None;
    let mut index = 0;
    while index < args.len() {
        let argument = args[index].as_str();
        index += 1;
        let before = without_port.take();
        if !argument.starts_with('-') {
            if argument.starts_with(DEEP_LINK_PREFIX) {
                admit(
                    || format!("a `{DEEP_LINK_PREFIX}` link"),
                    WINDOW,
                    Some(Feature::Networking),
                    command,
                    build,
                )?;
                continue;
            }
            return Err(match before {
                Some(option) => LaunchOptionError::NotAPort {
                    option: option.name(),
                    argument: argument.to_owned(),
                },
                None => LaunchOptionError::Unknown {
                    argument: argument.to_owned(),
                    nearest: None,
                },
            });
        }
        let (name, attached) = match argument.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (argument, None),
        };
        let Some(option) = find(name) else {
            return Err(LaunchOptionError::Unknown {
                argument: argument.to_owned(),
                nearest: nearest(argument, command),
            });
        };
        admit(
            || format!("`{}`", option.name()),
            option.hosts,
            option.needs,
            command,
            build,
        )?;
        match (option.arity, attached) {
            (Arity::Flag, None) => {}
            (Arity::Flag, Some(_)) => {
                return Err(LaunchOptionError::TakesNoValue {
                    option: option.name(),
                    argument: argument.to_owned(),
                });
            }
            (Arity::Value(_) | Arity::OptionalPort, Some(_)) if option.equals => {}
            (Arity::Value(value), Some(_)) => {
                return Err(LaunchOptionError::SeparateValue {
                    option: option.name(),
                    value,
                });
            }
            (Arity::OptionalPort, Some(_)) => {
                return Err(LaunchOptionError::SeparateValue {
                    option: option.name(),
                    value: "PORT",
                });
            }
            (Arity::Value(value), None) => {
                if args.get(index).is_some_and(|next| !next.starts_with("--")) {
                    index += 1;
                } else {
                    return Err(LaunchOptionError::MissingValue {
                        option: option.name(),
                        value,
                    });
                }
            }
            (Arity::OptionalPort, None) => {
                if args
                    .get(index)
                    .is_some_and(|next| next.parse::<u16>().is_ok())
                {
                    index += 1;
                } else {
                    without_port = Some(option);
                }
            }
        }
        options.push(option);
    }
    Ok(options)
}

/// Check the arguments after the program name for `command` in this `build`.
///
/// The error names the first argument that is no known option and no value of
/// one, with the nearest known option as a hint. An option of the other
/// launcher, an option that this build lacks, a value in the wrong place and a
/// missing value are refused too. Whether a value is a good one is decided by
/// the crate that owns it.
pub fn check(args: &[String], command: Command, build: &Build) -> Result<(), LaunchOptionError> {
    given(args, command, build).map(|_| ())
}

fn usage(command: Command, build: &Build) -> String {
    let mut text = String::new();
    match command {
        Command::Server => text.push_str(
            "luncosim-server — the headless LunCoSim runtime: no window and no GPU.\n\
             \n\
             USAGE:\n    luncosim-server [OPTIONS]\n",
        ),
        Command::Luncosim => {
            text.push_str("luncosim — the LunCoSim lunar simulator.\n\nUSAGE:\n");
            if build.ui {
                text.push_str("    luncosim [OPTIONS]               the window application\n");
                if build.offscreen {
                    text.push_str(
                        "    luncosim --offscreen [OPTIONS]   no window, with the GPU: recordings\n",
                    );
                }
                text.push_str(
                    "    luncosim --no-ui [OPTIONS]       headless: no window and no GPU\n",
                );
                if build.networking {
                    text.push_str(
                        "    luncosim luncosim://…            join the session of an invite link\n",
                    );
                }
            } else {
                text.push_str(
                    "    luncosim [OPTIONS]               headless: no window and no GPU\n",
                );
            }
            text.push_str(
                "    luncosim --validate PATH…\n    \
                 luncosim run FILE.rhai [ARGS…]\n    \
                 luncosim rhai [--api PORT] [-e SNIPPET | -f FILE]\n    \
                 luncosim sun --lat DEG --lon DEG --utc TIME [--body moon|earth]\n    \
                 luncosim twin add|status|override [ARGS…]\n    \
                 luncosim datasets fetch|list --twin DIR\n    \
                 luncosim test --scene PATH\n",
            );
        }
    }
    text.push_str(
        "\nAn argument that is no option listed here and no value of one ends the\n\
         launch with exit code 1.\n",
    );
    text
}

/// The modes of `luncosim` that are dispatched before the launch options.
const LUNCOSIM_MODES: &str = "
OTHER MODES (each has its own arguments):
    --validate PATH…     Pre-flight-check asset files (.mo/.usda/.sysml/.kerml/.wesl/.rhai)
                         or a Twin folder (its namespaces and every loadable
                         scene), without a window or a GPU. Compiles the
                         shaders that a scene uses. Prints a report and exits 0 (all ok) or 1 (any failed).
    run FILE.rhai        Run a Rhai tool without a simulation, for example one that
                         builds the scenes of a Twin. It reads and writes files
                         below its Twin's folder. Exits 0, 1 when it fails, or
                         with the code of exit(code).
    rhai                 REPL client against a RUNNING instance's --api port.
                         Reads stdin, or -e SNIPPET / -f FILE for one-shot.
    sun                  Print the Sun's azimuth and elevation over a place
                         (--lat, --lon, --utc; --body moon|earth, default moon)
                         and the lunco:time:epochJd of that moment.
    datasets             Datasets of a Twin's Assets.toml (--twin DIR).
                         `fetch` downloads, verifies and prepares all of them, or
                         each --dataset NAME; exits 0 when they are available.
                         `list` prints each one and whether it is installed.
    test --scene PATH    Run an authored scene's Rhai regression test headless.
                         Deterministic; exits 0=PASS, 1=FAIL, 2=no verdict.
";

const FPS_NOTE: &str = "
Measuring FPS? Use --no-throttle, else an unfocused window is timed by the
power-save throttle, not the renderer; do not pass --vsync.
";

/// The widest line of option names under `NOT IN THIS BUILD`.
const NAMES_WIDTH: usize = 70;

/// The options of `command` that this build lacks, by the feature they need.
fn write_missing(command: Command, build: &Build, text: &mut String) {
    let mut titled = false;
    for feature in FEATURES {
        if build.has(*feature) {
            continue;
        }
        let names: Vec<&str> = LAUNCH_OPTIONS
            .iter()
            .filter(|option| option.needs == Some(*feature) && option.accepted_by(command))
            .map(LaunchOption::name)
            .collect();
        if names.is_empty() {
            continue;
        }
        if !titled {
            text.push_str("\nNOT IN THIS BUILD:\n");
            titled = true;
        }
        text.push_str(&format!("    These need {}:\n", feature.requirement()));
        let mut line = String::new();
        for name in names {
            if !line.is_empty() && line.len() + 1 + name.len() > NAMES_WIDTH {
                text.push_str(&format!("        {line}\n"));
                line.clear();
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(name);
        }
        text.push_str(&format!("        {line}\n"));
    }
}

/// The `--help` text of `command` in this `build`: every option the command
/// accepts, under its heading.
pub fn help(command: Command, build: &Build) -> String {
    let mut text = usage(command, build);
    for (section, title) in SECTIONS {
        let mut titled = false;
        for option in LAUNCH_OPTIONS.iter().filter(|option| {
            option.section == *section
                && option.accepted_by(command)
                && option.needs.is_none_or(|feature| build.has(feature))
        }) {
            if !titled {
                text.push_str(&format!("\n{title}:\n"));
                titled = true;
            }
            option.write_help(command, build, &mut text);
        }
    }
    write_missing(command, build, &mut text);
    if command == Command::Luncosim {
        text.push_str(LUNCOSIM_MODES);
        if build.ui {
            text.push_str(FPS_NOTE);
        }
    }
    text.truncate(text.trim_end().len());
    text
}

/// Admit this process's command line for `command` before anything is built.
///
/// Returns the exit status when the launch ends here: an argument was refused,
/// with the reason on stderr and exit code 1, or `--help` was answered.
pub fn answer_launch(command: Command, build: &Build) -> Option<AppExit> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let name = command.name();
    match given(&args, command, build) {
        Err(error) => {
            eprintln!("{name}: {error}\nRun `{name} --help` for the launch options.");
            Some(AppExit::error())
        }
        Ok(options) => {
            if options.iter().any(|option| option.names == HELP_NAMES) {
                println!("{}", help(command, build));
                return Some(AppExit::Success);
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn similar_names_are_the_closest_ones_best_first() {
        let names = ["speed_limit", "speeds", "thrust", "speed", "spend", "speed"];
        assert_eq!(similar_names("sped", &names), ["speed", "spend", "speeds"]);
        assert!(similar_names("azimuth", &["speed"]).is_empty());
    }

    const FULL: Build = Build {
        ui: true,
        offscreen: true,
        http_api: true,
        networking: true,
        datasets: true,
        default_api_port: 4101,
        default_host_port: 5888,
    };

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|argument| (*argument).to_owned()).collect()
    }

    fn luncosim(list: &[&str]) -> Result<(), LaunchOptionError> {
        check(&args(list), Command::Luncosim, &FULL)
    }

    fn server(list: &[&str]) -> Result<(), LaunchOptionError> {
        check(&args(list), Command::Server, &FULL)
    }

    #[test]
    fn a_misspelt_option_is_refused_with_the_nearest_one() {
        let error = luncosim(&["--offscreen", "--record-fpz", "30"]).unwrap_err();
        assert_eq!(
            error,
            LaunchOptionError::Unknown {
                argument: "--record-fpz".into(),
                nearest: Some("--record-fps"),
            }
        );
        assert!(error.to_string().contains("did you mean `--record-fps`?"));
        assert_eq!(
            luncosim(&["--frobnicate"]),
            Err(LaunchOptionError::Unknown {
                argument: "--frobnicate".into(),
                nearest: None,
            })
        );
    }

    #[test]
    fn an_option_glued_to_its_value_is_refused() {
        let error = luncosim(&[
            "--offscreen",
            "--record-offline",
            "out",
            "--record-at",
            "14",
            "--camera Sweep",
        ])
        .unwrap_err();
        assert_eq!(
            error,
            LaunchOptionError::Unknown {
                argument: "--camera Sweep".into(),
                nearest: Some("--camera"),
            }
        );
        assert!(error.to_string().contains("two separate arguments"));
    }

    #[test]
    fn an_optional_port_is_taken_only_from_a_port() {
        assert_eq!(luncosim(&["--api", "--no-ui"]), Ok(()));
        assert_eq!(luncosim(&["--host", "--scene", "scene.usda"]), Ok(()));
        assert_eq!(luncosim(&["--api", "4101", "--host", "5888"]), Ok(()));
        assert_eq!(luncosim(&["--host=5888", "--api"]), Ok(()));
        assert_eq!(
            luncosim(&["--api", "port"]),
            Err(LaunchOptionError::NotAPort {
                option: "--api",
                argument: "port".into(),
            })
        );
        assert_eq!(
            luncosim(&["--api=4101"]),
            Err(LaunchOptionError::SeparateValue {
                option: "--api",
                value: "PORT",
            })
        );
    }

    #[test]
    fn a_full_recording_command_line_is_admitted() {
        assert_eq!(
            luncosim(&[
                "--offscreen",
                "--api",
                "4101",
                "--scene",
                "scene.usda",
                "--camera",
                "Sweep",
                "--set",
                "/World/Rig.focalLength=35",
                "--set=/World/Rig.name=Track",
                "--record-offline",
                "out.mp4",
                "--record-fps",
                "30",
                "--record-frames=120",
                "--record-preset",
                "medium",
                "--record-encoder=card",
                "--record-bitrate=2800",
                "--record-size",
                "1920x1080",
                "--record-signals",
                "/World/Rover.speed,/World/Engine.thrust",
                "--fresh-session",
                "--record-profile",
                "--record-ui",
                "--presentation",
                "--record-allow-sleep",
                "--render-quality=high",
                "--no-load-default-scene",
            ]),
            Ok(())
        );
        assert_eq!(
            luncosim(&[
                "--offscreen",
                "--record-offline",
                "out",
                "--record-at",
                "0,14,72.5",
                "--record-cameras",
                "/World/CamA,/World/CamB",
                "--twin",
                "twin",
                "--scene",
                "scene.usda",
            ]),
            Ok(())
        );
    }

    #[test]
    fn the_only_positional_argument_is_an_invite_link() {
        let link = "luncosim://connect?address=127.0.0.1";
        assert_eq!(luncosim(&[link]), Ok(()));
        assert_eq!(
            luncosim(&["scene.usda"]),
            Err(LaunchOptionError::Unknown {
                argument: "scene.usda".into(),
                nearest: None,
            })
        );
        assert!(matches!(
            server(&[link]),
            Err(LaunchOptionError::OtherCommand {
                command: Command::Server,
                ..
            })
        ));
        let local = Build {
            networking: false,
            ..FULL
        };
        assert!(matches!(
            check(&args(&[link]), Command::Luncosim, &local),
            Err(LaunchOptionError::NotInBuild {
                feature: Feature::Networking,
                ..
            })
        ));
    }

    #[test]
    fn a_value_is_where_its_option_takes_it() {
        assert_eq!(luncosim(&["--camera=Track"]), Ok(()));
        assert_eq!(
            luncosim(&["--scene=scene.usda"]),
            Err(LaunchOptionError::SeparateValue {
                option: "--scene",
                value: "PATH",
            })
        );
        assert_eq!(
            luncosim(&["--vsync=1"]),
            Err(LaunchOptionError::TakesNoValue {
                option: "--vsync",
                argument: "--vsync=1".into(),
            })
        );
        for line in [&["--camera"][..], &["--camera", "--offscreen"][..]] {
            assert_eq!(
                luncosim(line),
                Err(LaunchOptionError::MissingValue {
                    option: "--camera",
                    value: "NAME",
                })
            );
        }
    }

    #[test]
    fn the_server_refuses_an_option_of_the_window_application() {
        assert_eq!(
            server(&["--no-ui", "--host", "5888", "--api", "4101"]),
            Ok(())
        );
        assert_eq!(
            server(&[
                "--headless-max-speed",
                "--scene",
                "scene.usda",
                "--datasets"
            ]),
            Ok(())
        );
        let error = server(&["--camera", "Track"]).unwrap_err();
        assert_eq!(
            error,
            LaunchOptionError::OtherCommand {
                what: "`--camera`".into(),
                command: Command::Server,
            }
        );
        assert_eq!(
            error.to_string(),
            "`--camera` belongs to `luncosim`, not to `luncosim-server`"
        );
    }

    #[test]
    fn an_option_of_a_missing_feature_is_named_as_such() {
        let headless = Build {
            ui: false,
            offscreen: false,
            networking: false,
            ..FULL
        };
        assert_eq!(
            check(&args(&["--host"]), Command::Luncosim, &headless),
            Err(LaunchOptionError::NotInBuild {
                what: "`--host`".into(),
                feature: Feature::Networking,
            })
        );
        assert_eq!(
            check(&args(&["--offscreen"]), Command::Luncosim, &headless),
            Err(LaunchOptionError::NotInBuild {
                what: "`--offscreen`".into(),
                feature: Feature::Offscreen,
            })
        );
        assert_eq!(
            check(&args(&["--no-ui", "--api"]), Command::Luncosim, &headless),
            Ok(())
        );
    }

    #[test]
    fn every_name_is_one_option() {
        let mut names = std::collections::HashSet::new();
        for option in LAUNCH_OPTIONS {
            assert!(!option.hosts.is_empty(), "{} has no host", option.name());
            assert!(option.name().starts_with("--"));
            assert!(
                !option.equals || option.arity != Arity::Flag,
                "{} takes no value",
                option.name()
            );
            for name in option.names {
                assert!(name.starts_with('-') && !name.contains(['=', ' ']));
                assert!(names.insert(*name), "{name} is listed twice");
            }
        }
    }

    #[test]
    fn help_lists_every_option_of_its_command() {
        let headless = Build {
            ui: false,
            offscreen: false,
            networking: false,
            ..FULL
        };
        for build in [FULL, headless] {
            for command in [Command::Luncosim, Command::Server] {
                let text = help(command, &build);
                assert!(text.contains("USAGE:"));
                assert!(!text.contains("{api_port}") && !text.contains("{host_port}"));
                for option in LAUNCH_OPTIONS {
                    assert_eq!(
                        text.contains(&format!(" {}", option.name())),
                        option.accepted_by(command),
                        "{} in the help of {}",
                        option.name(),
                        command.name()
                    );
                }
            }
        }
        let text = help(Command::Luncosim, &FULL);
        assert!(text.contains("default port 4101"));
        assert!(text.contains("5888"));
        assert!(!text.contains("NOT IN THIS BUILD"));
        assert!(help(Command::Luncosim, &headless).contains("NOT IN THIS BUILD"));
    }
}
