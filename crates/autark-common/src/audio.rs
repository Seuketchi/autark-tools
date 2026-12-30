//! Sound through PipeWire, for the bar, Settings and the tools that play effects: the outputs and inputs with
//! their levels and which is the default ([`spawn`]), changes through `wpctl` ([`wpctl`]; `pactl` for a balance), the default
//! input's live level ([`meter`]) and the two sound effects ([`play`]), synthesized here rather than shipped
//! as files. PipeWire runs its own loop, so each of these has a thread of its own.
//!
//! `sound.toml` says whether effects play:
//!
//! ```toml
//! effects = true   # the alert chime and the screenshot shutter
//!
//! # Which output to prefer when one appears, highest first. A rule names a `kind` ("Bluetooth", "USB",
//! # "HDMI", "Internal"), text in the device's name (`match`, any case), or both.
//! [[output]]
//! match = "headphones"
//! [[output]]
//! kind = "Bluetooth"
//! ```

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_channel::Sender;
use pipewire as pw;
use pw::metadata::{Metadata, MetadataListener};
use pw::node::{Node, NodeListener};
use pw::properties::properties;
use pw::spa::param::ParamType;
use pw::spa::pod::deserialize::PodDeserializer;
use pw::spa::pod::{Pod, Value, ValueArray};
use pw::types::ObjectType;
use serde::Deserialize;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Level {
    /// As shown to people: the cube root of PipeWire's linear volume, the scale `wpctl` uses.
    pub volume: f32,
    pub muted: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: u32,
    pub name: String,
    /// The short name ("Speaker", "HDMI 1"); descriptions repeat the sound card's long name.
    pub nick: String,
    /// What kind of device it is, as shown beside it: "Internal", "Bluetooth", "USB", "HDMI".
    pub kind: &'static str,
    pub level: Option<Level>,
}

/// An app's stream playing to an output, with its own level.
#[derive(Clone, Debug, PartialEq)]
pub struct Stream {
    pub id: u32,
    /// The app ("Firefox", "Spotify"); falls back to the node's name.
    pub app: String,
    /// What it is playing, when it says ("Video - Title"); apps with several streams are told apart by it.
    pub title: String,
    pub level: Option<Level>,
    /// The stream is running (sound is flowing), not idle or paused. False until PipeWire says.
    pub running: bool,
}

/// The outputs and inputs, which of each is the default, and their levels, and the apps playing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub outputs: Vec<Device>,
    pub inputs: Vec<Device>,
    pub streams: Vec<Stream>,
    pub default_output: Option<u32>,
    pub default_input: Option<u32>,
}

impl Snapshot {
    pub fn output(&self) -> Option<&Device> {
        self.outputs
            .iter()
            .find(|device| Some(device.id) == self.default_output)
    }

    pub fn input(&self) -> Option<&Device> {
        self.inputs
            .iter()
            .find(|device| Some(device.id) == self.default_input)
    }
}

/// Changes go through `wpctl`: WirePlumber owns the hardware volume, so a volume set directly on the
/// PipeWire node doesn't stick.
pub fn wpctl(args: &[&str]) {
    run("wpctl", args.iter().map(|arg| arg.to_string()).collect());
}

/// Runs a volume tool on a thread of its own, saying when it fails.
fn run(program: &'static str, args: Vec<String>) {
    std::thread::spawn(
        move || match std::process::Command::new(program).args(&args).status() {
            Ok(status) if !status.success() => {
                eprintln!("audio: {program} {}: {status}", args.join(" "))
            }
            Err(error) => eprintln!("audio: {program}: {error}"),
            Ok(_) => {}
        },
    );
}

/// Makes `id` the default output.
pub fn set_default(id: u32) {
    wpctl(&["set-default", &id.to_string()]);
}

/// Sets an output's or an app's volume, 0 to 1 on the scale shown to people.
/// An output that leans to one side keeps its balance.
pub fn set_volume(id: u32, volume: f32) {
    let lean = leans().get(&id).cloned();
    let lean = lean.as_ref().map(|(name, lean)| (name.as_str(), *lean));
    let (program, args) = volume_command(id, volume.max(0.0), lean);
    run(program, args);
}

/// Each output's name and balance by node id, as last seen or set: `wpctl` sets every channel alike, so a volume
/// set without its balance would even it out.
static LEANS: Mutex<BTreeMap<u32, (String, f32)>> = Mutex::new(BTreeMap::new());

fn leans() -> MutexGuard<'static, BTreeMap<u32, (String, f32)>> {
    LEANS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn volume_command(id: u32, volume: f32, lean: Option<(&str, f32)>) -> (&'static str, Vec<String>) {
    match lean {
        Some((name, lean)) if !even(lean) => {
            // Two silent channels would have no balance left in them.
            let volume = volume.max(RAW_FLOOR / PULSE_FULL);
            ("pactl", pactl_args(name, balanced(volume, lean)))
        }
        _ => {
            let args = ["set-volume", &id.to_string(), &format!("{volume:.2}")];
            ("wpctl", args.map(str::to_owned).to_vec())
        }
    }
}

/// A balance too small to tell from none.
fn even(balance: f32) -> bool {
    balance.abs() < 0.005
}

/// `pactl`'s raw full volume, what it shows as 100%.
const PULSE_FULL: f32 = 65536.0;
/// The quietest a leaning output's louder side is set, in `pactl`'s raw volume: under -130 dB and shown as 0%, with
/// both sides still apart for the way up.
const RAW_FLOOR: f32 = 300.0;

/// Steps the default output's volume by `step` with its balance kept, for a program that doesn't watch PipeWire,
/// and waits for it; the new volume of its louder side. `None`, with nothing changed, when it's even or `pactl`
/// can't say: the caller's own way does then.
pub fn step_default_output(step: f32) -> Option<f32> {
    let said = std::process::Command::new("pactl")
        .args(["get-sink-volume", "@DEFAULT_SINK@"])
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    let (args, loudest) = step_args(&String::from_utf8_lossy(&said.stdout), step)?;
    let set = std::process::Command::new("pactl")
        .args(args)
        .status()
        .ok()?;
    set.success().then_some(loudest)
}

/// The arguments for [`step_default_output`] from what `pactl get-sink-volume` said, and the new louder side.
fn step_args(said: &str, step: f32) -> Option<(Vec<String>, f32)> {
    // "Volume: front-left: 32768 /  50% / -18.06 dB,   front-right: …": each raw value is two words before its percent.
    let words: Vec<&str> = said.lines().next()?.split_whitespace().collect();
    let channels = words
        .windows(3)
        .filter(|w| w[1] == "/" && w[2].ends_with('%'))
        .map(|w| Some(w[0].parse::<f32>().ok()? / PULSE_FULL))
        .collect::<Option<Vec<_>>>()?;
    let [left, right] = channels[..] else {
        return None;
    };
    let lean = balance_of([left, right]);
    if even(lean) {
        return None;
    }
    let level = left.max(right);
    // Two silent channels have no balance left in them, so a step down stops short of that.
    let loudest = (level + step)
        .min(1.0)
        .max(level.min(RAW_FLOOR / PULSE_FULL));
    let args = pactl_args("@DEFAULT_SINK@", balanced(loudest, lean));
    Some((args, loudest))
}

pub fn toggle_mute(id: u32) {
    wpctl(&["set-mute", &id.to_string(), "toggle"]);
}

