//! Readings from outside the simulation, handed to scripts as events.
//!
//! Two read-only sources, both polled on their own threads:
//! - Modbus RTU holding registers (function 0x03) or input registers (0x04) on
//!   serial ports, read only and sent as `modbus.snapshot` events. Ports are opened through the `serialport` crate
//!   on Linux, macOS and Windows; a port is named by its device path, its
//!   stable `/dev/serial/by-id` link, or its `COM` name;
//! - JSON documents over HTTPS, sent as `fetch.json`.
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
//! A watch runs until `UnwatchModbus`/`UnwatchJson` ends it, the same name is
//! configured again, or the Twin whose script started it closes. A serial port
//! is held exclusively while a watch reads it, so a second reader — another
//! LunCoSim included — gets an error naming the port instead of sharing it.
//!
//! What a register or a JSON field means is decided by the scripts that receive
//! them; nothing here knows a device or a service.

use lunco_twin::NetworkHostList;
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bevy::prelude::*;
use lunco_command_contracts::{Ack, OpId, Reject};
use lunco_core::{
    ActiveCommandId, Command, CommandOrigin, RuntimeScope, on_command, register_commands,
};
use lunco_telemetry_core::{Severity, TelemetryEvent, TelemetryValue};

/// Poll the same register block on every serial port whose name starts with
/// `prefix`.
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

#[derive(Resource)]
struct Sources {
    sender: Sender<(&'static str, TelemetryValue)>,
    receiver: Mutex<Receiver<(&'static str, TelemetryValue)>>,
    watches: HashMap<String, Watch>,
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
        }
    }
}

impl Sources {
    /// The stop flag for a new watch, or `None` if it already runs as configured.
    /// The latest caller owns the watch either way.
    fn start(
        &mut self,
        name: String,
        config: String,
        twin: Option<u64>,
    ) -> Option<Arc<AtomicBool>> {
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
        Some(stop)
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
        .add_systems(Update, (deliver, announce_network_hosts))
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

fn deliver(sources: Res<Sources>, mut commands: Commands) {
    let Ok(receiver) = sources.receiver.lock() else {
        return;
    };
    for (name, data) in receiver.try_iter() {
        commands.trigger(TelemetryEvent {
            name: name.to_owned(),
            source: 0,
            severity: Severity::Info,
            data,
            timestamp: 0.0,
            sim_secs: 0.0,
            sim_tick: 0,
        });
    }
}

fn unix_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |elapsed| elapsed.as_secs_f64())
}

