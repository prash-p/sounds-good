//! Linux: a virtual output device inside the PipeWire graph.
//!
//! Two streams are created:
//!
//! * a **sink** named "Sounds Good" that applications play into, and
//! * an **output** stream that plays the processed audio on the real device.
//!
//! Both sit in the same graph and are scheduled in the same cycle: when the
//! sink receives a block it processes it and immediately triggers the output
//! stream, which hands the block on. Nothing is queued between the two, so
//! the route adds no buffering and cannot drift – the only delay is the
//! limiter's look-ahead.
//!
//! While running, the sink is made the default output so everything plays
//! through it; the previous default is restored on exit.
//!
//! The sink is stereo, or 7.1 when surround sound is wanted (see
//! [`Surround`]). Stereo played into the 7.1 sink arrives on its front left
//! and right channels only (PipeWire does not spread stereo over the other
//! channels unless upmixing was switched on), and comes out of the mix-down
//! unchanged. With surround kept, the output stream is 7.1 too and PipeWire
//! fits it to the device it plays on.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, bail, Context};
use pipewire as pw;
use pw::properties::properties;
use pw::spa;
use pw::stream::{StreamFlags, StreamRc, StreamState};
use sounds_good_dsp::{db_to_lin, surround, Processor};

use super::{DeviceInfo, DeviceList};
use crate::config::{Settings, Surround};
use crate::engine::Stop;
use crate::shared::{AtomicF32, AudioLink, Shared, SmoothGain, Status};

const SINK_NAME: &str = "sounds-good";
const SINK_DESCRIPTION: &str = "Sounds Good";
const OUTPUT_NAME: &str = "sounds-good-output";
const STEREO: [u32; 2] = [spa::sys::SPA_AUDIO_CHANNEL_FL, spa::sys::SPA_AUDIO_CHANNEL_FR];
/// The order `sounds_good_dsp` expects for eight channels.
const SURROUND_7_1: [u32; 8] = [
    spa::sys::SPA_AUDIO_CHANNEL_FL,
    spa::sys::SPA_AUDIO_CHANNEL_FR,
    spa::sys::SPA_AUDIO_CHANNEL_FC,
    spa::sys::SPA_AUDIO_CHANNEL_LFE,
    spa::sys::SPA_AUDIO_CHANNEL_RL,
    spa::sys::SPA_AUDIO_CHANNEL_RR,
    spa::sys::SPA_AUDIO_CHANNEL_SL,
    spa::sys::SPA_AUDIO_CHANNEL_SR,
];
/// Largest block handled per cycle; PipeWire's default maximum is 8192.
const MAX_QUANTUM: usize = 8192;
const SAMPLE_BYTES: usize = std::mem::size_of::<f32>();

/// `-EPIPE`: what the core reports when the daemon goes away.
const CONNECTION_LOST: i32 = -32;
const ROUNDTRIP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

const KEY_DEFAULT: &str = "default.audio.sink";
const KEY_CONFIGURED: &str = "default.configured.audio.sink";

#[derive(Clone, Debug)]
struct Sink {
    id: u32,
    name: String,
    description: String,
}

/// A stream that plays sound: an app.
struct Player {
    name: String,
    running: bool,
    _node: pw::node::Node,
    _listener: pw::node::NodeListener,
}

/// What we learn from the registry and the metadata object.
#[derive(Default)]
struct Graph {
    sinks: Vec<Sink>,
    default_sink: Option<String>,
    configured_sink: Option<String>,
    metadata: Option<pw::metadata::Metadata>,
    metadata_listener: Option<pw::metadata::MetadataListener>,
    /// Set once our own sink has shown up in the registry.
    own_sink_seen: bool,
    /// Whether to claim the default as soon as that is possible.
    make_default: bool,
    made_default: bool,

    /// While running: where to tell which device we play on and which apps
    /// play into us. The rest is only followed then.
    shared: Option<Arc<Shared>>,
    own_sink: Option<u32>,
    own_output: Option<u32>,
    /// Links between nodes: link id to (from node, to node).
    links: HashMap<u32, (u32, u32)>,
    players: HashMap<u32, Player>,
    /// What was last told.
    told: Option<(Option<String>, Vec<String>)>,
}

