//! Readings from outside the simulation, handed to scripts as events.
//!
//! Three read-only sources, each on its own threads:
//! - Modbus RTU holding registers (function 0x03) or input registers (0x04) on
//!   serial ports, polled and sent as `modbus.snapshot` events;
//! - text lines a device prints on a serial port, sent as `serial.lines`;
//! - JSON documents over HTTPS, sent as `fetch.json`.
//!
//! A reading is an input of the session, like an external `SetPorts`: it is
//! admitted for the next fixed tick, recorded by a session capture, and published
//! as an event on that tick. While the simulation is paused or no scene is
//! loaded, readings wait, at most [`SAMPLES_WAITING`] for each watch.
//!
//! Serial ports are opened through the `serialport` crate on Linux, macOS and
//! Windows; a port is named by its device path, its stable
//! `/dev/serial/by-id` link, or its `COM` name.
//!
//! `OpenWebPage` shows a page in the user's browser.
//!
//! A Twin declares the hosts it may reach in `twin.toml` `[network]`:
//! `fetch_hosts` for `WatchJson`, `page_hosts` for `OpenWebPage`. Only `https`
//! URLs whose host is declared exactly are allowed, and redirects are not
//! followed. A Twin script is held to its own Twin's hosts; any other caller
//! (the API, an application script) to the active Twin's. When a Twin opens,
//! Recent Events lists the hosts it declares.
//!
//! A watch runs until its `Unwatch…` command ends it, the same name is
//! configured again, or the Twin whose script started it closes. A serial port
//! is held exclusively while a watch reads it, so a second reader — another
//! LunCoSim included — gets an error naming the port instead of sharing it.
//!
//! What a register, a line or a JSON field means is decided by the scripts that receive
//! them; nothing here knows a device or a service.

use lunco_twin::NetworkHostList;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId, Reject};
use lunco_core::{
    ActiveCommandId, Command, CommandOrigin, RuntimeScope, on_command, register_commands,
};
use lunco_core_session::{PendingSessionInputs, SessionInputPayload, SessionInputProducer};
use lunco_telemetry_core::TelemetryValue;

/// Poll the same register block on every serial port whose name starts with
/// `prefix`, and send what the ports hold as `modbus.snapshot` events.
///
/// An event holds `prefix`, `time_s` and `ports`. Each port has its name `port`,
/// an `error`, the `registers` last read, the UTC `time_s` they were received or
/// the read failed, `valid`, which is false after a failure, and `age_s`, the
/// seconds from that time to the event.
#[Command(default, simulation)]
pub struct WatchModbus {
    /// Start of the port names to read. On Linux and macOS a `/dev/` path:
    /// `/dev/ttyUSB`, `/dev/ttyACM`, a stable `/dev/serial/by-id/usb-…`
    /// name that survives a replug, or a `/dev/serial/by-path/…` name for an
    /// adapter with no serial number, fixed to the USB socket it is in. On Windows a `COM` name: `COM` for every
    /// port, `COM3` for one.
    pub prefix: String,
    pub baud: u32,
    /// `none`, `even` or `odd`; omitted means `none` (8N1).
    pub parity: String,
    pub address: u8,
    /// `holding` (function 0x03) or `input` (function 0x04); omitted means
    /// `holding`.
    pub registers: String,
    pub start: u16,
    pub count: u16,
    /// Time between reads, 20 to 60000 ms.
    pub period_ms: u64,
}

/// Read the text lines that devices print on every serial port whose name
/// starts with `prefix`, and send them as `serial.lines` events. Nothing is
/// written to the port.
///
/// An event holds `prefix`, `time_s` and `ports`. Each port has its name
/// `port`, an `error`, the `connection` its lines come from (a new number each
/// time the port is opened), the `count` of lines received on that connection,
/// and the `lines` received since the last event. Each line has its `number` in
/// that count, the UTC `time_s` it was received, its `text`, and an `error` if
/// its text could not be read. Without new lines an event is sent twice a
/// second.
#[Command(default, simulation)]
pub struct WatchSerialLines {
    /// Start of the port names to read, as in [`WatchModbus`].
    pub prefix: String,
    pub baud: u32,
    /// `none`, `even` or `odd`; omitted means `none` (8N1).
    pub parity: String,
}

/// End the line watch started for `prefix`; its threads close their ports.
#[Command(default, simulation)]
pub struct UnwatchSerialLines {
    pub prefix: String,
}

/// Fetch a JSON document now and then every `every_s` seconds. The URL must
/// be `https` on a host the Twin declares in `twin.toml` `[network] fetch_hosts`.
#[Command(default, simulation)]
pub struct WatchJson {
    /// Name carried by the `fetch.json` events of this watch.
    pub id: String,
    /// `https` URL on a declared fetch host.
    pub url: String,
    pub every_s: u64,
}

/// End the Modbus watch started for `prefix`; its threads close their ports.
#[Command(default, simulation)]
pub struct UnwatchModbus {
    pub prefix: String,
}

/// End the JSON watch named `id`.
#[Command(default, simulation)]
pub struct UnwatchJson {
    pub id: String,
}

/// Open a page in the user's web browser. The URL must be `https` on a host the
/// Twin declares in `twin.toml` `[network] page_hosts`.
#[Command(default, simulation)]
pub struct OpenWebPage {
    /// `https` URL on a declared page host.
    pub url: String,
}

const REPLY_TIMEOUT: Duration = Duration::from_millis(400);
/// How often the scanner looks for a new reading.
const CHECK: Duration = Duration::from_millis(20);
const HEARTBEAT: Duration = Duration::from_millis(500);
/// Most samples of one watch that wait for the simulation to take them.
const SAMPLES_WAITING: usize = 16;

/// One event of a watch on its way to the simulation.
struct Sample {
    event: &'static str,
    data: TelemetryValue,
    stop: Arc<AtomicBool>,
    waiting: Arc<AtomicUsize>,
}

/// Where the thread of one watch leaves its samples.
struct Outbox {
    sender: Sender<Sample>,
    stop: Arc<AtomicBool>,
    waiting: Arc<AtomicUsize>,
}

impl Outbox {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Whether the simulation still has as many samples to take as may wait.
    fn is_full(&self) -> bool {
        self.waiting.load(Ordering::Relaxed) >= SAMPLES_WAITING
    }

    /// Leave a sample; false once nobody takes them any more.
    fn send(&self, event: &'static str, data: TelemetryValue) -> bool {
        self.waiting.fetch_add(1, Ordering::Relaxed);
        self.sender
            .send(Sample {
                event,
                data,
                stop: self.stop.clone(),
                waiting: self.waiting.clone(),
            })
            .is_ok()
    }
}

#[derive(Resource)]
struct Sources {
    sender: Sender<Sample>,
    receiver: Mutex<Receiver<Sample>>,
    watches: HashMap<String, Watch>,
    /// Numbers the connections of line watches, so that a watch started again
    /// does not repeat one.
    line_openings: Arc<AtomicU64>,
}

/// One running watch: its configuration, stop flag and owning Twin.
struct Watch {
    config: String,
    stop: Arc<AtomicBool>,
    /// The Twin whose script started it; `None` for an API or application caller.
    twin: Option<u64>,
}

