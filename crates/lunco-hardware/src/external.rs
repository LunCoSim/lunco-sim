//! Readings from outside the simulation, handed to scripts as events.
//!
//! Two read-only sources, both polled on their own threads:
//! - Modbus RTU holding registers on serial ports (function 0x03 only), sent as
//!   `modbus.snapshot` events;
//! - JSON documents over HTTPS from an allow-listed host, sent as `fetch.json`.
//!
//! `OpenWebPage` shows an allow-listed page in the user's browser.
//!
//! A watch runs until `UnwatchModbus`/`UnwatchJson` ends it, the same name is
//! configured again, or the Twin whose script started it closes. A serial port
//! is held exclusively while a watch reads it, so a second reader — another
//! LunCoSim included — gets an error naming the port instead of sharing it.
//!
//! What a register or a JSON field means is decided by the scripts that receive
//! them; nothing here knows a device or a service.

use std::collections::{BTreeMap, HashMap};
use std::ffi::CString;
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

/// Poll the same register block on every serial port whose path starts with `prefix`.
#[Command(default)]
pub struct WatchModbus {
    /// `/dev/ttyUSB` or `/dev/ttyACM`.
    pub prefix: String,
    pub baud: u32,
    pub address: u8,
    pub start: u16,
    pub count: u16,
    pub period_ms: u64,
}

/// Fetch a JSON document now and then every `every_s` seconds.
#[Command(default)]
pub struct WatchJson {
    /// Name carried by the `fetch.json` events of this watch.
    pub id: String,
    pub url: String,
    pub every_s: u64,
}

/// End the Modbus watch started for `prefix`; its threads close their ports.
#[Command(default)]
pub struct UnwatchModbus {
    pub prefix: String,
}

/// End the JSON watch named `id`.
#[Command(default)]
pub struct UnwatchJson {
    pub id: String,
}

/// Open a page in the user's web browser.
#[Command(default)]
pub struct OpenWebPage {
    pub url: String,
}

/// Hosts a script may show in the browser.
const PAGE_HOSTS: &str = "www.google.com,www.openstreetmap.org";
/// Comma-separated hosts `WatchJson` may contact; replaces the default.
const HOSTS_ENV: &str = "LUNCO_FETCH_HOSTS";
const DEFAULT_HOSTS: &str = "api.open-meteo.com";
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
    app.init_resource::<Sources>()
        .add_systems(Update, deliver)
        .add_observer(retire_twin_watches);
    register_all_commands(app);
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
    baud: libc::speed_t,
    address: u8,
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
    if !matches!(command.prefix.as_str(), "/dev/ttyUSB" | "/dev/ttyACM") {
        return Err("prefix must be /dev/ttyUSB or /dev/ttyACM".to_owned());
    }
    let baud = match command.baud {
        2400 => libc::B2400,
        4800 => libc::B4800,
        9600 => libc::B9600,
        19200 => libc::B19200,
        38400 => libc::B38400,
        115200 => libc::B115200,
        other => return Err(format!("unsupported baud rate {other}")),
    };
    if command.address == 0 || command.address > 247 {
        return Err("address must be 1 to 247".to_owned());
    }
    if command.count == 0 || command.count > 125 {
        return Err("count must be 1 to 125 registers".to_owned());
    }
    let request = Request {
        baud,
        address: command.address,
        start: command.start,
        count: command.count,
        period: Duration::from_millis(command.period_ms.clamp(20, 60_000)),
    };
    let prefix = command.prefix.clone();
    let config = format!(
        "{} {} {} {} {}",
        command.baud, command.address, command.start, command.count, command.period_ms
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

fn present_ports(prefix: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir("/dev") else {
        return Vec::new();
    };
    let mut ports: Vec<String> = entries
        .filter_map(|entry| Some(entry.ok()?.path().to_str()?.to_owned()))
        .filter(|path| path.starts_with(prefix))
        .collect();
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

/// An open descriptor; `exclusive` when this value set the tty's TIOCEXCL.
struct Port(libc::c_int, bool);

impl Drop for Port {
    fn drop(&mut self) {
        // SAFETY: the descriptor is owned by this value and closed exactly once.
        // TIOCEXCL belongs to the tty, so the reader that set it clears it.
        unsafe {
            if self.1 {
                libc::ioctl(self.0, libc::TIOCNXCL);
            }
            libc::close(self.0)
        };
    }
}

fn os_error() -> String {
    let error = std::io::Error::last_os_error();
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        "no permission".to_owned()
    } else {
        error.to_string()
    }
}

fn in_use(path: &CString) -> String {
    format!(
        "{} is in use by another program or LunCoSim",
        path.to_string_lossy()
    )
}

fn open_port(path: &str, baud: libc::speed_t) -> Result<Port, String> {
    let path = CString::new(path).map_err(|error| error.to_string())?;
    // SAFETY: `path` is a valid C string and `tty` is initialised by `tcgetattr`
    // before any other use; every return value is checked.
    unsafe {
        let fd = libc::open(
            path.as_ptr(),
            libc::O_RDWR | libc::O_NOCTTY | libc::O_NONBLOCK | libc::O_CLOEXEC,
        );
        if fd < 0 {
            return Err(
                if std::io::Error::last_os_error().raw_os_error() == Some(libc::EBUSY) {
                    in_use(&path)
                } else {
                    os_error()
                },
            );
        }
        let mut port = Port(fd, false);
        // One reader per port: an advisory lock excludes other LunCoSim
        // instances, and TIOCEXCL refuses further opens by other programs.
        if libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) != 0 {
            return Err(in_use(&path));
        }
        if libc::ioctl(fd, libc::TIOCEXCL) != 0 {
            return Err(os_error());
        }
        port.1 = true;
        let mut tty: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut tty) != 0 {
            return Err(os_error());
        }
        libc::cfmakeraw(&mut tty);
        tty.c_cflag &= !(libc::CSTOPB | libc::PARENB | libc::CRTSCTS);
        tty.c_cflag |= libc::CLOCAL | libc::CREAD | libc::CS8;
        libc::cfsetispeed(&mut tty, baud);
        libc::cfsetospeed(&mut tty, baud);
        if libc::tcsetattr(fd, libc::TCSANOW, &tty) != 0 {
            return Err(os_error());
        }
        Ok(port)
    }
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
    let mut frame = vec![request.address, 0x03];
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
    if body[1] == 0x83 {
        return Err(format!("device exception {}", body[2]));
    }
    if body[1] != 0x03 || usize::from(body[2]) != 2 * usize::from(request.count) {
        return Err("unexpected reply".to_owned());
    }
    Ok(body[3..]
        .chunks_exact(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
        .collect())
}