impl Graph {
    /// Tells `shared` where our output is linked to and which apps are
    /// playing into our sink, if that changed.
    fn tell(&mut self) {
        let Some(shared) = &self.shared else { return };
        let output = self
            .own_output
            .and_then(|me| self.links.values().find(|(from, _)| *from == me))
            .and_then(|(_, to)| self.sinks.iter().find(|s| s.id == *to))
            .map(|s| s.description.clone());
        let mut apps: Vec<String> = Vec::new();
        if let Some(me) = self.own_sink {
            for (from, to) in self.links.values() {
                match self.players.get(from) {
                    Some(player) if *to == me && player.running && !apps.contains(&player.name) => {
                        apps.push(player.name.clone());
                    }
                    _ => {}
                }
            }
        }
        apps.sort();
        let now = (output, apps);
        if self.told.as_ref() != Some(&now) {
            if self.told.as_ref().is_none_or(|(_, apps)| *apps != now.1) {
                log::debug!("apps playing: {:?}", now.1);
            }
            if let Some(output) = &now.0 {
                shared.set_output_name(output);
            }
            shared.set_playing_apps(Some(now.1.clone()));
            self.told = Some(now);
        }
    }

    fn claim_default(&mut self) {
        if !self.make_default || self.made_default || !self.own_sink_seen {
            return;
        }
        if let Some(metadata) = &self.metadata {
            metadata.set_property(
                0,
                KEY_CONFIGURED,
                Some("Spa:String:JSON"),
                Some(&format!("{{\"name\":\"{SINK_NAME}\"}}")),
            );
            self.made_default = true;
            log::info!("made \"{SINK_DESCRIPTION}\" the default output");
        }
    }
}

/// Follows whether an app's stream is playing, and its name.
fn follow_player(
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&spa::utils::dict::DictRef>,
    fallback: String,
    graph: &Rc<RefCell<Graph>>,
) {
    let Ok(node) = registry.bind::<pw::node::Node, _>(global) else {
        return;
    };
    let id = global.id;
    let weak: Weak<RefCell<Graph>> = Rc::downgrade(graph);
    let listener = node
        .add_listener_local()
        .info(move |info| {
            let Some(graph) = weak.upgrade() else { return };
            let Ok(mut graph) = graph.try_borrow_mut() else { return };
            let running = matches!(info.state(), pw::node::NodeState::Running);
            let name = info.props().and_then(|p| {
                p.get("application.name")
                    .or_else(|| p.get("application.process.binary"))
                    .map(str::to_string)
            });
            if let Some(player) = graph.players.get_mut(&id) {
                player.running = running;
                if let Some(name) = name {
                    player.name = name;
                }
            }
            graph.tell();
        })
        .register();
    graph.borrow_mut().players.insert(
        id,
        Player {
            name: fallback,
            running: false,
            _node: node,
            _listener: listener,
        },
    );
}

/// Extracts `name` from the `{"name":"..."}` JSON used by default metadata.
fn json_name(value: &str) -> Option<String> {
    let rest = &value[value.find("\"name\"")? + 6..];
    let rest = &rest[rest.find(':')? + 1..];
    let start = rest.find('"')? + 1;
    let end = start + rest[start..].find('"')?;
    Some(rest[start..end].to_string())
}

struct Connection {
    mainloop: pw::main_loop::MainLoopRc,
    _context: pw::context::ContextRc,
    core: pw::core::CoreRc,
    registry: pw::registry::RegistryRc,
    graph: Rc<RefCell<Graph>>,
    _registry_listener: pw::registry::Listener,
}

impl Drop for Connection {
    fn drop(&mut self) {
        // The listeners hold on to the graph, which holds them: let go of
        // them, and of the proxies, while the connection is still there.
        if let Ok(mut graph) = self.graph.try_borrow_mut() {
            graph.players.clear();
            graph.metadata_listener = None;
            graph.metadata = None;
            graph.shared = None;
        }
    }
}