impl Default for Sources {
    fn default() -> Self {
        let (sender, receiver) = channel();
        Self {
            sender,
            receiver: Mutex::new(receiver),
            watches: HashMap::new(),
            line_openings: Arc::default(),
        }
    }
}

impl Sources {
    /// The outbox for a new watch, or `None` if it already runs as configured.
    /// The latest caller owns the watch either way.
    fn start(&mut self, name: String, config: String, twin: Option<u64>) -> Option<Outbox> {
        if let Some(watch) = self.watches.get_mut(&name) {
            if watch.config == config {
                watch.twin = twin;
                return None;
            }
            watch.stop.store(true, Ordering::Relaxed);
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.watches.insert(
            name,
            Watch {
                config,
                stop: stop.clone(),
                twin,
            },
        );
        Some(Outbox {
            sender: self.sender.clone(),
            stop,
            waiting: Arc::default(),
        })
    }

    /// End a watch, so that the next [`Sources::start`] of this name runs anew.
    /// Returns whether the watch was running.
    fn stop(&mut self, name: &str) -> bool {
        self.watches
            .remove(name)
            .inspect(|watch| watch.stop.store(true, Ordering::Relaxed))
            .is_some()
    }

    /// End every watch started by a script of `twin`.
    fn stop_owned_by(&mut self, twin: u64) {
        self.watches.retain(|_, watch| {
            let owned = watch.twin == Some(twin);
            if owned {
                watch.stop.store(true, Ordering::Relaxed);
            }
            !owned
        });
    }
}

pub(crate) fn build(app: &mut App) {
    use lunco_core::AppSceneExt;
    app.init_resource::<Sources>()
        .init_scene_resource::<NetworkNotices>()
        .add_systems(
            Update,
            (
                admit_samples.run_if(lunco_time::simulation_is_running),
                announce_network_hosts,
            ),
        )
        .add_observer(retire_twin_watches);
    register_all_commands(app);
}

// --- Declared hosts ----------------------------------------------------------

/// Status source of the host notices in Recent Events.
const NETWORK_SOURCE: &str = "Twin network";
/// Producer of malformed `[network]` entries in `RuntimeDiagnostics`.
const NETWORK_PRODUCER: &str = "twin-network";
const NETWORK_HOST_INVALID: &str = "TWIN_NETWORK_HOST_INVALID";

/// Allow `url` only if it is https and its host is declared by the Twin the
/// caller acts for: the caller's own Twin for a Twin script, else the active
/// Twin. The error names the host and the Twin.
fn check_declared_host(
    workspace: Option<&lunco_workspace::WorkspaceResource>,
    caller: Option<u64>,
    list: NetworkHostList,
    url: &str,
) -> Result<(), String> {
    let twin = workspace.and_then(|workspace| match caller {
        Some(raw) => workspace.twins().find(|(id, _)| id.raw() == raw),
        None => workspace
            .active_twin
            .and_then(|id| workspace.twin(id).map(|twin| (id, twin))),
    });
    let Some((_, twin)) = twin else {
        let host = lunco_twin::https_host(url).unwrap_or(url);
        return Err(format!(
            "`{host}` is not reachable: no open Twin declares network hosts for this caller"
        ));
    };
    let Some(manifest) = twin.manifest.as_ref() else {
        return Err(format!(
            "`{url}` is not reachable: the Twin has no twin.toml declaring [network] {}",
            list.key()
        ));
    };
    manifest.allow_network_url(list, url).map(|_| ())
}

/// The `[network]` declarations already listed in Recent Events. Cleared with
/// the scene, whose change also clears that history, so they are listed again.
#[derive(Resource, Default)]
struct NetworkNotices {
    announced: Vec<(lunco_workspace::TwinId, lunco_twin::NetworkManifest)>,
}

impl lunco_core::SceneResource for NetworkNotices {
    fn clear_scene(&mut self) {
        self.announced.clear();
    }
}

/// List each open Twin's declared hosts in Recent Events, and report entries
/// that are not host names.
fn announce_network_hosts(
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
    mut notices: ResMut<NetworkNotices>,
    status: Option<ResMut<lunco_status_core::status_bus::StatusBus>>,
    findings: Option<ResMut<lunco_workspace::twin_findings::TwinFindings>>,
) {
    let Some(workspace) = workspace else {
        return;
    };
    if !workspace.is_changed() && !notices.is_changed() {
        return;
    }
    let declared = workspace
        .twins()
        .filter_map(|(id, twin)| {
            let network = twin.manifest.as_ref()?.network.clone()?;
            Some((id, twin.manifest.as_ref()?.name.clone(), network))
        })
        .collect::<Vec<_>>();
    if let Some(mut findings) = findings {
        let mut invalid = Vec::new();
        for (id, _, network) in &declared {
            for list in [NetworkHostList::Fetch, NetworkHostList::Page] {
                for host in network.hosts(list) {
                    if !lunco_twin::NetworkManifest::is_host_name(host) {
                        invalid.push(lunco_workspace::twin_findings::TwinFinding {
                            twin: *id,
                            severity: lunco_core::DiagnosticSeverity::Warning,
                            code: "twin-network-host-invalid".to_owned(),
                            subject: host.clone(),
                            message: format!(
                                "twin.toml [network] {}: `{host}` is not a host name (a bare lower-case name such as `api.example.com`); it is ignored.",
                                list.key()
                            ),
                        });
                    }
                }
            }
        }
        findings.replace(NETWORK_PRODUCER, NETWORK_HOST_INVALID, invalid);
    }
    let Some(mut status) = status else {
        return;
    };
    let mut announced = Vec::new();
    for (id, name, network) in declared {
        let entry = (id, network);
        if !notices.announced.contains(&entry) {
            let list = |hosts: &[String]| {
                if hosts.is_empty() {
                    "none".to_owned()
                } else {
                    hosts.join(", ")
                }
            };
            status.push(
                NETWORK_SOURCE,
                lunco_status_core::status_bus::StatusLevel::Info,
                format!(
                    "Twin `{name}` may reach these hosts. Fetch: {}. Open pages: {}.",
                    list(&entry.1.fetch_hosts),
                    list(&entry.1.page_hosts)
                ),
            );
        }
        announced.push(entry);
    }
    if notices.announced != announced {
        notices.announced = announced;
    }
}

/// A Twin's watches end with it, before its names can be reused.
fn retire_twin_watches(closed: On<lunco_workspace::TwinClosed>, mut sources: ResMut<Sources>) {
    sources.stop_owned_by(closed.twin.raw());
}

/// The Twin whose script issued the command being handled, if any.
fn calling_twin(active: &ActiveCommandId) -> Option<u64> {
    match active.origin()? {
        CommandOrigin::Rhai { context, .. } => context
            .route
            .filter(|route| route.scope == RuntimeScope::Twin)
            .and_then(|route| route.owner_id),
        _ => None,
    }
}

/// Sleep for `duration`, waking early once `stop` is set.
fn pause(duration: Duration, stop: &AtomicBool) {
    let until = Instant::now() + duration;
    while !stop.load(Ordering::Relaxed) {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(CHECK));
    }
}