/// The volumes of the left and the right channel for `volume` with the sound leaning by `balance`, from -1 (all
/// left) through 0 (even) to 1 (all right): the side it leans to keeps `volume` and the other gives way.
pub fn balanced(volume: f32, balance: f32) -> [f32; 2] {
    let balance = balance.clamp(-1.0, 1.0);
    [
        volume * (1.0 - balance).min(1.0),
        volume * (1.0 + balance).min(1.0),
    ]
}

/// The balance two channel volumes make, the other way round from [`balanced`]; even when both are silent.
pub fn balance_of([left, right]: [f32; 2]) -> f32 {
    let loudest = left.max(right);
    if loudest <= 0.0 {
        0.0
    } else {
        (right - left) / loudest
    }
}

/// `pactl`'s arguments for giving an output a volume of its own on each side. `wpctl` sets every channel alike.
fn pactl_args(name: &str, channels: [f32; 2]) -> Vec<String> {
    // Raw volumes: whole percents would round the quiet end of a balance away.
    let raw = |volume: f32| format!("{:.0}", volume.max(0.0) * PULSE_FULL);
    ["set-sink-volume", name]
        .map(str::to_owned)
        .into_iter()
        .chain(channels.map(raw))
        .collect()
}

/// Sets an output's volume with its balance. `id` and `name` are the same device's; an even balance needs only
/// `wpctl`.
pub fn set_balanced(id: u32, name: &str, volume: f32, balance: f32) {
    leans().insert(id, (name.to_owned(), balance));
    set_volume(id, volume);
}

/// Watches PipeWire on a thread of its own; a snapshot comes each time something changes. The channel
/// closes if PipeWire can't be reached at first; once it was, a lost connection (PipeWire restarting after a
/// crash or an update) is tried again every `RECONNECT` until it comes back, for as long as anyone listens.
pub fn spawn() -> async_channel::Receiver<Snapshot> {
    follow(None)
}

/// An output's balance as PipeWire tells it, by id; `None` when it has no left and right.
pub type Balance = (u32, Option<f32>);

/// [`spawn`], and each device's [`Balance`] as it becomes known or changes.
pub fn spawn_balanced() -> (
    async_channel::Receiver<Snapshot>,
    async_channel::Receiver<Balance>,
) {
    let (balances, received) = async_channel::unbounded();
    (follow(Some(balances)), received)
}

fn follow(balances: Option<Sender<Balance>>) -> async_channel::Receiver<Snapshot> {
    let (updates, received) = async_channel::unbounded();
    std::thread::spawn(move || {
        let mut reached = false;
        loop {
            match watch(updates.clone(), balances.clone(), &mut reached) {
                Err(error) if !reached => {
                    eprintln!("audio: {error}");
                    return;
                }
                Err(_) | Ok(()) => {}
            }
            if updates.is_closed() {
                return;
            }
            std::thread::sleep(RECONNECT);
        }
    });
    received
}

/// How long to wait before connecting to PipeWire again.
const RECONNECT: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether a core error means the connection to PipeWire is gone (`-EPIPE` on the core itself), as pw-cli reads it.
fn lost_connection(id: u32, res: i32) -> bool {
    const EPIPE: i32 = 32;
    id == pw::core::PW_ID_CORE && res == -EPIPE
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Output,
    Input,
    /// An app playing sound; `device.nick` is the app and `title` what it plays.
    Stream,
}

struct DeviceState {
    direction: Direction,
    device: Device,
    title: String,
    /// The node's state is running (for a stream: it is playing).
    running: bool,
}

#[derive(Default)]
struct State {
    devices: BTreeMap<u32, DeviceState>,
    default_output: Option<String>,
    default_input: Option<String>,
    shown: Option<Snapshot>,
    updates: Option<Sender<Snapshot>>,
}

impl State {
    fn send(&mut self) {
        let list = |direction| {
            self.devices
                .values()
                .filter(|state| state.direction == direction)
                .map(|state| state.device.clone())
                .collect::<Vec<_>>()
        };
        let (outputs, inputs) = (list(Direction::Output), list(Direction::Input));
        let streams = self
            .devices
            .values()
            .filter(|state| state.direction == Direction::Stream)
            .map(|state| Stream {
                id: state.device.id,
                app: state.device.nick.clone(),
                title: state.title.clone(),
                level: state.device.level,
                running: state.running,
            })
            .collect();
        let find = |devices: &[Device], name: &Option<String>| {
            devices
                .iter()
                .find(|device| Some(&device.name) == name.as_ref())
                .map(|device| device.id)
        };
        let snapshot = Snapshot {
            default_output: find(&outputs, &self.default_output),
            default_input: find(&inputs, &self.default_input),
            outputs,
            inputs,
            streams,
        };
        if self.shown.as_ref() != Some(&snapshot) {
            if let Some(updates) = &self.updates {
                let _ = updates.send_blocking(snapshot.clone());
            }
            self.shown = Some(snapshot);
        }
    }
}