impl Connection {
    fn open(make_default: bool) -> anyhow::Result<Self> {
        pw::init();
        let mainloop = pw::main_loop::MainLoopRc::new(None).context("creating PipeWire loop")?;
        let context = pw::context::ContextRc::new(&mainloop, None).context("creating PipeWire context")?;
        let core = context
            .connect_rc(None)
            .map_err(|e| anyhow!("cannot connect to PipeWire ({e}); is it running?"))?;
        let registry = core.get_registry_rc().context("getting PipeWire registry")?;
        let graph = Rc::new(RefCell::new(Graph {
            make_default,
            ..Graph::default()
        }));

        let g = graph.clone();
        let g_remove = graph.clone();
        let reg = registry.clone();
        let registry_listener = registry
            .add_listener_local()
            .global(move |global| {
                let Some(props) = global.props else { return };
                match global.type_ {
                    pw::types::ObjectType::Node => {
                        let class = props.get("media.class");
                        let name = props.get("node.name");
                        if class == Some("Stream/Output/Audio") {
                            if name == Some(OUTPUT_NAME) {
                                let mut graph = g.borrow_mut();
                                graph.own_output = Some(global.id);
                                graph.tell();
                            } else if g.borrow().shared.is_some() {
                                let fallback = props
                                    .get("application.name")
                                    .or(name)
                                    .unwrap_or("Unknown app")
                                    .to_string();
                                follow_player(&reg, global, fallback, &g);
                            }
                            return;
                        }
                        if class != Some("Audio/Sink") {
                            return;
                        }
                        let Some(name) = name else { return };
                        let mut graph = g.borrow_mut();
                        if name == SINK_NAME {
                            graph.own_sink_seen = true;
                            graph.own_sink = Some(global.id);
                            graph.claim_default();
                            graph.tell();
                            return;
                        }
                        let description = props
                            .get("node.description")
                            .or_else(|| props.get("node.nick"))
                            .unwrap_or(name);
                        graph.sinks.push(Sink {
                            id: global.id,
                            name: name.to_string(),
                            description: description.to_string(),
                        });
                        graph.tell();
                    }
                    pw::types::ObjectType::Link => {
                        let node = |key: &str| props.get(key).and_then(|v| v.parse::<u32>().ok());
                        if let (Some(from), Some(to)) = (node("link.output.node"), node("link.input.node")) {
                            let mut graph = g.borrow_mut();
                            graph.links.insert(global.id, (from, to));
                            graph.tell();
                        }
                    }
                    pw::types::ObjectType::Metadata => {
                        if props.get("metadata.name") != Some("default") {
                            return;
                        }
                        let Ok(metadata) = reg.bind::<pw::metadata::Metadata, _>(global) else {
                            return;
                        };
                        let g2 = g.clone();
                        let listener = metadata
                            .add_listener_local()
                            .property(move |_subject, key, _type, value| {
                                // try_borrow: setting a property from inside
                                // a graph borrow re-enters here.
                                if let Ok(mut graph) = g2.try_borrow_mut() {
                                    let name = value.and_then(json_name);
                                    match key {
                                        Some(KEY_DEFAULT) => graph.default_sink = name,
                                        Some(KEY_CONFIGURED) => graph.configured_sink = name,
                                        _ => {}
                                    }
                                }
                                0
                            })
                            .register();
                        let mut graph = g.borrow_mut();
                        graph.metadata = Some(metadata);
                        graph.metadata_listener = Some(listener);
                        graph.claim_default();
                    }
                    _ => {}
                }
            })
            .global_remove(move |id| {
                let mut graph = g_remove.borrow_mut();
                graph.sinks.retain(|s| s.id != id);
                graph.links.remove(&id);
                graph.players.remove(&id);
                if graph.own_sink == Some(id) {
                    graph.own_sink = None;
                }
                if graph.own_output == Some(id) {
                    graph.own_output = None;
                }
                graph.tell();
            })
            .register();

        Ok(Self {
            mainloop,
            _context: context,
            core,
            registry,
            graph,
            _registry_listener: registry_listener,
        })
    }

    /// Runs the loop until the server has answered everything sent so far.
    /// Fails instead of waiting forever if the connection is lost meanwhile.
    fn roundtrip(&self) -> anyhow::Result<()> {
        let done = Rc::new(std::cell::Cell::new(false));
        let lost = Rc::new(std::cell::Cell::new(false));
        let pending = self.core.sync(0).context("PipeWire sync")?;
        let d = done.clone();
        let l = self.mainloop.clone();
        let lost_flag = lost.clone();
        let lost_loop = self.mainloop.clone();
        let _listener = self
            .core
            .add_listener_local()
            .done(move |id, seq| {
                if id == pw::core::PW_ID_CORE && seq == pending {
                    d.set(true);
                    l.quit();
                }
            })
            .error(move |id, _seq, res, _message| {
                if id == pw::core::PW_ID_CORE && res == CONNECTION_LOST {
                    lost_flag.set(true);
                    lost_loop.quit();
                }
            })
            .register();
        // A server that stops answering without closing the connection must
        // not hang us either.
        let timed_out = lost.clone();
        let timeout_loop = self.mainloop.clone();
        let timer = self.mainloop.loop_().add_timer(move |_| {
            timed_out.set(true);
            timeout_loop.quit();
        });
        timer
            .update_timer(Some(ROUNDTRIP_TIMEOUT), None)
            .into_result()
            .context("arming the PipeWire timeout")?;
        while !done.get() && !lost.get() {
            self.mainloop.run();
        }
        if !done.get() {
            bail!("connection to PipeWire lost");
        }
        Ok(())
    }
}