/// Admit the waiting samples as session inputs of the next fixed tick. A sample
/// whose watch has ended is dropped, so it cannot reach a Twin opened later.
fn admit_samples(
    sources: Res<Sources>,
    scene: Res<lunco_core::SceneTransitionCoordinator>,
    tick: Res<lunco_core_runtime::SimTick>,
    grid: Query<&lunco_core::GlobalEntityId, With<lunco_spatial::WorldGrid>>,
    mut pending: ResMut<PendingSessionInputs>,
    mut order: ResMut<lunco_control_core::SimulationInputOrderAllocator>,
    mut commands: Commands,
) {
    // Without a scene there is no tick to admit a sample into; it waits.
    let (Some(generation), Ok(grid)) = (scene.completed_generation(), grid.single()) else {
        return;
    };
    let Ok(receiver) = sources.receiver.lock() else {
        return;
    };
    for sample in receiver.try_iter() {
        sample.waiting.fetch_sub(1, Ordering::Relaxed);
        if sample.stop.load(Ordering::Relaxed) {
            continue;
        }
        let admitted = pending.admit(
            &mut order,
            SessionInputProducer::ExternalSource,
            *grid,
            generation,
            tick.0 + 1,
            SessionInputPayload::ExternalEvent {
                name: sample.event.to_owned(),
                data: sample.data,
            },
            None,
        );
        if let Err(message) = admitted {
            commands.trigger(lunco_core::RuntimeError {
                name: "external-sample-refused".to_owned(),
                message,
            });
        }
    }
}