/// Follows PipeWire until the connection is lost; `reached` is set once it connects.
fn watch(
    updates: Sender<Snapshot>,
    balances: Option<Sender<Balance>>,
    reached: &mut bool,
) -> Result<(), pw::Error> {
    // After a lost connection node ids are handed out anew, so what was known by id would move the wrong node. Not on a
    // watcher's first connection: another one in the process may have filled it since.
    if *reached {
        leans().clear();
    }
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    *reached = true;
    // Without this the loop runs on with a dead connection, and every id and level stays as it was.
    let _core_listener = core
        .add_listener_local()
        .error({
            let main_loop = main_loop.clone();
            move |id, _, res, message| {
                if lost_connection(id, res) {
                    eprintln!("audio: lost PipeWire ({message}); connecting again");
                    main_loop.quit();
                }
            }
        })
        .register();
    let registry = core.get_registry_rc()?;
    let registry_weak = registry.downgrade();

    let state = Rc::new(RefCell::new(State {
        updates: Some(updates),
        ..State::default()
    }));
    // Proxies stop reporting once dropped, so they live here with their listeners.
    let nodes: Rc<RefCell<HashMap<u32, (Node, NodeListener)>>> = Rc::default();
    let metadata: Rc<RefCell<Option<(Metadata, MetadataListener)>>> = Rc::default();

    let _registry_listener = registry
        .add_listener_local()
        .global({
            let state = state.clone();
            let nodes = nodes.clone();
            move |global| {
                let Some(registry) = registry_weak.upgrade() else {
                    return;
                };
                let props = global.props;
                match global.type_ {
                    ObjectType::Node => {
                        let get = |key: &str| props.and_then(|p| p.get(key));
                        let Some(direction) = direction(get("media.class")) else {
                            return;
                        };
                        let Some(name) = get("node.name") else {
                            return;
                        };
                        let (nick, title) = labels(direction, &get);
                        // Refined from the node's full properties once they come.
                        let guess = kind(None, name);
                        let Ok(node) = registry.bind::<Node, _>(global) else {
                            return;
                        };
                        let id = global.id;
                        let device = Device {
                            id,
                            name: name.to_owned(),
                            nick,
                            kind: guess,
                            level: None,
                        };
                        let entry = DeviceState {
                            direction,
                            device,
                            title,
                            running: false,
                        };
                        state.borrow_mut().devices.insert(id, entry);
                        state.borrow_mut().send();
                        let name = name.to_owned();
                        let listener = node
                            .add_listener_local()
                            .info({
                                let state = state.clone();
                                move |info| {
                                    if info.change_mask().contains(pw::node::NodeChangeMask::STATE)
                                    {
                                        let running =
                                            matches!(info.state(), pw::node::NodeState::Running);
                                        let mut state = state.borrow_mut();
                                        if let Some(entry) = state.devices.get_mut(&id) {
                                            entry.running = running;
                                        }
                                        state.send();
                                    }
                                    // Only an update that says so carries the properties.
                                    if !info.change_mask().contains(pw::node::NodeChangeMask::PROPS)
                                    {
                                        return;
                                    }
                                    let Some(props) = info.props() else { return };
                                    let bus =
                                        props.get("device.bus").or_else(|| props.get("device.api"));
                                    let mut state = state.borrow_mut();
                                    if let Some(entry) = state.devices.get_mut(&id) {
                                        if entry.direction == Direction::Stream {
                                            // A player changes `media.name` with each track.
                                            let get = |key: &str| props.get(key);
                                            (entry.device.nick, entry.title) =
                                                labels(Direction::Stream, &get);
                                        } else {
                                            entry.device.kind = kind(bus, &entry.device.name);
                                        }
                                    }
                                    state.send();
                                }
                            })
                            .param({
                                let state = state.clone();
                                let balances = balances.clone();
                                move |_, _, _, _, param| {
                                    let Some(level) = param.and_then(parse_props) else {
                                        return;
                                    };
                                    let known = leans().get(&id).map_or(0.0, |(_, lean)| *lean);
                                    let balance =
                                        param.and_then(|param| parse_balance(param, known));
                                    if let Some(lean) = balance
                                        && direction == Direction::Output
                                    {
                                        leans().insert(id, (name.clone(), lean));
                                    }
                                    if let Some(balances) = &balances {
                                        let _ = balances.send_blocking((id, balance));
                                    }
                                    let mut state = state.borrow_mut();
                                    if let Some(device) = state.devices.get_mut(&id) {
                                        device.device.level = Some(level);
                                    }
                                    state.send();
                                }
                            })
                            .register();
                        node.subscribe_params(&[ParamType::Props]);
                        nodes.borrow_mut().insert(id, (node, listener));
                    }
                    ObjectType::Metadata
                        if props.and_then(|p| p.get("metadata.name")) == Some("default") =>
                    {
                        let Ok(bound) = registry.bind::<Metadata, _>(global) else {
                            return;
                        };
                        let listener = bound
                            .add_listener_local()
                            .property({
                                let state = state.clone();
                                move |_, key, _, value| {
                                    let mut state = state.borrow_mut();
                                    match key {
                                        Some("default.audio.sink") => {
                                            state.default_output = value.and_then(node_name)
                                        }
                                        Some("default.audio.source") => {
                                            state.default_input = value.and_then(node_name)
                                        }
                                        _ => return 0,
                                    }
                                    state.send();
                                    0
                                }
                            })
                            .register();
                        *metadata.borrow_mut() = Some((bound, listener));
                    }
                    _ => {}
                }
            }
        })
        .global_remove(move |id| {
            nodes.borrow_mut().remove(&id);
            // Ids are reused.
            leans().remove(&id);
            let mut state = state.borrow_mut();
            if state.devices.remove(&id).is_some() {
                state.send();
            }
        })
        .register();

    main_loop.run();
    Ok(())
}

/// Which kind of node a `media.class` is: the sinks and sources are devices, and `Stream/Output/Audio` is an
/// app playing.
fn direction(media_class: Option<&str>) -> Option<Direction> {
    match media_class? {
        "Audio/Sink" => Some(Direction::Output),
        "Audio/Source" => Some(Direction::Input),
        "Stream/Output/Audio" => Some(Direction::Stream),
        _ => None,
    }
}

/// The name to show and the detail beneath it, from a node's properties. A device is its nick or description;
/// a stream is its app, or failing that the node's name, and what it plays.
fn labels<'a>(direction: Direction, get: &impl Fn(&str) -> Option<&'a str>) -> (String, String) {
    let first = |keys: &[&str]| {
        keys.iter()
            .filter_map(|key| get(key))
            .map(str::trim)
            .find(|value| !value.is_empty())
    };
    let name = get("node.name").unwrap_or_default();
    match direction {
        Direction::Stream => (
            first(&["application.name", "node.description", "node.name"])
                .unwrap_or(name)
                .to_owned(),
            first(&["media.name"]).unwrap_or_default().to_owned(),
        ),
        _ => (
            first(&["node.nick", "node.description"])
                .unwrap_or(name)
                .to_owned(),
            String::new(),
        ),
    }
}

/// What to call a device's kind, from its bus (or API) when known, else from its name.
fn kind(bus: Option<&str>, name: &str) -> &'static str {
    match bus {
        Some("bluetooth" | "bluez5") => "Bluetooth",
        Some("usb") => "USB",
        _ if name.contains("hdmi") || name.contains("HDMI") => "HDMI",
        Some("pci" | "alsa") => "Internal",
        Some(_) => "",
        None if name.starts_with("bluez_") => "Bluetooth",
        None if name.starts_with("alsa_output.usb-") || name.starts_with("alsa_input.usb-") => {
            "USB"
        }
        None if name.starts_with("alsa_") => "Internal",
        None => "",
    }
}

/// The volume and mute from a node's `Props`; channels can differ, so the loudest one counts.
fn parse_props(param: &Pod) -> Option<Level> {
    let (volumes, muted) = volumes(param)?;
    let volume = volumes.into_iter().fold(0.0, f32::max).cbrt();
    Some(Level {
        // What shows as 0% is nothing, the floor of a leaning output included: icons and sliders go by it.
        volume: if volume < 0.005 { 0.0 } else { volume },
        muted,
    })
}

/// Each channel's linear volume, and whether it's muted, from a node's `Props`.
fn volumes(param: &Pod) -> Option<(Vec<f32>, bool)> {
    let (_, Value::Object(object)) =
        PodDeserializer::deserialize_any_from(param.as_bytes()).ok()?
    else {
        return None;
    };
    let (mut channels, mut muted) = (None, false);
    for property in object.properties {
        match (property.key, property.value) {
            (
                pw::spa::sys::SPA_PROP_channelVolumes,
                Value::ValueArray(ValueArray::Float(volumes)),
            ) => channels = Some(volumes),
            (pw::spa::sys::SPA_PROP_mute, Value::Bool(value)) => muted = value,
            _ => {}
        }
    }
    Some((channels?, muted))
}

/// The balance from a node's `Props`; only two channels have one. `known`, the one it had, stays while the
/// channels are still what it would make to `pactl`'s whole percents: both silent, or so quiet that rounding hides it.
fn parse_balance(param: &Pod, known: f32) -> Option<f32> {
    let [left, right] = volumes(param)?.0[..] else {
        return None;
    };
    let shown = [left.cbrt(), right.cbrt()];
    let made = balanced(shown[0].max(shown[1]), known);
    // An even `known` has nothing to hold on to: the floor of a leaning output is within a percent of even.
    let kept = !even(known) && (0..2).all(|side| (made[side] - shown[side]).abs() <= 0.0101);
    Some(if kept { known } else { balance_of(shown) })
}

/// `default.audio.sink` holds JSON such as `{ "name": "alsa_output.pci-0000_00_1f.3.analog-stereo" }`.
fn node_name(value: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(value).ok()?;
    Some(json.get("name")?.as_str()?.to_owned())
}