fn exchange(port: &Port, request: Request) -> Result<Vec<u16>, String> {
    let frame = request_frame(request);
    // SAFETY: the descriptor is open and both buffers outlive the calls.
    unsafe {
        libc::tcflush(port.0, libc::TCIOFLUSH);
        if libc::write(port.0, frame.as_ptr().cast(), frame.len()) != frame.len() as isize {
            return Err(os_error());
        }
    }
    let expected = 5 + 2 * usize::from(request.count);
    let mut reply = Vec::with_capacity(expected);
    let deadline = Instant::now() + REPLY_TIMEOUT;
    let mut buffer = [0u8; 256];
    while reply.len() < expected && !(reply.len() >= 5 && reply[1] == 0x83) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        let mut waiting = libc::pollfd {
            fd: port.0,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd and a buffer of the stated length.
        unsafe {
            if libc::poll(&mut waiting, 1, left.as_millis() as libc::c_int) <= 0 {
                break;
            }
            let read = libc::read(port.0, buffer.as_mut_ptr().cast(), buffer.len());
            if read <= 0 {
                return Err("port closed".to_owned());
            }
            reply.extend_from_slice(&buffer[..read as usize]);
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
    let port = match open_port(&path, request.baud) {
        Ok(port) => port,
        Err(error) => return publish(Vec::new(), error),
    };
    let mut failures = 0;
    while failures < 5 && !stop.load(Ordering::Relaxed) {
        let started = Instant::now();
        match exchange(&port, request) {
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

fn host_allowed(url: &str, hosts: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    hosts.split(',').any(|allowed| allowed.trim() == host)
}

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
) -> Result<Ack, String> {
    let command = trigger.event();
    let hosts = std::env::var(HOSTS_ENV).unwrap_or_else(|_| DEFAULT_HOSTS.to_owned());
    if !host_allowed(&command.url, &hosts) {
        return Err(format!(
            "only https URLs on these hosts are allowed: {hosts}"
        ));
    }
    let (id, url) = (command.id.clone(), command.url.clone());
    let every = Duration::from_secs(command.every_s.max(60));
    let config = format!("{url} {}", command.every_s);
    let name = format!("json:{id}");
    // A repeated request comes from a script that started over and has no document,
    // so it is fetched at once rather than at the old watch's next turn.
    sources.stop(&name);
    if let Some(stop) = sources.start(name, config, active.as_deref().and_then(calling_twin)) {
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
fn on_open_web_page(trigger: On<OpenWebPage>) -> Result<Ack, String> {
    let url = &trigger.event().url;
    if !host_allowed(url, PAGE_HOSTS) {
        return Err(format!(
            "only https pages on these hosts are allowed: {PAGE_HOSTS}"
        ));
    }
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
            baud: libc::B4800,
            address: 1,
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

    #[test]
    fn a_second_open_of_a_port_fails_naming_it() {
        // A pseudo-terminal stands in for a serial adapter.
        // SAFETY: each call's result is checked before the next use.
        let (master, path) = unsafe {
            let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
            assert!(master >= 0);
            assert_eq!(libc::grantpt(master), 0);
            assert_eq!(libc::unlockpt(master), 0);
            let name = libc::ptsname(master);
            assert!(!name.is_null());
            (
                Port(master, false),
                std::ffi::CStr::from_ptr(name)
                    .to_string_lossy()
                    .into_owned(),
            )
        };
        let first = open_port(&path, libc::B9600).expect("the first reader opens the port");
        let second = open_port(&path, libc::B9600)
            .err()
            .expect("a second reader is refused");
        assert!(second.contains(&path), "{second}");
        drop(first);
        drop(open_port(&path, libc::B9600).expect("the port opens again once released"));
        drop(master);
    }

    #[test]
    fn a_stopped_pause_returns_at_once() {
        let stop = AtomicBool::new(true);
        let started = Instant::now();
        pause(Duration::from_secs(60), &stop);
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn fetches_only_from_allowed_https_hosts() {
        assert!(host_allowed(
            "https://api.open-meteo.com/v1/forecast?x=1",
            DEFAULT_HOSTS
        ));
        assert!(!host_allowed("http://api.open-meteo.com/v1", DEFAULT_HOSTS));
        assert!(!host_allowed(
            "https://api.open-meteo.com.evil.test/",
            DEFAULT_HOSTS
        ));
        assert!(!host_allowed(
            "https://user@evil.test/api.open-meteo.com",
            DEFAULT_HOSTS
        ));
    }
}