pub fn list_devices() -> anyhow::Result<DeviceList> {
    let conn = Connection::open(false)?;
    // First pass: globals arrive and the metadata gets bound. Second pass:
    // the metadata's properties arrive.
    conn.roundtrip()?;
    conn.roundtrip()?;
    let graph = conn.graph.borrow();
    let outputs = graph
        .sinks
        .iter()
        .map(|s| DeviceInfo {
            id: s.name.clone(),
            name: s.description.clone(),
            is_default: graph.default_sink.as_deref() == Some(&s.name),
        })
        .collect();
    Ok(DeviceList {
        outputs,
        captures: Vec::new(),
    })
}

/// State touched by the real-time callbacks.
struct Rt {
    processor: Option<Processor>,
    link: AudioLink,
    /// What came into a 7.1 sink, to be mixed down before processing.
    input: Vec<f32>,
    /// The block handed from the sink callback to the output callback.
    block: Vec<f32>,
    frames: usize,
    /// Undoes the sink's own volume before processing…
    pre: SmoothGain,
    /// …and reapplies it (with the app volume) afterwards.
    post: SmoothGain,
}

/// Volume of our sink as set with the system volume control.
///
/// PipeWire applies it to the audio before we see it. Left alone, turning
/// the system volume down would just make the leveler turn it back up. So
/// the callback divides it out before processing and multiplies it back in
/// afterwards: the system volume keeps working as a volume control.
struct SinkVolume {
    volume: AtomicF32,
    muted: AtomicBool,
}

/// Channels of the sink and of the output stream.
fn channel_counts(surround: Surround) -> (usize, usize) {
    match surround {
        Surround::Off => (2, 2),
        Surround::MixDown => (8, 2),
        Surround::Keep => (8, 8),
    }
}

fn positions(channels: usize) -> &'static [u32] {
    if channels == SURROUND_7_1.len() {
        &SURROUND_7_1
    } else {
        &STEREO
    }
}

/// The `audio.position` property for a channel count.
fn position_names(channels: usize) -> &'static str {
    if channels == SURROUND_7_1.len() {
        "FL,FR,FC,LFE,RL,RR,SL,SR"
    } else {
        "FL,FR"
    }
}

fn format_param(buffer: &mut Vec<u8>, channels: usize) -> anyhow::Result<&spa::pod::Pod> {
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.set_format(spa::param::audio::AudioFormat::F32LE);
    info.set_channels(channels as u32);
    let mut position = [0u32; spa::sys::SPA_AUDIO_MAX_CHANNELS as usize];
    position[..channels].copy_from_slice(positions(channels));
    info.set_position(position);
    // The rate is left open: the stream then runs at whatever rate the graph
    // uses and no resampler is inserted.
    let object = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    *buffer = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .map_err(|e| anyhow!("building audio format: {e:?}"))?
    .0
    .into_inner();
    spa::pod::Pod::from_bytes(buffer).ok_or_else(|| anyhow!("building audio format"))
}

fn parse_rate(param: &spa::pod::Pod, channels: usize) -> Option<u32> {
    use spa::param::format::{MediaSubtype, MediaType};
    let (media_type, media_subtype) = spa::param::format_utils::parse_format(param).ok()?;
    if media_type != MediaType::Audio || media_subtype != MediaSubtype::Raw {
        return None;
    }
    let mut info = spa::param::audio::AudioInfoRaw::new();
    info.parse(param).ok()?;
    (info.channels() as usize == channels && info.rate() > 0).then_some(info.rate())
}