/// The raw-audio format a stream asks for: 32-bit float at `rate` (or the graph's rate when 0), `channels`.
fn format(rate: u32, channels: u32) -> Vec<u8> {
    let mut info = pw::spa::param::audio::AudioInfoRaw::new();
    info.set_format(pw::spa::param::audio::AudioFormat::F32LE);
    if rate > 0 {
        info.set_rate(rate);
    }
    if channels > 0 {
        info.set_channels(channels);
        let mut position = [0; pw::spa::param::audio::MAX_CHANNELS];
        position[0] = pw::spa::sys::SPA_AUDIO_CHANNEL_MONO;
        info.set_position(position);
    }
    let object = pw::spa::pod::Object {
        type_: pw::spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    pw::spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &Value::Object(object),
    )
    .map(|(cursor, _)| cursor.into_inner())
    .unwrap_or_default()
}

/// What's playing on the default output, as chunks of interleaved 48 kHz stereo samples, until this is dropped. It
/// listens to the output's monitor, not the microphone, so only what you could hear is in it.
pub struct Capture {
    pub samples: async_channel::Receiver<Vec<f32>>,
    quit: pw::channel::Sender<()>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.quit.send(());
    }
}

/// Starts listening. If the sound system can't be reached the chunks simply never come, and the error is printed.
pub fn capture_output() -> Capture {
    capture_output_as("Screen recording")
}

/// [`capture_output`], listed among PipeWire's streams as `app`.
pub fn capture_output_as(app: &'static str) -> Capture {
    // Room for several seconds, so a busy reader loses nothing; a reader that stops loses the newest.
    let (chunks, received) = async_channel::bounded(512);
    let (quit, quit_received) = pw::channel::channel();
    std::thread::spawn(move || {
        if let Err(error) = capture(app, chunks, quit_received) {
            eprintln!("audio: capture: {error}");
        }
    });
    Capture {
        samples: received,
        quit,
    }
}

/// 32-bit float stereo at 48 kHz, which the graph converts to whatever the output runs at.
fn stereo_format() -> Vec<u8> {
    let mut info = pw::spa::param::audio::AudioInfoRaw::new();
    info.set_format(pw::spa::param::audio::AudioFormat::F32LE);
    info.set_rate(RATE);
    info.set_channels(2);
    let mut position = [0; pw::spa::param::audio::MAX_CHANNELS];
    position[0] = pw::spa::sys::SPA_AUDIO_CHANNEL_FL;
    position[1] = pw::spa::sys::SPA_AUDIO_CHANNEL_FR;
    info.set_position(position);
    let object = pw::spa::pod::Object {
        type_: pw::spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    pw::spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &Value::Object(object),
    )
    .map(|(cursor, _)| cursor.into_inner())
    .unwrap_or_default()
}

fn capture(
    app: &str,
    chunks: Sender<Vec<f32>>,
    quit: pw::channel::Receiver<()>,
) -> Result<(), pw::Error> {
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    let _quit = quit.attach(main_loop.loop_(), {
        let main_loop = main_loop.clone();
        move |()| main_loop.quit()
    });
    let stream = pw::stream::StreamBox::new(
        &core,
        "autark-recorder",
        properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
            *pw::keys::STREAM_CAPTURE_SINK => "true",
            *pw::keys::APP_NAME => app,
        },
    )?;
    let _listener = stream
        .add_local_listener_with_user_data(chunks)
        .process(|stream, chunks| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let size = data.chunk().size() as usize;
            let Some(bytes) = data.data() else { return };
            let samples: Vec<f32> = bytes[..size.min(bytes.len())]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|sample| f32::from_le_bytes(*sample))
                .collect();
            if !samples.is_empty() {
                let _ = chunks.try_send(samples);
            }
        })
        .register()?;
    let format = stereo_format();
    let mut params = [Pod::from_bytes(&format).ok_or(pw::Error::CreationFailed)?];
    stream.connect(
        pw::spa::utils::Direction::Input,
        None,
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;
    main_loop.run();
    Ok(())
}

/// The default input's level while this is kept: peaks from 0 to 1, about every 20 ms. Dropping it stops
/// listening, and with it the microphone.
pub struct Meter {
    pub peaks: async_channel::Receiver<f32>,
    quit: pw::channel::Sender<()>,
}

impl Drop for Meter {
    fn drop(&mut self) {
        let _ = self.quit.send(());
    }
}

pub fn meter() -> Meter {
    let (peaks, received) = async_channel::bounded(4);
    let (quit, quit_received) = pw::channel::channel();
    std::thread::spawn(move || {
        if let Err(error) = listen(peaks, quit_received) {
            eprintln!("audio: meter: {error}");
        }
    });
    Meter {
        peaks: received,
        quit,
    }
}

fn listen(peaks: Sender<f32>, quit: pw::channel::Receiver<()>) -> Result<(), pw::Error> {
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    let _quit = quit.attach(main_loop.loop_(), {
        let main_loop = main_loop.clone();
        move |()| main_loop.quit()
    });
    let stream = pw::stream::StreamBox::new(
        &core,
        "autark-meter",
        properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "DSP",
            *pw::keys::APP_NAME => "Settings",
        },
    )?;
    let _listener = stream
        .add_local_listener_with_user_data(peaks)
        .process(|stream, peaks| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let size = data.chunk().size() as usize;
            let Some(bytes) = data.data() else { return };
            let peak = bytes[..size.min(bytes.len())]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|sample| f32::from_le_bytes(*sample).abs())
                .fold(0.0, f32::max);
            // Dropped rather than queued when the window is busy: only the latest matters.
            let _ = peaks.try_send(peak.min(1.0));
        })
        .register()?;
    let format = format(0, 1);
    let mut params = [Pod::from_bytes(&format).ok_or(pw::Error::CreationFailed)?];
    stream.connect(
        pw::spa::utils::Direction::Input,
        None,
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;
    main_loop.run();
    Ok(())
}

/// The sound effects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// A notification arriving.
    Alert,
    /// A screenshot being taken.
    Shutter,
}

#[derive(Deserialize)]
#[serde(default)]
struct Sound {
    effects: bool,
    output: Vec<Rule>,
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            effects: true,
            output: Vec::new(),
        }
    }
}

/// One line of the output priority list in `sound.toml`: a device matches when it has every field given. A
/// rule with no fields matches nothing.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Rule {
    /// "Bluetooth", "USB", "HDMI" or "Internal", in any case.
    pub kind: Option<String>,
    /// Text in the device's name or nick, in any case: "headphones", "airpods".
    #[serde(rename = "match")]
    pub text: Option<String>,
}

impl Rule {
    fn matches(&self, device: &Device) -> bool {
        if self.kind.is_none() && self.text.is_none() {
            return false;
        }
        let kind = self
            .kind
            .as_ref()
            .is_none_or(|kind| kind.eq_ignore_ascii_case(device.kind));
        let text = self.text.as_ref().is_none_or(|text| {
            let text = text.to_lowercase();
            device.name.to_lowercase().contains(&text) || device.nick.to_lowercase().contains(&text)
        });
        kind && text
    }
}

/// Which output to prefer, highest first, from `sound.toml`. It decides from a [`Snapshot`] alone, so none of
/// it needs PipeWire.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rules(pub Vec<Rule>);

impl Rules {
    pub fn load() -> Self {
        Self(crate::config::load::<Sound>("sound").output)
    }

    /// How high `device` ranks: 0 is the most wanted, `None` that no rule names it.
    pub fn rank(&self, device: &Device) -> Option<usize> {
        self.0.iter().position(|rule| rule.matches(device))
    }