fn map<const N: usize>(entries: [(&str, TelemetryValue); N]) -> TelemetryValue {
    TelemetryValue::Map(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}

// --- Modbus RTU ------------------------------------------------------------

#[derive(Clone)]
struct PortState {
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
    if !port_prefix_allowed(&command.prefix) {
        return Err(format!(
            "prefix must name serial ports: {}, not `{}`",
            PREFIX_FORM, command.prefix
        ));
    }
    let baud = command.baud;
    if !matches!(baud, 2400 | 4800 | 9600 | 19200 | 38400 | 115200) {
        return Err(format!("unsupported baud rate {baud}"));
    }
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
    let parity = match command.parity.as_str() {
        "" | "none" => serialport::Parity::None,
        "even" => serialport::Parity::Even,
        "odd" => serialport::Parity::Odd,
        other => return Err(format!("parity must be none, even or odd, not `{other}`")),
    };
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
    if let Some(stop) = sources.start(
        format!("modbus:{prefix}"),
        config,
        active.as_deref().and_then(calling_twin),
    ) {
        let sender = sources.sender.clone();
        std::thread::Builder::new()
            .name("modbus-scan".to_owned())
            .spawn(move || scan(prefix, request, sender, stop))
            .map_err(|error| error.to_string())?;
    }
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

/// The serial ports present now whose names start with `prefix`.
#[cfg(unix)]
fn present_ports(prefix: &str) -> Vec<String> {
    // Device nodes, plus the stable links udev keeps for each adapter.
    let mut ports = Vec::new();
    for dir in ["/dev", "/dev/serial/by-id", "/dev/serial/by-path"] {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        ports.extend(
            entries
                .filter_map(|entry| Some(entry.ok()?.path().to_str()?.to_owned()))
                .filter(|path| path.starts_with(prefix)),
        );
    }
    ports.sort();
    ports.dedup();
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
fn scan(
    prefix: String,
    request: Request,
    sender: Sender<(&'static str, TelemetryValue)>,
    stop: Arc<AtomicBool>,
) {
    let states: Arc<Mutex<BTreeMap<String, PortState>>> = Arc::default();
    let mut readers: HashMap<String, std::thread::JoinHandle<()>> = HashMap::new();
    let mut retry_at: HashMap<String, Instant> = HashMap::new();
    let mut sent: Vec<(String, f64)> = Vec::new();
    let mut sent_at: Option<Instant> = None;
    while !stop.load(Ordering::Relaxed) {
        let present = present_ports(&prefix);
        for port in &present {
            let running = readers
                .get(port)
                .is_some_and(|reader| !reader.is_finished());
            let waiting = retry_at.get(port).is_some_and(|at| Instant::now() < *at);
            if !running && !waiting {
                let (port_name, states, stop) = (port.clone(), states.clone(), stop.clone());
                readers.insert(
                    port.clone(),
                    std::thread::spawn(move || read_port(port_name, request, states, stop)),
                );
                retry_at.insert(port.clone(), Instant::now() + Duration::from_secs(3));
            }
        }
        let (ports, stamps) = {
            let Ok(mut states) = states.lock() else {
                break;
            };
            states.retain(|port, _| present.contains(port));
            let stamps: Vec<(String, f64)> = states
                .iter()
                .map(|(port, state)| (port.clone(), state.time_s))
                .collect();
            let ports = states
                .iter()
                .map(|(port, state)| {
                    map([
                        ("port", TelemetryValue::String(port.clone())),
                        ("error", TelemetryValue::String(state.error.clone())),
                        ("time_s", TelemetryValue::F64(state.time_s)),
                        (
                            "registers",
                            TelemetryValue::Array(
                                state
                                    .registers
                                    .iter()
                                    .map(|value| TelemetryValue::I64(i64::from(*value)))
                                    .collect(),
                            ),
                        ),
                    ])
                })
                .collect();
            (ports, stamps)
        };
        // Pass a reading on as soon as it arrives. Without one, a heartbeat
        // still reports which ports are present.
        if stamps == sent && sent_at.is_some_and(|at| at.elapsed() < HEARTBEAT) {
            std::thread::sleep(CHECK);
            continue;
        }
        sent = stamps;
        sent_at = Some(Instant::now());
        let snapshot = map([
            ("time_s", TelemetryValue::F64(unix_s())),
            ("ports", TelemetryValue::Array(ports)),
        ]);
        if sender.send(("modbus.snapshot", snapshot)).is_err() {
            break;
        }
        std::thread::sleep(CHECK);
    }
    // The readers see the same flag; the watch ends once every port is closed.
    stop.store(true, Ordering::Relaxed);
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

/// Poll one port until it fails repeatedly; the scanner then opens it again.
fn read_port(
    path: String,
    request: Request,
    states: Arc<Mutex<BTreeMap<String, PortState>>>,
    stop: Arc<AtomicBool>,
) {
    let publish = |registers: Vec<u16>, error: String| {
        if let Ok(mut states) = states.lock() {
            states.insert(
                path.clone(),
                PortState {
                    registers,
                    error,
                    time_s: unix_s(),
                },
            );
        }
    };
    let mut port = match open_port(&path, request.baud, request.parity) {
        Ok(port) => port,
        Err(error) => return publish(Vec::new(), error),
    };
    let mut failures = 0;
    while failures < 5 && !stop.load(Ordering::Relaxed) {
        let started = Instant::now();
        match exchange(&mut port, request) {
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
        pause(request.period.saturating_sub(started.elapsed()), &stop);
    }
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
    if let Some(stop) = sources.start(name, config, caller) {
        let sender = sources.sender.clone();
        std::thread::Builder::new()
            .name("json-watch".to_owned())
            .spawn(move || {
                while !stop.load(Ordering::Relaxed) {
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
                    if sender.send(("fetch.json", event)).is_err() {
                        return;
                    }
                    pause(wait, &stop);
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
    on_watch_json,
    on_unwatch_modbus,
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
        assert!(first.load(Ordering::Relaxed));
        assert!(!sources.stop("json:sky"));
        assert!(
            sources
                .start("json:sky".to_owned(), "a".to_owned(), None)
                .is_some()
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
        assert!(own.load(Ordering::Relaxed));
        assert!(!other.load(Ordering::Relaxed));
        assert!(!application.load(Ordering::Relaxed));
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