pub fn run(settings: &Settings, shared: &Arc<Shared>, stop: &Arc<Stop>) -> anyhow::Result<()> {
    let (sink_channels, out_channels) = channel_counts(settings.surround);
    let mixing = sink_channels != out_channels;
    let conn = Connection::open(settings.make_default)?;
    conn.graph.borrow_mut().shared = Some(shared.clone());
    conn.roundtrip()?;
    conn.roundtrip()?;

    // What to restore on exit. If the stored default is our own sink, a
    // previous run did not get to clean up; there is nothing to go back to.
    let previous_default = conn
        .graph
        .borrow()
        .configured_sink
        .clone()
        .filter(|name| name != SINK_NAME);

    let output_target = match &settings.output_device {
        Some(wanted) => {
            let graph = conn.graph.borrow();
            let sink = graph
                .sinks
                .iter()
                .find(|s| &s.name == wanted)
                .ok_or_else(|| anyhow!("the output device is not connected"))?;
            shared.set_output_name(&sink.description);
            Some((sink.name.clone(), sink.description.clone()))
        }
        None => None,
    };

    let failure: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let rt = Arc::new(Mutex::new(Rt {
        processor: None,
        link: AudioLink::new(shared.clone()),
        input: vec![0.0; if mixing { MAX_QUANTUM * sink_channels } else { 0 }],
        block: vec![0.0; MAX_QUANTUM * out_channels],
        frames: 0,
        pre: SmoothGain::new(48_000.0),
        post: SmoothGain::new(48_000.0),
    }));
    let sink_volume = Arc::new(SinkVolume {
        volume: AtomicF32::new(1.0),
        muted: AtomicBool::new(false),
    });

    // The link group tells the session manager that the two streams belong
    // together, so it never connects our output to our own sink. The node
    // group puts them under one driver so they run in the same cycle.
    let group = format!("sounds-good-{}", std::process::id());

    let mut output_props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Playback",
        *pw::keys::MEDIA_ROLE => "Movie",
        *pw::keys::NODE_NAME => OUTPUT_NAME,
        *pw::keys::NODE_DESCRIPTION => "Sounds Good output",
        *pw::keys::NODE_GROUP => group.as_str(),
        *pw::keys::NODE_LINK_GROUP => group.as_str(),
        *pw::keys::NODE_PASSIVE => "true",
        *pw::keys::AUDIO_CHANNELS => out_channels.to_string(),
        "audio.position" => position_names(out_channels),
    };
    if let Some((name, _)) = &output_target {
        output_props.insert(*pw::keys::TARGET_OBJECT, name.as_str());
    }
    let output = StreamRc::new(conn.core.clone(), OUTPUT_NAME, output_props).context("creating output stream")?;

    let out_rt = rt.clone();
    let out_failure = failure.clone();
    let out_loop = conn.mainloop.clone();
    let _output_listener = output
        .add_local_listener_with_user_data(())
        .state_changed(move |_, _, old, new| {
            log::debug!("output stream: {old:?} -> {new:?}");
            if let StreamState::Error(message) = new {
                out_failure
                    .borrow_mut()
                    .get_or_insert(format!("output stream failed: {message}"));
                out_loop.quit();
            }
        })
        .process(move |stream, _| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let datas = buffer.datas_mut();
            let Some(data) = datas.first_mut() else { return };
            let stride = SAMPLE_BYTES * out_channels;
            let mut written = 0;
            if let (Some(bytes), Ok(mut rt)) = (data.data(), out_rt.try_lock()) {
                let frames = rt.frames.min(bytes.len() / stride);
                for (dst, src) in bytes
                    .chunks_exact_mut(SAMPLE_BYTES)
                    .zip(&rt.block[..frames * out_channels])
                {
                    dst.copy_from_slice(&src.to_le_bytes());
                }
                rt.frames = 0;
                written = frames;
            }
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as i32;
            *chunk.size_mut() = (written * stride) as u32;
        })
        .register()
        .context("registering output stream")?;

    let sink_props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CLASS => "Audio/Sink",
        *pw::keys::NODE_NAME => SINK_NAME,
        *pw::keys::NODE_DESCRIPTION => SINK_DESCRIPTION,
        *pw::keys::NODE_GROUP => group.as_str(),
        *pw::keys::NODE_LINK_GROUP => group.as_str(),
        *pw::keys::NODE_VIRTUAL => "true",
        *pw::keys::AUDIO_CHANNELS => sink_channels.to_string(),
        "audio.position" => position_names(sink_channels),
    };
    let sink = StreamRc::new(conn.core.clone(), SINK_NAME, sink_props).context("creating sink stream")?;

    let sink_rt = rt.clone();
    let format_rt = rt.clone();
    let format_shared = shared.clone();
    let state_shared = shared.clone();
    let sink_failure = failure.clone();
    let sink_loop = conn.mainloop.clone();
    let control_volume = sink_volume.clone();
    let process_volume = sink_volume.clone();
    let process_shared = shared.clone();
    let triggered = output.clone();
    let _sink_listener = sink
        .add_local_listener_with_user_data(())
        .state_changed(move |_, _, old, new| {
            log::debug!("sink stream: {old:?} -> {new:?}");
            match new {
                StreamState::Error(message) => {
                    sink_failure
                        .borrow_mut()
                        .get_or_insert(format!("virtual device failed: {message}"));
                    sink_loop.quit();
                }
                // Nothing is playing: do not leave stale meter readings up.
                StreamState::Paused => {
                    let rate = state_shared.sample_rate.load(Relaxed);
                    state_shared.clear_stream();
                    state_shared.sample_rate.store(rate, Relaxed);
                    state_shared.channels.store(sink_channels as u32, Relaxed);
                }
                _ => {}
            }
        })
        .param_changed(move |_, _, id, param| {
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let Some(rate) = param.and_then(|p| parse_rate(p, sink_channels)) else {
                return;
            };
            // The stream is not processing while its format is negotiated,
            // so this lock is never contended with the audio thread.
            let mut rt = format_rt.lock().unwrap_or_else(|e| e.into_inner());
            let rebuild = rt.processor.as_ref().is_none_or(|p| p.sample_rate() != rate as f32);
            if rebuild {
                log::info!("virtual device running at {rate} Hz");
                rt.processor = Some(Processor::new(rate as f32, out_channels));
                rt.pre = SmoothGain::new(rate as f32);
                rt.post = SmoothGain::new(rate as f32);
            }
            format_shared.sample_rate.store(rate, Relaxed);
            format_shared.channels.store(sink_channels as u32, Relaxed);
        })
        .control_info(move |_, _, id, control| {
            if control.is_null() {
                return;
            }
            // SAFETY: PipeWire hands us a valid control description whose
            // `values` array holds `n_values` floats for the duration of the
            // callback.
            let values = unsafe {
                let c = &*control;
                if c.values.is_null() || c.n_values == 0 {
                    return;
                }
                std::slice::from_raw_parts(c.values, c.n_values as usize)
            };
            if id == spa::sys::SPA_PROP_channelVolumes {
                let loudest = values.iter().fold(0.0f32, |m, &v| m.max(v));
                control_volume.volume.set(loudest);
            } else if id == spa::sys::SPA_PROP_mute {
                control_volume.muted.store(values[0] > 0.5, Relaxed);
            }
        })
        .process(move |stream, _| {
            {
                let Ok(mut rt) = sink_rt.try_lock() else { return };
                let rt = &mut *rt;
                let Some(processor) = rt.processor.as_mut() else { return };

                let mut frames = 0;
                if let Some(mut buffer) = stream.dequeue_buffer() {
                    if let Some(data) = buffer.datas_mut().first_mut() {
                        let offset = data.chunk().offset() as usize;
                        let size = data.chunk().size() as usize;
                        if let Some(bytes) = data.data() {
                            let end = (offset + size).min(bytes.len());
                            let bytes = &bytes[offset.min(end)..end];
                            frames = (bytes.len() / (SAMPLE_BYTES * sink_channels)).min(MAX_QUANTUM);
                            let into = if mixing { &mut rt.input } else { &mut rt.block };
                            for (dst, src) in into[..frames * sink_channels]
                                .iter_mut()
                                .zip(bytes.chunks_exact(SAMPLE_BYTES))
                            {
                                *dst = f32::from_le_bytes([src[0], src[1], src[2], src[3]]);
                            }
                        }
                    }
                }
                if frames == 0 {
                    return;
                }
                if mixing {
                    surround::mix_down(
                        &rt.input[..frames * sink_channels],
                        sink_channels,
                        &mut rt.block[..frames * out_channels],
                    );
                }
                let block = &mut rt.block[..frames * out_channels];

                // See `SinkVolume`. Below -60 dB there is nothing worth
                // restoring.
                let system = process_volume.volume.get();
                let system = if process_volume.muted.load(Relaxed) {
                    0.0
                } else {
                    system
                };
                let undo = if system > 0.001 { 1.0 / system } else { 1.0 };
                rt.pre.apply(block, out_channels, undo);

                rt.link.sync(processor);
                processor.process(block);
                rt.link.publish(processor, 0.0);

                let app = db_to_lin(process_shared.volume_db());
                let redo = if system > 0.001 { system } else { 1.0 };
                rt.post.apply(block, out_channels, redo * app);

                rt.frames = frames;
            }
            // Hand the block to the output stream within this same cycle.
            // The output's process callback runs inside this call, which is
            // why the lock above had to be released first.
            let _ = triggered.trigger_process();
        })
        .register()
        .context("registering sink stream")?;

    let mut format_bytes = Vec::new();
    let mut params = [format_param(&mut format_bytes, out_channels)?];
    output
        .connect(
            spa::utils::Direction::Output,
            None,
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS | StreamFlags::TRIGGER,
            &mut params,
        )
        .context("connecting output stream")?;
    let mut format_bytes = Vec::new();
    let mut params = [format_param(&mut format_bytes, sink_channels)?];
    sink.connect(
        spa::utils::Direction::Input,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
        &mut params,
    )
    .context("connecting sink stream")?;

    // A lost connection (daemon restarted) ends the run with an error; the
    // engine then reconnects.
    let core_failure = failure.clone();
    let core_loop = conn.mainloop.clone();
    let _core_listener = conn
        .core
        .add_listener_local()
        .error(move |id, _seq, res, message| {
            log::warn!("PipeWire error on object {id}: {message} ({res})");
            if id == pw::core::PW_ID_CORE && res == CONNECTION_LOST {
                core_failure
                    .borrow_mut()
                    .get_or_insert("connection to PipeWire lost".to_string());
                core_loop.quit();
            }
        })
        .register();

    // Wake the loop from the engine thread when asked to stop.
    let (stop_tx, stop_rx) = pw::channel::channel::<()>();
    let quit_loop = conn.mainloop.clone();
    let _stop_receiver = stop_rx.attach(conn.mainloop.loop_(), move |_| quit_loop.quit());
    let stop_tx = Mutex::new(stop_tx);
    stop.on_stop(move || {
        if let Ok(tx) = stop_tx.lock() {
            let _ = tx.send(());
        }
    });

    let layout = match settings.surround {
        Surround::Off => "",
        Surround::MixDown => " (7.1, mixed down)",
        Surround::Keep => " (7.1)",
    };
    let route = match &output_target {
        Some((_, description)) => format!("Virtual device \"{SINK_DESCRIPTION}\"{layout}, playing on {description}"),
        None => format!("Virtual device \"{SINK_DESCRIPTION}\"{layout}, playing on the default output"),
    };
    // Verified by measurement: nothing but the look-ahead is added.
    shared.latency_exact.store(true, Relaxed);
    shared.set_status(Status::Running(route));

    while !stop.is_requested() && failure.borrow().is_none() {
        conn.mainloop.run();
    }

    // Give the default output back before the sink disappears.
    {
        let graph = conn.graph.borrow();
        if graph.made_default {
            if let Some(metadata) = &graph.metadata {
                let value = previous_default.as_ref().map(|name| format!("{{\"name\":\"{name}\"}}"));
                metadata.set_property(
                    0,
                    KEY_CONFIGURED,
                    value.as_ref().map(|_| "Spa:String:JSON"),
                    value.as_deref(),
                );
            }
        }
    }
    if failure.borrow().is_none() {
        let _ = conn.roundtrip();
    }
    let _ = sink.disconnect();
    let _ = output.disconnect();
    drop(conn.registry.clone());

    if let Some(message) = failure.borrow_mut().take() {
        bail!(message);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_metadata_json() {
        assert_eq!(
            json_name(r#"{"name":"alsa_output.pci"}"#).as_deref(),
            Some("alsa_output.pci")
        );
        assert_eq!(json_name(r#"{ "name" : "a b" }"#).as_deref(), Some("a b"));
        assert_eq!(json_name("{}"), None);
        assert_eq!(json_name(""), None);
        assert_eq!(json_name(r#"{"name":}"#), None);
    }
}