    /// The best-ranked of `devices`, ties going to the lower id; `None` if no rule names any.
    fn best<'a>(&self, devices: impl Iterator<Item = &'a Device>) -> Option<(usize, u32)> {
        devices
            .filter_map(|device| Some((self.rank(device)?, device.id)))
            .min()
    }

    /// The output to switch to when `after` follows `before`, if any.
    ///
    /// Only an output that has just come can take over, and only from a default the rules rank lower, so
    /// choosing one by hand sticks while others come and go. If the default itself went, the best-ranked
    /// output left is chosen. While the default isn't known yet (PipeWire sends the devices before it says
    /// which is the default) nothing is chosen, so starting up never switches and switches back.
    pub fn on_change(&self, before: &Snapshot, after: &Snapshot) -> Option<u32> {
        let (_, added) = output_changes(before, after);
        let lost_default = before
            .default_output
            .is_some_and(|id| !after.outputs.iter().any(|device| device.id == id));
        if lost_default {
            return self.best(after.outputs.iter()).map(|(_, id)| id);
        }
        after.default_output?;
        let current = after
            .output()
            .and_then(|device| self.rank(device))
            .unwrap_or(usize::MAX);
        let (rank, id) = self.best(
            after
                .outputs
                .iter()
                .filter(|device| added.contains(&device.id)),
        )?;
        (rank < current).then_some(id)
    }
}

/// The outputs gone and the outputs new between two snapshots, by id.
pub fn output_changes(before: &Snapshot, after: &Snapshot) -> (Vec<u32>, Vec<u32>) {
    changes(
        before.outputs.iter().map(|device| device.id),
        after.outputs.iter().map(|device| device.id),
    )
}

/// The streams gone and the streams new between two snapshots, by id, so a panel adds and removes only those
/// rows and leaves the rest (and a slider being dragged) alone.
pub fn stream_changes(before: &Snapshot, after: &Snapshot) -> (Vec<u32>, Vec<u32>) {
    changes(
        before.streams.iter().map(|stream| stream.id),
        after.streams.iter().map(|stream| stream.id),
    )
}

fn changes(
    before: impl Iterator<Item = u32> + Clone,
    after: impl Iterator<Item = u32> + Clone,
) -> (Vec<u32>, Vec<u32>) {
    let removed = before.clone().filter(|id| !after.clone().any(|a| a == *id));
    let added = after.clone().filter(|id| !before.clone().any(|b| b == *id));
    (removed.collect(), added.collect())
}

/// Whether an output came or went between two snapshots.
pub fn outputs_changed(before: &Snapshot, after: &Snapshot) -> bool {
    let (gone, added) = output_changes(before, after);
    !gone.is_empty() || !added.is_empty()
}

/// The rate the effects are made at.
const RATE: u32 = 48_000;

/// Plays `effect` unless `sound.toml` turns effects off. It returns at once.
pub fn play(effect: Effect) {
    if crate::config::load::<Sound>("sound").effects {
        play_anyway(effect);
    }
}

/// Plays `effect` even with interface sounds off: an alarm is not an interface sound. It returns at once.
pub fn play_anyway(effect: Effect) {
    std::thread::spawn(move || {
        // The first buffers can go before the stream is linked, so it starts with 50 ms of quiet.
        let mut padded = vec![0.0; RATE as usize / 20];
        padded.extend(samples(effect, RATE));
        if let Err(error) = sound(padded, 1) {
            eprintln!("audio: effect: {error}");
        }
    });
}

/// Plays `samples`, mono or interleaved stereo.
fn sound(samples: Vec<f32>, channels: usize) -> Result<(), pw::Error> {
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    let stream = pw::stream::StreamBox::new(
        &core,
        "autark-effect",
        properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Playback",
            *pw::keys::MEDIA_ROLE => "Notification",
        },
    )?;
    // How far it has played, and how many quiet buffers have followed the end so it's heard in full.
    let position = (0_usize, 0_u32);
    let _listener = stream
        .add_local_listener_with_user_data(position)
        .process({
            let main_loop = main_loop.clone();
            move |stream, (played, quiet)| {
                let Some(mut buffer) = stream.dequeue_buffer() else {
                    return;
                };
                // Only what the graph asks for is played; anything past it would be dropped.
                let requested = buffer.requested() as usize;
                let Some(data) = buffer.datas_mut().first_mut() else {
                    return;
                };
                let mut frames = 0;
                if let Some(bytes) = data.data() {
                    frames = bytes.len() / (4 * channels);
                    if requested > 0 {
                        frames = frames.min(requested);
                    }
                    for (index, sample) in bytes[..frames * 4 * channels]
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .enumerate()
                    {
                        *sample = samples
                            .get(*played * channels + index)
                            .copied()
                            .unwrap_or(0.0)
                            .to_le_bytes();
                    }
                }
                *played += frames;
                let chunk = data.chunk_mut();
                *chunk.offset_mut() = 0;
                *chunk.stride_mut() = (4 * channels) as i32;
                *chunk.size_mut() = (frames * 4 * channels) as u32;
                if *played * channels >= samples.len() {
                    *quiet += 1;
                    if *quiet > 4 {
                        main_loop.quit();
                    }
                }
            }
        })
        .register()?;
    // Given up on if it can't play by then, as when nothing links streams to an output.
    let timer = main_loop.loop_().add_timer({
        let main_loop = main_loop.clone();
        move |_| main_loop.quit()
    });
    let _ = timer.update_timer(Some(std::time::Duration::from_secs(3)), None);
    let format = match channels {
        1 => format(RATE, 1),
        _ => stereo_format(),
    };
    let mut params = [Pod::from_bytes(&format).ok_or(pw::Error::CreationFailed)?];
    stream.connect(
        pw::spa::utils::Direction::Output,
        None,
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;
    main_loop.run();
    Ok(())
}

/// The test sound as interleaved stereo at `rate`: the chime on the left, then on the right, then on both, half a
/// second each.
pub fn test_sequence(rate: u32) -> Vec<f32> {
    let part = rate as usize / 2;
    // The last 20 ms of each part fade out.
    let fade = rate as usize / 50;
    let mut chime = samples(Effect::Alert, rate);
    chime.resize(part, 0.0);
    for (index, sample) in chime.iter_mut().enumerate() {
        *sample *= ((part - 1 - index) as f32 / fade as f32).min(1.0);
    }
    [[1.0, 0.0], [0.0, 1.0], [1.0, 1.0]]
        .into_iter()
        .flat_map(|[left, right]| {
            chime
                .iter()
                .flat_map(move |sample| [sample * left, sample * right])
        })
        .collect()
}

/// Plays [`test_sequence`] on the default output, whatever `sound.toml` says of effects. It returns at once.
pub fn play_sides() {
    std::thread::spawn(|| {
        // As [`play_anyway`] does.
        let mut padded = vec![0.0; RATE as usize / 20 * 2];
        padded.extend(test_sequence(RATE));
        if let Err(error) = sound(padded, 2) {
            eprintln!("audio: test sound: {error}");
        }
    });
}