fn unix_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn map<'a>(entries: impl IntoIterator<Item = (&'a str, TelemetryValue)>) -> TelemetryValue {
    TelemetryValue::Map(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

// --- Serial ports -----------------------------------------------------------

/// What a watch reads from each serial port it finds.
trait PortReader: Clone + Send + 'static {
    /// Name of the event that carries what the ports hold.
    const EVENT: &'static str;
    type State: Default + Send;

    /// Read `path` until it fails for good or `stop` is set. The scanner opens
    /// it again later.
    fn read(&self, path: &str, slot: &PortSlot<Self::State>, stop: &AtomicBool);

    /// The fields of one port in an event made at `now_s`. What is taken out of
    /// `state` is sent once.
    fn fields(state: &mut Self::State, now_s: f64) -> Vec<(&'static str, TelemetryValue)>;
}

/// The state of each present port, and whether it changed since the last event.
type PortStates<S> = Arc<Mutex<BTreeMap<String, (S, bool)>>>;

/// Where a reader keeps what its port last said.
struct PortSlot<S> {
    path: String,
    states: PortStates<S>,
}

impl<S: Default> PortSlot<S> {
    fn update(&self, change: impl FnOnce(&mut S)) {
        if let Ok(mut states) = self.states.lock() {
            let (state, fresh) = states.entry(self.path.clone()).or_default();
            change(state);
            *fresh = true;
        }
    }
}

/// The checked line settings of a serial watch.
fn line_settings(
    prefix: &str,
    baud: u32,
    parity: &str,
) -> Result<(u32, serialport::Parity), String> {
    if !port_prefix_allowed(prefix) {
        return Err(format!(
            "prefix must name serial ports: {PREFIX_FORM}, not `{prefix}`"
        ));
    }
    if !matches!(
        baud,
        2400 | 4800 | 9600 | 19200 | 38400 | 57600 | 115200 | 230400
    ) {
        return Err(format!("unsupported baud rate {baud}"));
    }
    let parity = match parity {
        "" | "none" => serialport::Parity::None,
        "even" => serialport::Parity::Even,
        "odd" => serialport::Parity::Odd,
        other => return Err(format!("parity must be none, even or odd, not `{other}`")),
    };
    Ok((baud, parity))
}

/// Start a scanner for `prefix` unless the same watch already runs.
fn watch_ports<R: PortReader>(
    sources: &mut Sources,
    name: String,
    config: String,
    twin: Option<u64>,
    prefix: String,
    reader: R,
) -> Result<(), String> {
    if let Some(outbox) = sources.start(name, config, twin) {
        std::thread::Builder::new()
            .name("serial-scan".to_owned())
            .spawn(move || scan(prefix, reader, outbox))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

// --- Modbus RTU ------------------------------------------------------------

#[derive(Default)]
struct RegisterState {
    registers: Vec<u16>,
    error: String,
    time_s: f64,
}

#[derive(Clone, Copy)]
struct Request {
    baud: u32,
    parity: serialport::Parity,
    address: u8,
    /// Read function: 0x03 holding or 0x04 input registers.
    function: u8,
    start: u16,
    count: u16,
    period: Duration,
}

#[on_command(WatchModbus)]
fn on_watch_modbus(
    trigger: On<WatchModbus>,
    mut sources: ResMut<Sources>,
    active: Option<Res<ActiveCommandId>>,
) -> Result<Ack, String> {
    let command = trigger.event();
    let (baud, parity) = line_settings(&command.prefix, command.baud, &command.parity)?;
    if command.address == 0 || command.address > 247 {
        return Err("address must be 1 to 247".to_owned());
    }
    if command.count == 0 || command.count > 125 {
        return Err("count must be 1 to 125 registers".to_owned());
    }
    if !(20..=60_000).contains(&command.period_ms) {
        return Err(format!(
            "period_ms must be 20 to 60000, not {}",
            command.period_ms
        ));
    }
    let function = match command.registers.as_str() {
        "" | "holding" => 0x03,
        "input" => 0x04,
        other => {
            return Err(format!("registers must be holding or input, not `{other}`"));
        }
    };
    let request = Request {
        baud,
        parity,
        address: command.address,
        function,
        start: command.start,
        count: command.count,
        period: Duration::from_millis(command.period_ms),
    };
    let prefix = command.prefix.clone();
    let config = format!(
        "{} {:?} {} {} {} {} {}",
        command.baud,
        parity,
        command.address,
        function,
        command.start,
        command.count,
        command.period_ms
    );
    watch_ports(
        &mut sources,
        format!("modbus:{prefix}"),
        config,
        active.as_deref().and_then(calling_twin),
        prefix,
        request,
    )?;
    Ok(Ack::new(OpId::new()))
}

#[cfg(unix)]
const PREFIX_FORM: &str = "a /dev/ path such as /dev/ttyUSB or /dev/serial/by-id/usb-";
#[cfg(windows)]
const PREFIX_FORM: &str = "a COM name such as COM or COM3";

fn port_prefix_allowed(prefix: &str) -> bool {
    if cfg!(windows) {
        prefix.starts_with("COM")
    } else {
        prefix.starts_with("/dev/") && prefix.len() > "/dev/".len()
    }
}

/// The serial ports present now whose names start with `prefix`: the entries of
/// the directory it names, such as `/dev` or `/dev/serial/by-id`.
#[cfg(unix)]
fn present_ports(prefix: &str) -> Vec<String> {
    let dir = prefix.rsplit_once('/').map_or("", |(dir, _)| dir);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut ports = entries
        .filter_map(|entry| Some(entry.ok()?.path().to_str()?.to_owned()))
        .filter(|path| path.starts_with(prefix))
        .collect::<Vec<_>>();
    ports.sort();
    ports
}

/// The serial ports present now whose names start with `prefix`.
#[cfg(windows)]
fn present_ports(prefix: &str) -> Vec<String> {
    let mut ports = serialport::available_ports()
        .map(|ports| {
            ports
                .into_iter()
                .map(|port| port.port_name)
                .filter(|name| name.starts_with(prefix))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    ports.sort();
    ports
}

/// Keep one reader per present port and publish what they last saw.
fn scan<R: PortReader>(prefix: String, reader: R, outbox: Outbox) {
    let states: PortStates<R::State> = Arc::default();
    let mut readers: HashMap<String, std::thread::JoinHandle<()>> = HashMap::new();
    let mut retry_at: HashMap<String, Instant> = HashMap::new();
    let mut sent_ports: Vec<String> = Vec::new();
    let mut sent_at: Option<Instant> = None;
    while !outbox.stopped() {
        let present = present_ports(&prefix);
        for port in &present {
            let running = readers
                .get(port)
                .is_some_and(|reader| !reader.is_finished());
            let waiting = retry_at.get(port).is_some_and(|at| Instant::now() < *at);
            if !running && !waiting {
                let (reader, stop) = (reader.clone(), outbox.stop.clone());
                let slot = PortSlot {
                    path: port.clone(),
                    states: states.clone(),
                };
                readers.insert(
                    port.clone(),
                    std::thread::spawn(move || reader.read(&slot.path, &slot, &stop)),
                );
                retry_at.insert(port.clone(), Instant::now() + Duration::from_secs(3));
            }
        }
        // Pass a reading on as soon as it arrives. Without one, a heartbeat
        // still reports which ports are present. With a full outbox the readers
        // go on, and the next event carries what they hold by then.
        let event = {
            let Ok(mut states) = states.lock() else {
                break;
            };
            states.retain(|port, _| present.contains(port));
            let quiet = states.values().all(|(_, fresh)| !fresh)
                && states.keys().eq(sent_ports.iter())
                && sent_at.is_some_and(|at| at.elapsed() < HEARTBEAT);
            if quiet || outbox.is_full() {
                None
            } else {
                sent_ports = states.keys().cloned().collect();
                // Taken under the lock, so no reading is newer than its event.
                let now_s = unix_s();
                let ports = states.iter_mut().map(|(port, (state, fresh))| {
                    *fresh = false;
                    let mut fields = vec![("port", TelemetryValue::String(port.clone()))];
                    fields.extend(R::fields(state, now_s));
                    map(fields)
                });
                Some((now_s, ports.collect()))
            }
        };
        let Some((now_s, ports)) = event else {
            std::thread::sleep(CHECK);
            continue;
        };
        sent_at = Some(Instant::now());
        let snapshot = map([
            ("prefix", TelemetryValue::String(prefix.clone())),
            ("time_s", TelemetryValue::F64(now_s)),
            ("ports", TelemetryValue::Array(ports)),
        ]);
        if !outbox.send(R::EVENT, snapshot) {
            break;
        }
        std::thread::sleep(CHECK);
    }
    // The readers see the same flag; the watch ends once every port is closed.
    outbox.stop.store(true, Ordering::Relaxed);
    for reader in readers.into_values() {
        let _ = reader.join();
    }
}

/// An open serial port, held exclusively: on Unix `serialport` sets TIOCEXCL
/// and an exclusive `flock`, on Windows a COM port opens only once.
type Port = Box<dyn serialport::SerialPort>;

/// Why `path` could not be opened, saying what to do where there is a fix.
fn open_error(path: &str, error: &serialport::Error) -> String {
    use serialport::ErrorKind;
    match error.kind() {
        ErrorKind::NoDevice | ErrorKind::Io(std::io::ErrorKind::WouldBlock) => {
            format!("{path} is in use by another program or LunCoSim")
        }
        ErrorKind::Io(std::io::ErrorKind::PermissionDenied) => permission_hint(path),
        _ => format!("{path}: {error}"),
    }
}

/// On Unix a serial device is usually readable by its owning group only.
#[cfg(unix)]
fn permission_hint(path: &str) -> String {
    use std::os::unix::fs::MetadataExt;
    let group = std::fs::metadata(path)
        .ok()
        .map(|meta| group_name(meta.gid()).unwrap_or_else(|| format!("group {}", meta.gid())));
    match group {
        Some(group) => format!(
            "no permission to open {path}: it belongs to the `{group}` group. Add your user to it (`sudo usermod -aG {group} $USER`), then log out and in again."
        ),
        None => format!("no permission to open {path}."),
    }
}

#[cfg(windows)]
fn permission_hint(path: &str) -> String {
    format!("{path} is in use by another program, or Windows denied access to it")
}

#[cfg(unix)]
fn group_name(gid: u32) -> Option<String> {
    let mut group: libc::group = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0 as libc::c_char; 4096];
    let mut found: *mut libc::group = std::ptr::null_mut();
    // SAFETY: every pointer refers to a live local of the stated size, and the
    // name is read only when the call reports a result.
    unsafe {
        if libc::getgrgid_r(
            gid,
            &mut group,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        ) != 0
            || found.is_null()
        {
            return None;
        }
        Some(
            std::ffi::CStr::from_ptr(group.gr_name)
                .to_string_lossy()
                .into_owned(),
        )
    }
}

fn open_port(path: &str, baud: u32, parity: serialport::Parity) -> Result<Port, String> {
    serialport::new(path, baud)
        .data_bits(serialport::DataBits::Eight)
        .parity(parity)
        .stop_bits(serialport::StopBits::One)
        .flow_control(serialport::FlowControl::None)
        .timeout(REPLY_TIMEOUT)
        .open()
        .map_err(|error| open_error(path, &error))
}

fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0xFFFF, |crc, byte| {
        (0..8).fold(crc ^ u16::from(*byte), |crc, _| {
            if crc & 1 == 1 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            }
        })
    })
}

fn request_frame(request: Request) -> Vec<u8> {
    let mut frame = vec![request.address, request.function];
    frame.extend(request.start.to_be_bytes());
    frame.extend(request.count.to_be_bytes());
    let crc = crc16(&frame);
    frame.extend(crc.to_le_bytes());
    frame
}

/// The registers of a complete reply, or why it cannot be used.
fn decode_reply(request: Request, reply: &[u8]) -> Result<Vec<u16>, String> {
    if reply.len() < 5 {
        return Err("no reply".to_owned());
    }
    let (body, crc) = reply.split_at(reply.len() - 2);
    if crc16(body).to_le_bytes() != crc {
        return Err("bad checksum".to_owned());
    }
    if body[0] != request.address {
        return Err("reply from another address".to_owned());
    }
    if body[1] == request.function | 0x80 {
        return Err(format!("device exception {}", body[2]));
    }
    if body[1] != request.function || usize::from(body[2]) != 2 * usize::from(request.count) {
        return Err("unexpected reply".to_owned());
    }
    Ok(body[3..]
        .chunks_exact(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
        .collect())
}

fn exchange(port: &mut Port, request: Request) -> Result<Vec<u16>, String> {
    let frame = request_frame(request);
    port.clear(serialport::ClearBuffer::All)
        .map_err(|error| error.to_string())?;
    port.write_all(&frame).map_err(|error| error.to_string())?;
    let expected = 5 + 2 * usize::from(request.count);
    let mut reply = Vec::with_capacity(expected);
    let deadline = Instant::now() + REPLY_TIMEOUT;
    let mut buffer = [0u8; 256];
    while reply.len() < expected && !(reply.len() >= 5 && reply[1] == request.function | 0x80) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        port.set_timeout(left).map_err(|error| error.to_string())?;
        match port.read(&mut buffer) {
            Ok(0) => return Err("port closed".to_owned()),
            Ok(read) => reply.extend_from_slice(&buffer[..read]),
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => break,
            Err(error) => return Err(error.to_string()),
        }
    }
    decode_reply(request, &reply)
}

impl PortReader for Request {
    const EVENT: &'static str = "modbus.snapshot";
    type State = RegisterState;

    /// Poll one port until it fails repeatedly.
    fn read(&self, path: &str, slot: &PortSlot<RegisterState>, stop: &AtomicBool) {
        let publish = |registers: Vec<u16>, error: String| {
            slot.update(|state| {
                *state = RegisterState {
                    registers,
                    error,
                    time_s: unix_s(),
                };
            });
        };
        let mut port = match open_port(path, self.baud, self.parity) {
            Ok(port) => port,
            Err(error) => return publish(Vec::new(), error),
        };
        let mut failures = 0;
        while failures < 5 && !stop.load(Ordering::Relaxed) {
            let started = Instant::now();
            match exchange(&mut port, *self) {
                Ok(registers) => {
                    failures = 0;
                    publish(registers, String::new());
                }
                Err(error) => {
                    failures += 1;
                    if failures == 5 {
                        publish(Vec::new(), error);
                    }
                }
            }
            pause(self.period.saturating_sub(started.elapsed()), stop);
        }
    }

    fn fields(state: &mut RegisterState, now_s: f64) -> Vec<(&'static str, TelemetryValue)> {
        let registers = state
            .registers
            .iter()
            .map(|value| TelemetryValue::I64(i64::from(*value)))
            .collect();
        vec![
            ("error", TelemetryValue::String(state.error.clone())),
            ("time_s", TelemetryValue::F64(state.time_s)),
            ("valid", TelemetryValue::Bool(state.error.is_empty())),
            ("age_s", TelemetryValue::F64(now_s - state.time_s)),
            ("registers", TelemetryValue::Array(registers)),
        ]
    }
}

// --- Text lines ------------------------------------------------------------

/// Longest line passed on, in bytes. A longer one is reported without its text.
const LINE_LIMIT: usize = 1024;
/// Most lines one event carries for a port. Older ones are dropped, which shows
/// as a gap in the line count.
const LINES_HELD: usize = 256;

#[derive(Clone)]
struct LineReader {
    baud: u32,
    parity: serialport::Parity,
    /// Openings of any port for lines so far, in every watch.
    openings: Arc<AtomicU64>,
}

#[derive(Default)]
struct LineState {
    error: String,
    /// Which opening of a port the lines come from; it differs after a replug.
    connection: u64,
    /// Lines received on this connection.
    count: u64,
    lines: VecDeque<ReceivedLine>,
}

#[derive(Debug, PartialEq)]
struct ReceivedLine {
    number: u64,
    time_s: f64,
    /// The line without its line ending, or why its text is not available.
    text: Result<String, String>,
}

/// Splits received bytes into lines.
#[derive(Default)]
struct LineSplitter {
    /// Reading can start in the middle of a line, whose rest looks like a whole
    /// one, so nothing counts before the first line ending.
    started: bool,
    line: Vec<u8>,
    too_long: bool,
}

impl LineSplitter {
    /// The lines that `bytes` complete.
    fn split(&mut self, bytes: &[u8]) -> Vec<Result<String, String>> {
        let mut lines = Vec::new();
        for byte in bytes {
            if *byte != b'\n' {
                if self.line.len() < LINE_LIMIT {
                    self.line.push(*byte);
                } else {
                    self.too_long = true;
                }
                continue;
            }
            let line = std::mem::take(&mut self.line);
            let too_long = std::mem::take(&mut self.too_long);
            if !std::mem::replace(&mut self.started, true) {
                continue;
            }
            lines.push(if too_long {
                Err(format!("the line is longer than {LINE_LIMIT} bytes"))
            } else {
                String::from_utf8(line)
                    .map(|text| text.trim_end_matches('\r').to_owned())
                    .map_err(|_| "the line is not UTF-8 text; check the baud rate".to_owned())
            });
        }
        lines
    }
}

impl PortReader for LineReader {
    const EVENT: &'static str = "serial.lines";
    type State = LineState;

    fn read(&self, path: &str, slot: &PortSlot<LineState>, stop: &AtomicBool) {
        let fail = |error: String| slot.update(|state| state.error = error);
        let mut port = match open_port(path, self.baud, self.parity) {
            Ok(port) => port,
            Err(error) => return fail(error),
        };
        // A board with native USB prints only while the host signals that it
        // listens. A port without modem lines has nothing to signal.
        if let Err(error) = port.write_data_terminal_ready(true) {
            debug!("[hardware] {path} takes no DTR signal: {error}");
        }
        if let Err(error) = port.set_timeout(CHECK) {
            return fail(format!("{path}: {error}"));
        }
        let connection = self.openings.fetch_add(1, Ordering::Relaxed) + 1;
        slot.update(|state| {
            *state = LineState {
                connection,
                ..default()
            };
        });
        let mut splitter = LineSplitter::default();
        let mut buffer = [0u8; 1024];
        while !stop.load(Ordering::Relaxed) {
            let read = match port.read(&mut buffer) {
                Ok(0) => return fail(format!("{path}: port closed")),
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => continue,
                Err(error) => return fail(format!("{path}: {error}")),
            };
            let time_s = unix_s();
            let lines = splitter.split(&buffer[..read]);
            if lines.is_empty() {
                continue;
            }
            slot.update(|state| {
                for text in lines {
                    state.count += 1;
                    if state.lines.len() == LINES_HELD {
                        state.lines.pop_front();
                    }
                    state.lines.push_back(ReceivedLine {
                        number: state.count,
                        time_s,
                        text,
                    });
                }
            });
        }
    }

    fn fields(state: &mut LineState, _now_s: f64) -> Vec<(&'static str, TelemetryValue)> {
        let count = |value: u64| TelemetryValue::I64(i64::try_from(value).unwrap_or(i64::MAX));
        let lines = state
            .lines
            .drain(..)
            .map(|line| {
                let (text, error) = match line.text {
                    Ok(text) => (text, String::new()),
                    Err(error) => (String::new(), error),
                };
                map([
                    ("number", count(line.number)),
                    ("time_s", TelemetryValue::F64(line.time_s)),
                    ("text", TelemetryValue::String(text)),
                    ("error", TelemetryValue::String(error)),
                ])
            })
            .collect();
        vec![
            ("error", TelemetryValue::String(state.error.clone())),
            ("connection", count(state.connection)),
            ("count", count(state.count)),
            ("lines", TelemetryValue::Array(lines)),
        ]
    }
}

#[on_command(WatchSerialLines)]
fn on_watch_serial_lines(
    trigger: On<WatchSerialLines>,
    mut sources: ResMut<Sources>,
    active: Option<Res<ActiveCommandId>>,
) -> Result<Ack, String> {
    let command = trigger.event();
    let prefix = command.prefix.clone();
    let (baud, parity) = line_settings(&prefix, command.baud, &command.parity)?;
    let openings = sources.line_openings.clone();
    watch_ports(
        &mut sources,
        format!("lines:{prefix}"),
        format!("{baud} {parity:?}"),
        active.as_deref().and_then(calling_twin),
        prefix,
        LineReader {
            baud,
            parity,
            openings,
        },
    )?;
    Ok(Ack::new(OpId::new()))
}

#[on_command(UnwatchSerialLines)]
fn on_unwatch_serial_lines(
    trigger: On<UnwatchSerialLines>,
    mut sources: ResMut<Sources>,
) -> Result<Ack, Reject> {
    let prefix = &trigger.event().prefix;
    if !sources.stop(&format!("lines:{prefix}")) {
        return Err(Reject::InvalidOp(format!(
            "no serial line watch runs for {prefix}"
        )));
    }
    Ok(Ack::new(OpId::new()))
}

// --- JSON over HTTPS -------------------------------------------------------

fn value_of(json: serde_json::Value) -> TelemetryValue {
    use serde_json::Value;
    match json {
        // Scripts see a missing value as an empty string rather than a number.
        Value::Null => TelemetryValue::String(String::new()),
        Value::Bool(value) => TelemetryValue::Bool(value),
        Value::Number(number) => number.as_i64().map_or_else(
            || TelemetryValue::F64(number.as_f64().unwrap_or(f64::NAN)),
            TelemetryValue::I64,
        ),
        Value::String(value) => TelemetryValue::String(value),
        Value::Array(values) => TelemetryValue::Array(values.into_iter().map(value_of).collect()),
        Value::Object(entries) => TelemetryValue::Map(
            entries
                .into_iter()
                .map(|(key, value)| (key, value_of(value)))
                .collect(),
        ),
    }
}

fn fetch(url: &str) -> Result<TelemetryValue, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        // A redirect could leave the allowed host.
        .max_redirects(0)
        .build()
        .into();
    let text = agent
        .get(url)
        .call()
        .and_then(|mut reply| reply.body_mut().read_to_string())
        .map_err(|error| error.to_string())?;
    serde_json::from_str(&text)
        .map(value_of)
        .map_err(|error| error.to_string())
}

#[on_command(WatchJson)]
fn on_watch_json(
    trigger: On<WatchJson>,
    mut sources: ResMut<Sources>,
    active: Option<Res<ActiveCommandId>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
) -> Result<Ack, String> {
    let command = trigger.event();
    let caller = active.as_deref().and_then(calling_twin);
    check_declared_host(
        workspace.as_deref(),
        caller,
        NetworkHostList::Fetch,
        &command.url,
    )?;
    let (id, url) = (command.id.clone(), command.url.clone());
    let every = Duration::from_secs(command.every_s.max(60));
    let config = format!("{url} {}", command.every_s);
    let name = format!("json:{id}");
    // A repeated request comes from a script that started over and has no document,
    // so it is fetched at once rather than at the old watch's next turn.
    sources.stop(&name);
    if let Some(outbox) = sources.start(name, config, caller) {
        std::thread::Builder::new()
            .name("json-watch".to_owned())
            .spawn(move || {
                while !outbox.stopped() {
                    if outbox.is_full() {
                        pause(HEARTBEAT, &outbox.stop);
                        continue;
                    }
                    let (ok, error, body, wait) = match fetch(&url) {
                        Ok(body) => (true, String::new(), body, every),
                        Err(error) => (false, error, map([]), Duration::from_secs(60)),
                    };
                    let event = map([
                        ("id", TelemetryValue::String(id.clone())),
                        ("ok", TelemetryValue::Bool(ok)),
                        ("error", TelemetryValue::String(error)),
                        ("time_s", TelemetryValue::F64(unix_s())),
                        ("body", body),
                    ]);
                    if !outbox.send("fetch.json", event) {
                        return;
                    }
                    pause(wait, &outbox.stop);
                }
            })
            .map_err(|error| error.to_string())?;
    }
    Ok(Ack::new(OpId::new()))
}

#[on_command(UnwatchModbus)]
fn on_unwatch_modbus(
    trigger: On<UnwatchModbus>,
    mut sources: ResMut<Sources>,
) -> Result<Ack, Reject> {
    let prefix = &trigger.event().prefix;
    if !sources.stop(&format!("modbus:{prefix}")) {
        return Err(Reject::InvalidOp(format!(
            "no Modbus watch runs for {prefix}"
        )));
    }
    Ok(Ack::new(OpId::new()))
}

#[on_command(UnwatchJson)]
fn on_unwatch_json(trigger: On<UnwatchJson>, mut sources: ResMut<Sources>) -> Result<Ack, Reject> {
    let id = &trigger.event().id;
    if !sources.stop(&format!("json:{id}")) {
        return Err(Reject::InvalidOp(format!("no JSON watch named {id}")));
    }
    Ok(Ack::new(OpId::new()))
}

#[on_command(OpenWebPage)]
fn on_open_web_page(
    trigger: On<OpenWebPage>,
    active: Option<Res<ActiveCommandId>>,
    workspace: Option<Res<lunco_workspace::WorkspaceResource>>,
) -> Result<Ack, String> {
    let url = &trigger.event().url;
    let caller = active.as_deref().and_then(calling_twin);
    check_declared_host(workspace.as_deref(), caller, NetworkHostList::Page, url)?;
    webbrowser::open(url).map_err(|error| error.to_string())?;
    Ok(Ack::new(OpId::new()))
}

register_commands!(
    on_watch_modbus,
    on_watch_serial_lines,
    on_watch_json,
    on_unwatch_modbus,
    on_unwatch_serial_lines,
    on_unwatch_json,
    on_open_web_page
);

#[cfg(test)]
mod tests {
    use super::*;

    fn request(count: u16) -> Request {
        Request {
            baud: 4800,
            parity: serialport::Parity::None,
            address: 1,
            function: 0x03,
            start: 0,
            count,
            period: Duration::from_millis(500),
        }
    }

    #[test]
    fn frames_a_read_request_and_decodes_only_a_sound_reply() {
        assert_eq!(request_frame(request(1)), [1, 3, 0, 0, 0, 1, 0x84, 0x0A]);
        let mut reply = vec![1, 3, 2, 0, 25];
        reply.extend(crc16(&reply).to_le_bytes());
        assert_eq!(decode_reply(request(1), &reply), Ok(vec![25]));
        reply[4] = 26;
        assert_eq!(
            decode_reply(request(1), &reply),
            Err("bad checksum".to_owned())
        );
        assert_eq!(decode_reply(request(1), &[]), Err("no reply".to_owned()));
    }

    #[test]
    fn reads_input_registers_with_function_four() {
        let input = Request {
            function: 0x04,
            ..request(1)
        };
        assert_eq!(request_frame(input), [1, 4, 0, 0, 0, 1, 0x31, 0xCA]);
        let mut reply = vec![1, 4, 2, 0x01, 0x02];
        reply.extend(crc16(&reply).to_le_bytes());
        assert_eq!(decode_reply(input, &reply), Ok(vec![0x0102]));
        assert_eq!(
            decode_reply(request(1), &reply),
            Err("unexpected reply".to_owned()),
            "an input-register reply does not answer a holding-register read"
        );
        let mut exception = vec![1, 0x84, 2];
        exception.extend(crc16(&exception).to_le_bytes());
        assert_eq!(
            decode_reply(input, &exception),
            Err("device exception 2".to_owned())
        );
    }

    #[test]
    fn a_stopped_watch_starts_again_with_the_same_configuration() {
        let mut sources = Sources::default();
        let first = sources
            .start("json:sky".to_owned(), "a".to_owned(), None)
            .unwrap();
        assert!(
            sources
                .start("json:sky".to_owned(), "a".to_owned(), None)
                .is_none()
        );
        assert!(sources.stop("json:sky"));
        assert!(first.stopped());
        assert!(!sources.stop("json:sky"));
        assert!(
            sources
                .start("json:sky".to_owned(), "a".to_owned(), None)
                .is_some()
        );
    }

    #[test]
    fn samples_wait_for_a_running_scene_and_enter_it_as_session_inputs() {
        let mut app = App::new();
        app.init_resource::<Sources>()
            .init_resource::<lunco_core::SceneTransitionCoordinator>()
            .init_resource::<lunco_core_runtime::SimTick>()
            .init_resource::<PendingSessionInputs>()
            .init_resource::<lunco_control_core::SimulationInputOrderAllocator>()
            .insert_resource(Time::<Virtual>::default())
            .add_systems(
                Update,
                admit_samples.run_if(lunco_time::simulation_is_running),
            );
        let grid = lunco_core::GlobalEntityId::from_raw(42);
        app.world_mut().spawn((lunco_spatial::WorldGrid, grid));
        let (kept, ended) = {
            let mut sources = app.world_mut().resource_mut::<Sources>();
            let mut start = |name: &str| {
                sources
                    .start(name.to_owned(), String::new(), None)
                    .expect("a new watch")
            };
            (start("modbus:a"), start("modbus:b"))
        };
        let reading = |value| TelemetryValue::F64(value);
        while !kept.is_full() {
            assert!(kept.send("modbus.snapshot", reading(1.5)));
        }
        assert!(ended.send("modbus.snapshot", reading(2.5)));
        let waiting = |app: &App| app.world().resource::<PendingSessionInputs>().len();

        app.update();
        assert_eq!(waiting(&app), 0, "no scene is loaded");
        {
            let mut scene = app
                .world_mut()
                .resource_mut::<lunco_core::SceneTransitionCoordinator>();
            let (path, root_prim) = ("scene".to_owned(), "/World".to_owned());
            scene.admit(lunco_core::SceneTransitionRequest::load(
                path.clone(),
                root_prim.clone(),
            ));
            scene.take_admitted().expect("an admitted scene");
            let load = scene.start(lunco_core::SceneTransition::Load { path, root_prim });
            assert!(scene.complete(load));
        }
        app.world_mut().resource_mut::<Time<Virtual>>().pause();
        app.update();
        assert_eq!(waiting(&app), 0, "the simulation is paused");
        assert!(kept.is_full());

        app.world_mut().resource_mut::<Sources>().stop("modbus:b");
        app.world_mut().resource_mut::<Time<Virtual>>().unpause();
        app.update();
        assert!(!kept.is_full());
        let inputs = app.world().resource::<PendingSessionInputs>();
        assert_eq!(
            inputs.len(),
            SAMPLES_WAITING,
            "the sample of the ended watch is dropped"
        );
        for input in inputs.entries() {
            let record = input.record();
            assert_eq!(record.producer, SessionInputProducer::ExternalSource);
            assert_eq!((record.target, record.effective_tick), (grid, 1));
            assert_eq!(
                record.payload,
                SessionInputPayload::ExternalEvent {
                    name: "modbus.snapshot".to_owned(),
                    data: reading(1.5),
                }
            );
        }
    }

    #[test]
    fn a_failed_register_read_is_not_valid_and_a_kept_one_ages() {
        let fields = |error: &str| {
            let mut state = RegisterState {
                registers: vec![25],
                error: error.to_owned(),
                time_s: 100.0,
            };
            map(<Request as PortReader>::fields(&mut state, 101.5))
        };
        let field = |value: &TelemetryValue, name: &str| match value {
            TelemetryValue::Map(entries) => entries[name].clone(),
            other => panic!("a port is a map, not {other:?}"),
        };
        let good = fields("");
        assert_eq!(field(&good, "valid"), TelemetryValue::Bool(true));
        assert_eq!(field(&good, "age_s"), TelemetryValue::F64(1.5));
        assert_eq!(field(&good, "time_s"), TelemetryValue::F64(100.0));
        assert_eq!(
            field(&fields("no reply"), "valid"),
            TelemetryValue::Bool(false)
        );
    }

    #[test]
    fn closing_a_twin_stops_only_its_watches() {
        let mut app = App::new();
        app.init_resource::<Sources>()
            .add_observer(retire_twin_watches);
        let (own, other, application) = {
            let mut sources = app.world_mut().resource_mut::<Sources>();
            (
                sources
                    .start("json:a".to_owned(), "a".to_owned(), Some(7))
                    .unwrap(),
                sources
                    .start("json:b".to_owned(), "b".to_owned(), Some(8))
                    .unwrap(),
                sources
                    .start("modbus:/dev/ttyUSB".to_owned(), "m".to_owned(), None)
                    .unwrap(),
            )
        };
        app.world_mut().trigger(lunco_workspace::TwinClosed {
            twin: lunco_workspace::TwinId::new(7),
            root: std::path::PathBuf::from("/twin/a"),
            was_active: true,
        });
        assert!(own.stopped());
        assert!(!other.stopped());
        assert!(!application.stopped());
        let sources = app.world().resource::<Sources>();
        assert!(!sources.watches.contains_key("json:a"));
        assert_eq!(sources.watches.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_second_open_of_a_port_fails_naming_it() {
        // A pseudo-terminal pair stands in for a serial adapter.
        let (master, slave) = serialport::TTYPort::pair().expect("a pseudo-terminal opens");
        let path = serialport::SerialPort::name(&slave).expect("the pseudo-terminal has a name");
        drop(slave);
        let first = open_port(&path, 9600, serialport::Parity::None)
            .expect("the first reader opens the port");
        let second = open_port(&path, 9600, serialport::Parity::None)
            .err()
            .expect("a second reader is refused");
        assert!(
            second.contains(&path) && second.contains("in use"),
            "{second}"
        );
        drop(first);
        drop(
            open_port(&path, 9600, serialport::Parity::None)
                .expect("the port opens again once released"),
        );
        drop(master);
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_permission_says_which_group_to_join() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: plain query of the effective user id.
        if unsafe { libc::geteuid() } == 0 {
            return; // root opens any file; the diagnostic cannot be observed
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ttyUSB9");
        std::fs::write(&path, b"").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let path = path.to_str().unwrap();
        let error = open_port(path, 9600, serialport::Parity::None)
            .err()
            .expect("the port is refused");
        assert!(
            error.contains("no permission to open") && error.contains("sudo usermod -aG"),
            "{error}"
        );
    }

    #[test]
    fn lines_count_from_the_first_whole_one() {
        let mut splitter = LineSplitter::default();
        // Reading started inside a line: `70` could be the end of `570`.
        assert_eq!(splitter.split(b"70\r\n57"), []);
        assert_eq!(
            splitter.split(b"1\r\n\n572\n5"),
            [
                Ok("571".to_owned()),
                Ok(String::new()),
                Ok("572".to_owned())
            ]
        );
        assert_eq!(splitter.split(b""), [], "a pause completes no line");
        assert_eq!(splitter.split(b"73\n"), [Ok("573".to_owned())]);
        let refused = splitter.split(b"\xff\xfe\n");
        assert!(refused[0].as_ref().unwrap_err().contains("baud rate"));
        let mut long = vec![b'7'; LINE_LIMIT + 1];
        long.push(b'\n');
        let refused = splitter.split(&long);
        assert!(refused[0].as_ref().unwrap_err().contains("longer than"));
        assert_eq!(splitter.split(b"574\n"), [Ok("574".to_owned())]);
    }

    /// What one port row of a `serial.lines` event holds.
    #[cfg(unix)]
    #[derive(Debug, Default)]
    struct PortRow {
        error: String,
        connection: i64,
        count: i64,
        lines: Vec<(i64, String)>,
    }

    /// Wait for the next event with a port row that `wanted` accepts.
    #[cfg(unix)]
    fn port_row(receiver: &Receiver<Sample>, wanted: impl Fn(&PortRow) -> bool) -> PortRow {
        let field = |value: &TelemetryValue, name: &str| match value {
            TelemetryValue::Map(entries) => entries
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
                .unwrap_or_else(|| panic!("no field {name}")),
            other => panic!("not a map: {other:?}"),
        };
        let array = |value| match value {
            TelemetryValue::Array(values) => values,
            other => panic!("not an array: {other:?}"),
        };
        let text = |value| match value {
            TelemetryValue::String(value) => value,
            other => panic!("not text: {other:?}"),
        };
        let integer = |value| match value {
            TelemetryValue::I64(value) => value,
            other => panic!("not an integer: {other:?}"),
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Ok(sample) =
            receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            sample.waiting.fetch_sub(1, Ordering::Relaxed);
            assert_eq!(sample.event, "serial.lines");
            for port in array(field(&sample.data, "ports")) {
                let row = PortRow {
                    error: text(field(&port, "error")),
                    connection: integer(field(&port, "connection")),
                    count: integer(field(&port, "count")),
                    lines: array(field(&port, "lines"))
                        .iter()
                        .map(|line| (integer(field(line, "number")), text(field(line, "text"))))
                        .collect(),
                };
                if wanted(&row) {
                    return row;
                }
            }
        }
        panic!("no such port row arrived");
    }

    #[cfg(unix)]
    #[test]
    fn a_line_watch_sends_each_line_once_and_ends_with_its_port_closed() {
        // A pseudo-terminal pair stands in for a board.
        let (mut board, slave) = serialport::TTYPort::pair().expect("a pseudo-terminal opens");
        let path = serialport::SerialPort::name(&slave).expect("the pseudo-terminal has a name");
        drop(slave);
        let other = open_port(&path, 115200, serialport::Parity::None).expect("it opens");
        let (sender, receiver) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let watch = {
            let (path, stop) = (path.clone(), stop.clone());
            let reader = LineReader {
                baud: 115200,
                parity: serialport::Parity::None,
                openings: Arc::default(),
            };
            let outbox = Outbox {
                sender,
                stop,
                waiting: Arc::default(),
            };
            std::thread::spawn(move || scan(path, reader, outbox))
        };
        let refused = port_row(&receiver, |row| !row.error.is_empty());
        assert!(refused.error.contains("in use"), "{refused:?}");
        assert_eq!(refused.connection, 0);
        // The watch opens the port once the other program lets go of it.
        drop(other);
        let opened = port_row(&receiver, |row| row.connection == 1);
        assert_eq!((opened.error.as_str(), opened.count), ("", 0));

        let mut received = Vec::new();
        board.write_all(b"70\r\n570\r\n571\r\n").unwrap();
        while received.len() < 2 {
            received.extend(port_row(&receiver, |row| !row.lines.is_empty()).lines);
        }
        board.write_all(b"572\r\n").unwrap();
        let last = port_row(&receiver, |row| !row.lines.is_empty());
        assert_eq!(last.count, 3);
        received.extend(last.lines);
        assert_eq!(
            received,
            [(1, "570".into()), (2, "571".into()), (3, "572".into())]
        );
        let heartbeat = port_row(&receiver, |_| true);
        assert_eq!((heartbeat.count, heartbeat.lines.len()), (3, 0));

        stop.store(true, Ordering::Relaxed);
        watch.join().unwrap();
        drop(
            open_port(&path, 115200, serialport::Parity::None)
                .expect("the ended watch released the port"),
        );
    }

    #[test]
    fn port_prefixes_name_serial_ports() {
        if cfg!(windows) {
            assert!(port_prefix_allowed("COM") && port_prefix_allowed("COM3"));
            assert!(!port_prefix_allowed("/dev/ttyUSB"));
        } else {
            for prefix in ["/dev/ttyUSB", "/dev/ttyACM", "/dev/serial/by-id/usb-1a86"] {
                assert!(port_prefix_allowed(prefix), "{prefix}");
            }
            for prefix in ["", "/dev/", "COM3", "ttyUSB"] {
                assert!(!port_prefix_allowed(prefix), "{prefix}");
            }
        }
    }

    #[test]
    fn a_stopped_pause_returns_at_once() {
        let stop = AtomicBool::new(true);
        let started = Instant::now();
        pause(Duration::from_secs(60), &stop);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn reaches_only_exactly_declared_https_hosts() {
        let root = tempfile::tempdir().unwrap();
        let mut manifest = lunco_twin::TwinManifest::new("Hosts");
        manifest.network = Some(lunco_twin::NetworkManifest {
            fetch_hosts: vec!["api.open-meteo.com".into(), "Not A Host".into()],
            page_hosts: Vec::new(),
        });
        manifest
            .write(&root.path().join(lunco_twin::MANIFEST_FILENAME))
            .unwrap();
        let lunco_twin::TwinMode::Twin(opened) = lunco_twin::TwinMode::open(root.path()).unwrap()
        else {
            panic!("expected a Twin");
        };
        let mut workspace = lunco_workspace::WorkspaceResource::default();
        let twin = workspace.add_twin(opened);
        workspace.active_twin = Some(twin);
        let check = |caller, list, url| check_declared_host(Some(&workspace), caller, list, url);
        assert_eq!(
            check(
                None,
                NetworkHostList::Fetch,
                "https://api.open-meteo.com/v1?x=1"
            ),
            Ok(())
        );
        assert_eq!(
            check(
                Some(twin.raw()),
                NetworkHostList::Fetch,
                "https://api.open-meteo.com/v1"
            ),
            Ok(())
        );
        for url in [
            "http://api.open-meteo.com/v1",
            "https://api.open-meteo.com.evil.test/",
            "https://user@evil.test/api.open-meteo.com",
            "https://api.open-meteo.com:8443/v1",
            "https://Not A Host/",
        ] {
            assert!(check(None, NetworkHostList::Fetch, url).is_err(), "{url}");
        }
        let error = check(None, NetworkHostList::Page, "https://api.open-meteo.com/").unwrap_err();
        assert!(
            error.contains("`api.open-meteo.com`") && error.contains("page_hosts"),
            "{error}"
        );
        // A script of another Twin is held to its own (unknown here) Twin.
        assert!(
            check(
                Some(twin.raw() + 1),
                NetworkHostList::Fetch,
                "https://api.open-meteo.com/"
            )
            .is_err()
        );
    }
}