/// An effect as mono samples at `rate`.
pub fn samples(effect: Effect, rate: u32) -> Vec<f32> {
    let rate = rate as f32;
    match effect {
        // Two soft notes a fifth apart, each a sine with a little of its octave, fading over a third of a second.
        Effect::Alert => {
            let length = (rate * 0.75) as usize;
            let notes = [(0.0, 880.0), (0.12, 1318.5)];
            (0..length)
                .map(|index| {
                    let time = index as f32 / rate;
                    notes
                        .iter()
                        .filter(|(start, _)| time >= *start)
                        .map(|(start, pitch)| {
                            let since = time - start;
                            let attack = (since / 0.005).min(1.0);
                            let wave = (std::f32::consts::TAU * pitch * since).sin()
                                + 0.2 * (std::f32::consts::TAU * pitch * 2.0 * since).sin();
                            wave * attack * (-since / 0.12).exp() * 0.2
                        })
                        .sum()
                })
                .collect()
        }
        // A shutter's click and clack: two bursts of softened noise 70 ms apart.
        Effect::Shutter => {
            let length = (rate * 0.18) as usize;
            let mut seed: u32 = 0x2545_F491;
            let mut smooth = 0.0;
            (0..length)
                .map(|index| {
                    let time = index as f32 / rate;
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let noise = (seed >> 8) as f32 / (1 << 24) as f32 * 2.0 - 1.0;
                    smooth += 0.35 * (noise - smooth);
                    let burst = |start: f32, loudness: f32| {
                        if time >= start {
                            loudness * (-(time - start) / 0.012).exp()
                        } else {
                            0.0
                        }
                    };
                    smooth * (burst(0.0, 0.5) + burst(0.07, 0.35))
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_broken_core_connection_ends_the_watch() {
        assert!(lost_connection(0, -32));
        assert!(!lost_connection(0, -2));
        assert!(!lost_connection(41, -32));
    }

    #[test]
    fn effects_are_short_and_quiet() {
        for effect in [Effect::Alert, Effect::Shutter] {
            let samples = samples(effect, RATE);
            assert!(
                samples.len() < RATE as usize,
                "{effect:?} is under a second"
            );
            let peak = samples
                .iter()
                .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            assert!(peak > 0.05 && peak < 0.6, "{effect:?} peaks at {peak}");
            assert!(samples.last().unwrap().abs() < 0.01, "{effect:?} fades out");
        }
    }

    #[test]
    fn kinds_and_names() {
        assert_eq!(kind(Some("bluetooth"), "bluez_output.x"), "Bluetooth");
        assert_eq!(
            kind(Some("pci"), "alsa_output.pci-0000_00_1f.3.hdmi-stereo"),
            "HDMI"
        );
        assert_eq!(
            kind(Some("pci"), "alsa_output.pci-0000_00_1f.3.analog-stereo"),
            "Internal"
        );
        assert_eq!(
            kind(None, "alsa_input.usb-Blue_Yeti-00.analog-stereo"),
            "USB"
        );
        assert_eq!(kind(None, "bluez_output.AC_80_0A.1"), "Bluetooth");
        assert_eq!(
            node_name(r#"{ "name": "alsa_input.usb-mic" }"#).as_deref(),
            Some("alsa_input.usb-mic")
        );
    }

    fn device(id: u32, name: &str, nick: &str, kind: &'static str) -> Device {
        Device {
            id,
            name: name.to_owned(),
            nick: nick.to_owned(),
            kind,
            level: None,
        }
    }

    fn rule(kind: Option<&str>, text: Option<&str>) -> Rule {
        Rule {
            kind: kind.map(str::to_owned),
            text: text.map(str::to_owned),
        }
    }

    fn snapshot(outputs: Vec<Device>, default: u32) -> Snapshot {
        Snapshot {
            outputs,
            default_output: Some(default),
            ..Snapshot::default()
        }
    }

    #[test]
    fn nodes_are_told_apart_by_class() {
        assert_eq!(direction(Some("Audio/Sink")), Some(Direction::Output));
        assert_eq!(direction(Some("Audio/Source")), Some(Direction::Input));
        assert_eq!(
            direction(Some("Stream/Output/Audio")),
            Some(Direction::Stream)
        );
        assert_eq!(direction(Some("Stream/Input/Audio")), None);
        assert_eq!(direction(Some("Video/Source")), None);
        assert_eq!(direction(None), None);
    }

    #[test]
    fn streams_are_labelled_by_app_and_title() {
        let props: HashMap<&str, &str> = HashMap::from([
            ("node.name", "Firefox"),
            ("application.name", "  Firefox "),
            ("media.name", "Video - Title"),
        ]);
        let get = |key: &str| props.get(key).copied();
        assert_eq!(
            labels(Direction::Stream, &get),
            ("Firefox".to_owned(), "Video - Title".to_owned())
        );
        let bare: HashMap<&str, &str> = HashMap::from([("node.name", "ALSA plug-in [aplay]")]);
        let get = |key: &str| bare.get(key).copied();
        assert_eq!(
            labels(Direction::Stream, &get),
            ("ALSA plug-in [aplay]".to_owned(), String::new())
        );
        // A device ignores the app and media fields.
        let get = |key: &str| props.get(key).copied();
        assert_eq!(labels(Direction::Output, &get).0, "Firefox");
        let sink: HashMap<&str, &str> = HashMap::from([
            ("node.name", "alsa_output.x"),
            ("node.nick", ""),
            ("node.description", "Speaker"),
        ]);
        let get = |key: &str| sink.get(key).copied();
        assert_eq!(
            labels(Direction::Output, &get),
            ("Speaker".to_owned(), String::new())
        );
    }

    #[test]
    fn rules_parse_from_toml() {
        let sound: Sound = toml::from_str(
            r#"
            effects = false
            [[output]]
            match = "Headphones"
            [[output]]
            kind = "bluetooth"
            "#,
        )
        .unwrap();
        assert!(!sound.effects);
        assert_eq!(
            sound.output,
            [
                rule(None, Some("Headphones")),
                rule(Some("bluetooth"), None)
            ]
        );
        // No rules is the default, and a file about effects alone still parses.
        let sound: Sound = toml::from_str("effects = true").unwrap();
        assert!(sound.output.is_empty());
    }

    #[test]
    fn rules_match_kind_and_text_in_any_case() {
        let airpods = device(7, "bluez_output.AA_BB", "AirPods Pro", "Bluetooth");
        assert!(rule(Some("bluetooth"), None).matches(&airpods));
        assert!(rule(None, Some("airpods")).matches(&airpods));
        assert!(rule(None, Some("BLUEZ")).matches(&airpods));
        assert!(rule(Some("Bluetooth"), Some("airpods")).matches(&airpods));
        assert!(!rule(Some("USB"), Some("airpods")).matches(&airpods));
        assert!(!rule(None, Some("speaker")).matches(&airpods));
        assert!(
            !rule(None, None).matches(&airpods),
            "an empty rule names nothing"
        );
    }

    fn desk() -> Vec<Device> {
        vec![
            device(50, "alsa_output.pci.hdmi-stereo", "HDMI 1", "HDMI"),
            device(53, "alsa_output.pci.analog-stereo", "Speaker", "Internal"),
            device(60, "bluez_output.AA.1", "Headphones", "Bluetooth"),
            device(61, "alsa_output.usb-dac.analog-stereo", "USB DAC", "USB"),
        ]
    }

    /// What the rules do when `arrived` (extra outputs, by id) join `desk` minus them, with `default` chosen.
    fn after_arrival(rules: &Rules, arrived: &[u32], default: Option<u32>) -> Option<u32> {
        let before = Snapshot {
            outputs: desk()
                .into_iter()
                .filter(|d| !arrived.contains(&d.id))
                .collect(),
            default_output: default,
            ..Snapshot::default()
        };
        let after = Snapshot {
            outputs: desk(),
            default_output: default,
            ..Snapshot::default()
        };
        rules.on_change(&before, &after)
    }

    #[test]
    fn an_arriving_output_that_outranks_the_default_takes_over() {
        let rules = Rules(vec![
            rule(None, Some("headphones")),
            rule(Some("USB"), None),
        ]);
        assert_eq!(after_arrival(&rules, &[60], Some(53)), Some(60));
        // The best of several arrivals.
        assert_eq!(after_arrival(&rules, &[60, 61], Some(53)), Some(60));
        // A USB DAC arriving doesn't take over from headphones already chosen.
        assert_eq!(after_arrival(&rules, &[61], Some(60)), None);
        // Nor does one that only ties the default.
        let usb = Rules(vec![rule(Some("USB"), None)]);
        assert_eq!(after_arrival(&usb, &[61], Some(61)), None);
    }

    #[test]
    fn an_unrelated_arrival_leaves_a_manual_choice_alone() {
        let rules = Rules(vec![rule(None, Some("headphones"))]);
        // Headphones were there and the user chose the speaker; the HDMI monitor then arrives.
        assert_eq!(after_arrival(&rules, &[50], Some(53)), None);
        // Outputs no rule names never win.
        assert_eq!(after_arrival(&Rules::default(), &[60], Some(53)), None);
        assert_eq!(
            after_arrival(&Rules(vec![rule(Some("USB"), None)]), &[50], Some(53)),
            None
        );
    }

    #[test]
    fn nothing_is_chosen_until_the_default_is_known() {
        let rules = Rules(vec![rule(None, Some("headphones"))]);
        // At login the outputs come before the default metadata does.
        assert_eq!(after_arrival(&rules, &[60], None), None);
        let empty = Snapshot::default();
        let loaded = Snapshot {
            outputs: desk(),
            ..Snapshot::default()
        };
        assert_eq!(rules.on_change(&empty, &loaded), None);
        // The default then arriving changes no outputs, so the rules still say nothing.
        let known = Snapshot {
            default_output: Some(53),
            ..loaded.clone()
        };
        assert_eq!(rules.on_change(&loaded, &known), None);
    }

    #[test]
    fn unplugging_the_default_falls_to_the_next_ranked_output() {
        let rules = Rules(vec![
            rule(None, Some("headphones")),
            rule(Some("USB"), None),
        ]);
        let before = snapshot(desk(), 60);
        // WirePlumber has not named a new default yet, or has named a lower one: either way the rules choose.
        for default in [None, Some(53)] {
            let after = Snapshot {
                outputs: desk().into_iter().filter(|d| d.id != 60).collect(),
                default_output: default,
                ..Snapshot::default()
            };
            assert_eq!(rules.on_change(&before, &after), Some(61));
        }
        // Nothing ranked left: WirePlumber's fallback stands.
        let bare = Snapshot {
            outputs: vec![desk()[1].clone()],
            default_output: Some(53),
            ..Snapshot::default()
        };
        assert_eq!(rules.on_change(&before, &bare), None);
        // Losing an output that wasn't the default changes nothing.
        let other = snapshot(desk().into_iter().filter(|d| d.id != 50).collect(), 60);
        assert_eq!(rules.on_change(&before, &other), None);
    }

    #[test]
    fn rows_are_added_and_removed_by_stream_id() {
        let stream = |id| Stream {
            id,
            app: format!("app{id}"),
            title: String::new(),
            level: None,
            running: false,
        };
        let with = |ids: &[u32]| Snapshot {
            streams: ids.iter().map(|id| stream(*id)).collect(),
            ..Snapshot::default()
        };
        assert_eq!(
            stream_changes(&with(&[1, 2]), &with(&[2, 3])),
            (vec![1], vec![3])
        );
        assert_eq!(stream_changes(&with(&[1]), &with(&[1])), (vec![], vec![]));
        // A new title on the same stream is no change here: the row is kept and relabelled.
        let mut renamed = with(&[1]);
        renamed.streams[0].title = "Next track".to_owned();
        assert_eq!(stream_changes(&with(&[1]), &renamed), (vec![], vec![]));
        assert_eq!(
            stream_changes(&Snapshot::default(), &with(&[4, 5])),
            (vec![], vec![4, 5])
        );
    }

    #[test]
    fn streams_are_listed_with_their_levels() {
        let mut state = State::default();
        state.devices.insert(
            90,
            DeviceState {
                direction: Direction::Stream,
                device: Device {
                    level: Some(Level {
                        volume: 0.5,
                        muted: true,
                    }),
                    ..device(90, "Firefox", "Firefox", "")
                },
                title: "Video".to_owned(),
                running: true,
            },
        );
        state.devices.insert(
            53,
            DeviceState {
                direction: Direction::Output,
                device: device(53, "speaker", "Speaker", "Internal"),
                title: String::new(),
                running: false,
            },
        );
        let (updates, received) = async_channel::unbounded();
        state.updates = Some(updates);
        state.send();
        let snapshot = received.try_recv().unwrap();
        assert_eq!(snapshot.outputs.len(), 1);
        assert_eq!(
            snapshot.streams,
            [Stream {
                id: 90,
                app: "Firefox".to_owned(),
                title: "Video".to_owned(),
                level: Some(Level {
                    volume: 0.5,
                    muted: true
                }),
                running: true,
            }]
        );
    }

    #[test]
    fn balance_gives_two_channel_volumes() {
        let close =
            |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-6 && (a[1] - b[1]).abs() < 1e-6;
        for (balance, channels) in [
            (0.0, [0.6, 0.6]),
            (0.5, [0.3, 0.6]),
            (-0.25, [0.6, 0.45]),
            (2.0, [0.0, 0.6]),
        ] {
            let made = balanced(0.6, balance);
            assert!(close(made, channels), "{balance}: {made:?}");
        }
        assert!((balance_of([0.3, 0.6]) - 0.5).abs() < 1e-6);
        assert!((balance_of([0.6, 0.45]) + 0.25).abs() < 1e-6);
        assert_eq!(balance_of([0.0, 0.0]), 0.0);
    }

    #[test]
    fn each_side_is_set_through_pactl_by_the_nodes_name() {
        assert_eq!(
            pactl_args("alsa_output.x", [0.3, 0.6]),
            ["set-sink-volume", "alsa_output.x", "19661", "39322"]
        );
    }

    fn props(volumes: Vec<f32>) -> Vec<u8> {
        let object = pw::spa::pod::Object {
            type_: pw::spa::utils::SpaTypes::ObjectParamProps.as_raw(),
            id: ParamType::Props.as_raw(),
            properties: vec![pw::spa::pod::Property::new(
                pw::spa::sys::SPA_PROP_channelVolumes,
                Value::ValueArray(ValueArray::Float(volumes)),
            )],
        };
        pw::spa::pod::serialize::PodSerializer::serialize(
            std::io::Cursor::new(Vec::new()),
            &Value::Object(object),
        )
        .unwrap()
        .0
        .into_inner()
    }

    #[test]
    fn a_stereo_nodes_balance_is_read_on_the_scale_shown_to_people() {
        // Linear volumes, whose cube roots are 0.3 and 0.6.
        let stereo = props(vec![0.027, 0.216]);
        let balance = parse_balance(Pod::from_bytes(&stereo).unwrap(), 0.0).expect("a balance");
        assert!((balance - 0.5).abs() < 1e-4, "{balance}");
        for other in [vec![0.5], vec![0.5; 6]] {
            let other = props(other);
            assert_eq!(parse_balance(Pod::from_bytes(&other).unwrap(), 0.0), None);
        }
    }

    #[test]
    fn a_silent_output_keeps_the_balance_it_had() {
        let read = |volumes: [f32; 2], known| {
            let node = props(volumes.map(|shown| shown.powi(3)).to_vec());
            parse_balance(Pod::from_bytes(&node).unwrap(), known).expect("a balance")
        };
        let kept = read([0.0, 0.0], -0.5);
        assert_eq!(kept, -0.5);
        assert_eq!(balanced(0.5, kept), [0.5, 0.25]);
        // So quiet that `pactl`'s whole percents hide the lean.
        assert_eq!(read([0.01, 0.0], -0.5), -0.5);
        // Made even by something else.
        assert!(read([0.5, 0.5], -0.5).abs() < 1e-4);
    }

    #[test]
    fn a_volume_set_without_a_balance_keeps_the_one_the_output_has() {
        let (program, args) = volume_command(4242, 0.5, Some(("alsa_output.x", -0.5)));
        assert_eq!(program, "pactl");
        assert_eq!(args, ["set-sink-volume", "alsa_output.x", "32768", "16384"]);
        for even in [None, Some(("alsa_output.x", 0.001))] {
            let (program, args) = volume_command(4242, 0.5, even);
            assert_eq!(program, "wpctl");
            assert_eq!(args, ["set-volume", "4242", "0.50"]);
        }
    }

    #[test]
    fn stepping_a_leaning_output_all_the_way_down_and_up_keeps_its_balance() {
        // What `pactl get-sink-volume` would say of the raw volumes the step before set.
        let said = |args: &[String]| {
            format!(
                "Volume: front-left: {} /  0% / -inf dB,   front-right: {} /  0% / -inf dB",
                args[2], args[3]
            )
        };
        let mut now =
            "Volume: front-left: 6554 /  10% / -60.00 dB,   front-right: 3277 /   5% / -78.06 dB"
                .to_owned();
        for _ in 0..4 {
            let (args, loudest) = step_args(&now, -0.05).expect("still leaning");
            assert_eq!(
                (loudest * 100.0).round(),
                (loudest * 100.0).floor(),
                "{loudest}"
            );
            now = said(&args);
        }
        let (args, loudest) = step_args(&now, -0.05).expect("still leaning");
        assert_eq!(args[2..], ["300", "150"], "both sides still apart");
        assert_eq!((loudest * 100.0).round(), 0.0, "and shown as silent");
        let (args, _) = step_args(&said(&args), 0.05).expect("still leaning");
        let [left, right] = [2, 3].map(|side| args[side].parse::<f32>().unwrap());
        assert!((right / left - 0.5).abs() < 0.01, "{args:?}");
        // Already quieter than the floor: going down does not make it louder.
        let low = "Volume: front-left: 200 /  0% / -inf dB,   front-right: 100 /  0% / -inf dB";
        assert_eq!(step_args(low, -0.05).unwrap().0[2..], ["200", "100"]);
    }

    /// Node ids are handed out anew by a restarted PipeWire. In a process of its own, pointed at no PipeWire, so that
    /// the real one is never reached and the store holds only this test's.
    #[test]
    fn a_restarted_pipewire_starts_with_no_balance_from_before() {
        const CHILD: &str = "AUTARK_TEST_NO_PIPEWIRE";
        if std::env::var_os(CHILD).is_none() {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "audio::tests::a_restarted_pipewire_starts_with_no_balance_from_before",
                ])
                .env(CHILD, "1")
                .env("PIPEWIRE_REMOTE", "/nonexistent/pipewire")
                .env("XDG_RUNTIME_DIR", "/nonexistent")
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&child.stdout);
            assert!(
                child.status.success() && said.contains("1 passed"),
                "{said}"
            );
            return;
        }
        let remembered = || leans().contains_key(&4243);
        leans().insert(4243, ("alsa_output.gone".to_owned(), -0.5));
        let watch_once = |reached: &mut bool| {
            let (updates, _received) = async_channel::unbounded();
            assert!(
                watch(updates, None, reached).is_err(),
                "no PipeWire to reach"
            );
        };
        // A watch that never connected leaves what another one knows.
        watch_once(&mut false);
        assert!(remembered());
        watch_once(&mut true);
        assert!(!remembered(), "the connection from before is gone");
    }

    #[test]
    fn a_leaning_output_dragged_to_nothing_keeps_both_sides_and_reads_as_zero() {
        for volume in [0.0, 0.002] {
            let (program, args) = volume_command(4242, volume, Some(("alsa_output.x", -0.5)));
            assert_eq!(program, "pactl");
            assert_eq!(args, ["set-sink-volume", "alsa_output.x", "300", "150"]);
        }
        // What PipeWire then says of it: nothing to see, and still leaning, also to a watcher that knew no balance.
        let floor = [300.0_f32, 150.0].map(|raw| (raw / 65536.0).powi(3));
        let node = props(floor.to_vec());
        let node = Pod::from_bytes(&node).unwrap();
        assert_eq!(parse_props(node).unwrap().volume, 0.0);
        for known in [0.0, -0.5] {
            let balance = parse_balance(node, known).unwrap();
            assert!((balance + 0.5).abs() < 0.001, "{balance}");
        }
        // Even ones go to true zero.
        assert_eq!(volume_command(4242, 0.0, None).1[2], "0.00");
    }

    #[test]
    fn a_volume_step_moves_both_sides_of_a_leaning_output_together() {
        let said = "Volume: front-left: 32768 /  50% / -18.06 dB,   front-right: 16384 /  25% / -36.12 dB\n        balance -0.50\n";
        let (args, loudest) = step_args(said, 0.25).expect("a leaning output");
        assert_eq!(
            args,
            ["set-sink-volume", "@DEFAULT_SINK@", "49152", "24576"]
        );
        assert_eq!(loudest, 0.75);
        // Never past full.
        assert_eq!(step_args(said, 0.9).unwrap().1, 1.0);
        // Even, mono and unreadable ones are the caller's own to step.
        let even =
            "Volume: front-left: 32768 /  50% / -18.06 dB,   front-right: 32768 /  50% / -18.06 dB";
        assert_eq!(step_args(even, 0.05), None);
        assert_eq!(
            step_args("Volume: mono: 32768 /  50% / -18.06 dB", 0.05),
            None
        );
        assert_eq!(step_args("", 0.05), None);
    }

    #[test]
    fn the_test_sound_goes_left_then_right_then_both() {
        let samples = test_sequence(RATE);
        let part = RATE as usize / 2;
        assert_eq!(samples.len(), 3 * part * 2);
        let heard = |index: usize, side: usize| {
            samples[index * part * 2..(index + 1) * part * 2]
                .iter()
                .skip(side)
                .step_by(2)
                .fold(0.0_f32, |peak, sample| peak.max(sample.abs()))
        };
        for (index, sides) in [[true, false], [false, true], [true, true]]
            .iter()
            .enumerate()
        {
            for (side, on) in sides.iter().enumerate() {
                let peak = heard(index, side);
                if *on {
                    assert!(
                        peak > 0.05 && peak < 0.6,
                        "part {index}, side {side}: {peak}"
                    );
                } else {
                    assert_eq!(peak, 0.0, "part {index}, side {side}");
                }
            }
            // Each part has faded before the next begins, so there is no click.
            assert!(samples[(index + 1) * part * 2 - 2].abs() < 0.01);
        }
    }
}
