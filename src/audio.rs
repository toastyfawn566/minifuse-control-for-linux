//! PipeWire mixes and peak meters.
//!
//! The Windows loopback mixer lives in Arturia's ASIO driver. These mixes are
//! real PipeWire devices: hardware inputs 1–2 and a dedicated playback sink
//! summed into Monitor, Loopback 3/4, and a software Loopback 5/6.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;

const PACTL: &str = "/usr/bin/pactl";
const PW_LINK: &str = "/usr/bin/pw-link";
const PW_META: &str = "/usr/bin/pw-metadata";
const PW_RECORD: &str = "/usr/bin/pw-record";
const PW_CLI: &str = "/usr/bin/pw-cli";
const PW_DUMP: &str = "/usr/bin/pw-dump";
const METER_NODE: &str = "minifuse-control-meter";
const PEAK_SHM: &str = "/dev/shm/minifuse-control-peaks";
const PEAK_MAGIC: u32 = 0x4D46_4343;
const TAP_GRAPH: &str = "{ nodes = [ { type = ladspa name = meter plugin = mfcc_meter label = mfcc_meter } ] }";

#[derive(Clone, Default)]
pub struct Graph {
    pub rate: Option<u32>,
    pub device_rate: Option<u32>,
    pub device_bits: Option<u16>,
    pub quantum: Option<u32>,
    pub force_quantum: Option<u32>,
    pub card_name: Option<String>,
    pub profile: Option<String>,
    pub profiles: Vec<String>,
    pub capture: Option<String>,
    pub playback: Option<String>,
    pub capture_channels: usize,
    pub playback_channels: usize,
}

#[derive(Clone, Copy)]
pub enum SendKind {
    Inputs,
    Playback,
}

#[derive(Clone)]
pub struct SendSpec {
    pub media: String,
    pub kind: SendKind,
    pub left: f32,
    pub right: f32,
}

pub fn discover(stick_capture: Option<&str>, stick_playback: Option<&str>) -> Graph {
    let mut graph = Graph::default();
    if let Ok(text) = run(&[PW_META, "-n", "settings"]) {
        for line in text.lines() {
            if let Some(value) = meta_value(line, "clock.rate") {
                graph.rate = value.parse().ok();
            } else if let Some(value) = meta_value(line, "clock.quantum") {
                graph.quantum = value.parse().ok();
            } else if let Some(value) = meta_value(line, "clock.force-quantum") {
                graph.force_quantum = value.parse().ok();
            }
        }
    }
    let sources = pactl_json("sources").unwrap_or_default();
    let sinks = pactl_json("sinks").unwrap_or_default();
    if let Some((name, channels)) = choose_node(&sources, "input", stick_capture) {
        graph.capture = Some(name);
        graph.capture_channels = channels;
    }
    if let Some((name, channels)) = choose_node(&sinks, "output", stick_playback) {
        graph.playback = Some(name);
        graph.playback_channels = channels;
    }
    let Ok(cards) = pactl_json("cards") else {
        apply_device_format(&mut graph, &sources, &sinks);
        return graph;
    };
    for card in cards {
        if !mentions_minifuse(&card) {
            continue;
        }
        graph.card_name = card.get("name").and_then(Value::as_str).map(str::to_string);
        graph.profile = card.get("active_profile").and_then(Value::as_str).map(str::to_string);
        if let Some(profiles) = card.get("profiles").and_then(Value::as_object) {
            graph.profiles = profiles.keys().cloned().collect();
        }
        break;
    }
    apply_device_format(&mut graph, &sources, &sinks);
    graph
}

fn apply_device_format(graph: &mut Graph, sources: &[Value], sinks: &[Value]) {
    let capture = graph.capture.clone();
    let playback = graph.playback.clone();
    let spec = capture.as_deref().and_then(|name| sample_spec(sources, name))
        .or_else(|| playback.as_deref().and_then(|name| sample_spec(sinks, name)));
    if let Some((rate, bits)) = spec {
        graph.device_rate = Some(rate);
        graph.device_bits = Some(bits);
    }
}

fn sample_spec(entries: &[Value], name: &str) -> Option<(u32, u16)> {
    let spec = entries.iter()
        .find(|entry| entry.get("name").and_then(Value::as_str) == Some(name))
        .and_then(|entry| entry.get("sample_specification").and_then(Value::as_str))?;
    parse_spec(spec)
}

fn parse_spec(spec: &str) -> Option<(u32, u16)> {
    let mut rate = None;
    let mut bits = None;
    for part in spec.split_whitespace() {
        if let Some(hz) = part.strip_suffix("Hz").or_else(|| part.strip_suffix("hz")) {
            rate = hz.parse().ok();
        } else if part.len() > 1 && matches!(part.as_bytes()[0], b's' | b'S') {
            let digits: String = part[1..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(width) = digits.parse::<u16>() {
                bits = Some(if width >= 24 { 24 } else { width });
            }
        }
    }
    Some((rate?, bits.unwrap_or(24)))
}

fn choose_node(entries: &[Value], kind: &str, stick: Option<&str>) -> Option<(String, usize)> {
    let mut best: Option<(u8, u8, String, usize)> = None;
    for entry in entries {
        let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
        if !hardware_node(name, kind) {
            continue;
        }
        let channels = channel_count(entry).max(1);
        if stick == Some(name) {
            return Some((name.to_string(), channels));
        }
        let state = entry.get("state").and_then(Value::as_str).unwrap_or("");
        let state_rank = match state {
            "RUNNING" => 0,
            "IDLE" => 1,
            _ => 2,
        };
        let duplicate = u8::from(name.contains(".pro-input-0.") || name.contains(".pro-output-0."));
        let rank = (duplicate, state_rank);
        if best.as_ref().is_none_or(|current| (current.0, current.1) > rank) {
            best = Some((duplicate, state_rank, name.to_string(), channels));
        }
    }
    best.map(|chosen| (chosen.2, chosen.3))
}

fn hardware_node(name: &str, kind: &str) -> bool {
    let name = name.to_ascii_lowercase();
    if name.contains("mfcc_") || name.ends_with(".monitor") {
        return false;
    }
    if !(name.contains("minifuse") || name.contains("arturia")) {
        return false;
    }
    name.contains(kind)
}

fn channel_count(entry: &Value) -> usize {
    match entry.get("channel_map").and_then(Value::as_str) {
        Some(map) if !map.is_empty() => map.split(',').filter(|s| !s.is_empty()).count(),
        _ => 0,
    }
}

fn mentions_minifuse(entry: &Value) -> bool {
    let blob = entry.to_string().to_ascii_lowercase();
    blob.contains("minifuse") || blob.contains("arturia")
}

fn meta_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("key:'{key}'");
    if !line.contains(&needle) {
        return None;
    }
    let start = line.find("value:'")? + "value:'".len();
    let rest = &line[start..];
    let end = rest.find('\'')?;
    Some(&rest[..end])
}

pub struct Levels {
    pub peaks: [f32; 4],
    pub error: String,
}

pub struct Meter {
    stop: Arc<AtomicBool>,
    pid: Arc<Mutex<Option<u32>>>,
    thread: Option<JoinHandle<()>>,
}

impl Meter {
    pub fn start(target: String, channels: usize, levels: Arc<Mutex<Levels>>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let pid = Arc::new(Mutex::new(None));
        let pid_slot = pid.clone();
        let channels = channels.clamp(1, 4);
        let thread = thread::spawn(move || meter_loop(target, channels, levels, flag, pid_slot));
        Self { stop, pid, thread: Some(thread) }
    }

    pub fn alive(&self) -> bool {
        self.thread.as_ref().is_some_and(|thread| !thread.is_finished())
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(pid) = self.pid.lock().ok().and_then(|slot| *slot) {
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn capture_node_ids(name: Option<&str>) -> Vec<u32> {
    let Ok(output) = Command::new(PW_DUMP).output() else {
        return Vec::new();
    };
    let Ok(list) = serde_json::from_slice::<Vec<Value>>(&output.stdout) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for obj in list {
        let Some(node_name) = obj.pointer("/info/props/node.name").and_then(Value::as_str) else {
            continue;
        };
        let matches = match name {
            Some(wanted) => node_name == wanted,
            None => node_name.contains("MiniFuse") && node_name.contains("pro-input") && !node_name.contains("monitor"),
        };
        if !matches {
            continue;
        }
        if let Some(id) = obj.get("id").and_then(Value::as_u64) {
            ids.push(id as u32);
        }
    }
    ids
}

fn set_filter_graph(node: u32, graph: &str) -> bool {
    let param = serde_json::json!({ "params": ["audioconvert.filter-graph.0", graph] }).to_string();
    Command::new(PW_CLI)
        .args(["s", &node.to_string(), "Props", &param])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Read the pre-mute peaks. The desktop mute zeros the source ports, and the
/// hardware signal light is before that mute.
fn read_tap() -> Option<(u32, [f32; 4])> {
    for _ in 0..5 {
        let bytes = std::fs::read(PEAK_SHM).ok()?;
        if bytes.len() < 24 {
            return None;
        }
        let magic = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
        let seq = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
        if magic != PEAK_MAGIC || seq & 1 == 1 {
            continue;
        }
        let mut peak = [0f32; 4];
        for channel in 0..4 {
            let start = 8 + channel * 4;
            peak[channel] = f32::from_le_bytes(bytes[start..start + 4].try_into().ok()?);
        }
        let check = std::fs::read(PEAK_SHM).ok()?;
        if check.len() < 8 {
            continue;
        }
        let seq_after = u32::from_le_bytes(check[4..8].try_into().ok()?);
        if seq == seq_after {
            return Some((seq, peak));
        }
    }
    None
}

fn tap_is_live() -> bool {
    let Some((first, _)) = read_tap() else {
        return false;
    };
    thread::sleep(Duration::from_millis(40));
    let Some((second, _)) = read_tap() else {
        return false;
    };
    second != first
}

fn ensure_peak_tap(target: &str) -> bool {
    if tap_is_live() {
        return true;
    }
    let Some(node) = capture_node_ids(Some(target)).into_iter().next() else {
        return false;
    };
    set_filter_graph(node, TAP_GRAPH) && tap_is_live()
}

fn clear_peak_taps() {
    for node in capture_node_ids(None) {
        set_filter_graph(node, "");
    }
}

/// Keep a fallback meter on the MiniFuse capture ports when the pre-mute tap
/// is not available. EasyEffects otherwise takes over the recording.
fn pin_meter_links(target: &str) -> bool {
    for ch in 0..4 {
        let _ = Command::new(PW_LINK)
            .args([
                &format!("{target}:capture_AUX{ch}"),
                &format!("{METER_NODE}:input_AUX{ch}"),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let Ok(output) = Command::new(PW_LINK).arg("-l").output() else {
        return false;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut current = String::new();
    let mut linked = [false; 4];
    for line in text.lines() {
        if line.starts_with("  |") || line.starts_with("\t|") || line.starts_with('|') {
            let Some(peer) = line.trim().strip_prefix("|<-") else { continue };
            let peer = peer.trim();
            let ch = {
                let Some(rest) = current.strip_prefix(&format!("{METER_NODE}:input_AUX")) else { continue };
                let Ok(ch) = rest.parse::<usize>() else { continue };
                ch
            };
            if ch >= 4 {
                continue;
            }
            let want = format!("{target}:capture_AUX{ch}");
            if peer == want {
                linked[ch] = true;
            } else {
                let _ = Command::new(PW_LINK)
                    .args(["-d", peer, &current])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        } else if !line.is_empty() {
            current = line.trim().to_string();
        }
    }
    linked.iter().all(|ok| *ok)
}

fn tap_meter_loop(target: &str, levels: &Arc<Mutex<Levels>>, stop: &Arc<AtomicBool>) -> bool {
    if !tap_is_live() && !ensure_peak_tap(target) {
        return false;
    }
    let mut last_seq = 0u32;
    let mut last_move = Instant::now();
    let mut failures = 0u32;
    while !stop.load(Ordering::Relaxed) {
        if let Some((seq, peak)) = read_tap() {
            if seq != last_seq {
                last_seq = seq;
                last_move = Instant::now();
                failures = 0;
            }
            if let Ok(mut levels) = levels.lock() {
                levels.peaks = peak;
                levels.error.clear();
            }
        }
        if last_move.elapsed() > Duration::from_secs(1) {
            if ensure_peak_tap(target) {
                last_move = Instant::now();
            } else {
                failures += 1;
                if failures > 8 {
                    return false;
                }
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    true
}

fn meter_loop(target: String, channels: usize, levels: Arc<Mutex<Levels>>, stop: Arc<AtomicBool>, pid: Arc<Mutex<Option<u32>>>) {
    if tap_meter_loop(&target, &levels, &stop) {
        return;
    }
    let child = Command::new(PW_RECORD)
        .args([
            "-a",
            "--target",
            "0",
            "--properties",
            "node.autoconnect=false node.name=minifuse-control-meter",
            "--rate",
            "48000",
            "--channels",
            &channels.to_string(),
            "--channel-map",
            "AUX0,AUX1,AUX2,AUX3",
            "--format",
            "f32",
            "--latency",
            "20ms",
            "-",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(err) => {
            if let Ok(mut levels) = levels.lock() {
                levels.error = err.to_string();
            }
            return;
        }
    };
    if let Ok(mut slot) = pid.lock() {
        *slot = Some(child.id());
    }
    for _ in 0..15 {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if pin_meter_links(&target) {
            break;
        }
        thread::sleep(Duration::from_millis(40));
    }
    let frame = channels * 4;
    let mut stdout = child.stdout.take().unwrap();
    let mut buf = vec![0u8; frame * 256];
    let mut display = [0f32; 4];
    let mut last = Instant::now();
    let mut last_pin = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let Ok(n) = stdout.read(&mut buf) else { break };
        if n == 0 {
            if let Ok(mut levels) = levels.lock() {
                levels.error = "The meter stream closed.".into();
            }
            break;
        }
        let usable = n - (n % frame);
        let mut chunk = [0f32; 4];
        fill_f32(&buf[..usable], channels, &mut chunk);
        let now = Instant::now();
        let dt = (now - last).as_secs_f32().clamp(0.0, 0.1);
        last = now;
        // About a third of a second to fall, so the bar shows the envelope
        // instead of every cycle of the waveform.
        let release = (-dt / 0.35).exp();
        for ch in 0..channels {
            if chunk[ch] >= display[ch] {
                display[ch] = chunk[ch];
            } else {
                display[ch] *= release;
            }
        }
        if let Ok(mut levels) = levels.lock() {
            levels.peaks = display;
            levels.error.clear();
        }
        if last_pin.elapsed() >= Duration::from_secs(1) {
            pin_meter_links(&target);
            last_pin = Instant::now();
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn fill_f32(buf: &[u8], channels: usize, chunk: &mut [f32; 4]) {
    for (index, sample) in buf.chunks_exact(4).enumerate() {
        let value = f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]);
        let mag = value.abs();
        let ch = index % channels;
        if mag > chunk[ch] {
            chunk[ch] = mag;
        }
    }
}

pub enum AudioEv {
    Note(String),
    Mixes { running: bool, detail: String },
}

enum Job {
    Start { capture: Option<String>, playback_hw: Option<String>, playback_channels: usize, sends: Vec<SendSpec> },
    Volume { media: String, left: f32, right: f32 },
    Quantum(u32),
    Rate { rate: u32, capture: Option<String>, playback: Option<String> },
    Profile { card: String, profile: String },
    Stop,
    Shutdown,
}

pub struct AudioCtl {
    tx: Sender<Job>,
    rx: Receiver<AudioEv>,
    thread: Option<JoinHandle<()>>,
}

impl AudioCtl {
    pub fn new() -> Self {
        let (tx, job_rx) = mpsc::channel();
        let (ev_tx, rx) = mpsc::channel();
        let thread = thread::spawn(move || audio_thread(job_rx, ev_tx));
        Self { tx, rx, thread: Some(thread) }
    }

    pub fn poll(&self) -> Vec<AudioEv> {
        let mut events = Vec::new();
        while let Ok(event) = self.rx.try_recv() {
            events.push(event);
        }
        events
    }

    pub fn start_mixes(&self, capture: Option<String>, playback_hw: Option<String>, playback_channels: usize, sends: Vec<SendSpec>) {
        let _ = self.tx.send(Job::Start { capture, playback_hw, playback_channels, sends });
    }

    pub fn stop_mixes(&self) {
        let _ = self.tx.send(Job::Stop);
    }

    pub fn volume(&self, media: String, left: f32, right: f32) {
        let _ = self.tx.send(Job::Volume { media, left, right });
    }

    pub fn quantum(&self, samples: u32) {
        let _ = self.tx.send(Job::Quantum(samples));
    }

    pub fn rate(&self, rate: u32, capture: Option<String>, playback: Option<String>) {
        let _ = self.tx.send(Job::Rate { rate, capture, playback });
    }

    pub fn profile(&self, card: String, profile: String) {
        let _ = self.tx.send(Job::Profile { card, profile });
    }

}

impl Drop for AudioCtl {
    fn drop(&mut self) {
        let _ = self.tx.send(Job::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn audio_thread(rx: Receiver<Job>, tx: Sender<AudioEv>) {
    let saved_sink = pactl_default("sink");
    let saved_source = pactl_default("source");
    park_defaults(&saved_sink, &saved_source);
    let _ = unload_orphans();
    while let Ok(job) = rx.recv() {
        match job {
            Job::Shutdown => {
                clear_peak_taps();
                park_defaults(&saved_sink, &saved_source);
                let _ = unload_orphans();
                break;
            }
            Job::Stop => {
                park_defaults(&saved_sink, &saved_source);
                let result = unload_orphans();
                let _ = tx.send(AudioEv::Mixes {
                    running: false,
                    detail: result.err().unwrap_or_else(|| "Extra outputs removed. The MiniFuse microphone stays.".into()),
                });
            }
            Job::Quantum(samples) => {
                let detail = set_quantum(samples);
                let _ = tx.send(AudioEv::Note(detail));
            }
            Job::Rate { rate, capture, playback } => {
                let detail = set_device_rate(capture.as_deref(), playback.as_deref(), rate);
                park_defaults(&saved_sink, &saved_source);
                let _ = tx.send(AudioEv::Note(detail));
            }
            Job::Profile { card, profile } => {
                if let Err(err) = run(&[PACTL, "set-card-profile", &card, &profile]) {
                    let _ = tx.send(AudioEv::Note(err));
                }
                restore_os_defaults(&saved_sink, &saved_source);
            }
            Job::Volume { media, left, right } => {
                if let Err(err) = set_send(&media, left, right) {
                    let _ = tx.send(AudioEv::Note(err));
                }
            }
            Job::Start { capture, playback_hw, playback_channels, sends } => {
                match start_mixes(capture.as_deref(), playback_hw.as_deref(), playback_channels, &sends) {
                    Ok(detail) => {
                        park_defaults(&saved_sink, &saved_source);
                        let _ = tx.send(AudioEv::Mixes { running: true, detail });
                    }
                    Err(err) => {
                        park_defaults(&saved_sink, &saved_source);
                        let _ = unload_orphans();
                        let _ = tx.send(AudioEv::Mixes { running: false, detail: err });
                    }
                }
            }
        }
    }
}

fn start_mixes(capture: Option<&str>, playback_hw: Option<&str>, playback_channels: usize, sends: &[SendSpec]) -> Result<String, String> {
    unload_orphans()?;
    load_module(&[
        "module-null-sink",
        "sink_name=mfcc_playback",
        "channels=2",
        "channel_map=front-left,front-right",
        "sink_properties=device.description=MiniFuse Playback",
    ])?;
    for (sink, title) in [
        ("mfcc_mon", "MiniFuse Monitor"),
        ("mfcc_a", "MiniFuse Loopback 3/4"),
        ("mfcc_b", "MiniFuse Loopback 5/6"),
    ] {
        load_module(&[
            "module-null-sink",
            &format!("sink_name={sink}"),
            "channels=2",
            "channel_map=front-left,front-right",
            &format!("sink_properties=device.description={title}"),
        ])?;
    }
    let playback_monitor = "mfcc_playback.monitor";
    for send in sends {
        if matches!(send.kind, SendKind::Inputs) && capture.is_none() {
            continue;
        }
        let source = match send.kind {
            SendKind::Inputs => capture.unwrap_or(""),
            SendKind::Playback => playback_monitor,
        };
        let sink = sink_for_media(&send.media)?;
        let map = if send.media.contains("virt34") {
            "aux2,aux3"
        } else {
            match send.kind {
                SendKind::Inputs => "aux0,aux1",
                SendKind::Playback => "front-left,front-right",
            }
        };
        let loaded = load_module(&[
            "module-loopback",
            &format!("source={source}"),
            &format!("sink={sink}"),
            &format!("sink_input_properties=media.name={}", send.media),
            "latency_msec=20",
            "channels=2",
            &format!("channel_map={map}"),
        ]);
        if let Err(err) = loaded {
            if matches!(send.kind, SendKind::Inputs) {
                return Err(err);
            }
            return Err(err);
        }
    }
    thread::sleep(Duration::from_millis(180));
    for send in sends {
        let _ = set_send(&send.media, send.left, send.right);
    }
    let mut notes = vec!["Mixes are live. Play computer audio into MiniFuse Playback.".to_string()];
    if capture.is_none() {
        notes.push("Hardware inputs are not in PipeWire yet.".into());
    }
    notes.push(link_hardware(playback_hw, playback_channels));
    Ok(notes.join(" "))
}

fn sink_for_media(media: &str) -> Result<&'static str, String> {
    if media.starts_with("MF_mon_") {
        Ok("mfcc_mon")
    } else if media.starts_with("MF_a_") {
        Ok("mfcc_a")
    } else if media.starts_with("MF_b_") {
        Ok("mfcc_b")
    } else {
        Err(format!("Unknown mix send {media}."))
    }
}

fn link_hardware(playback_hw: Option<&str>, channels: usize) -> String {
    let Some(hw) = playback_hw else {
        return "Hardware playback is not in PipeWire, so the monitor mix stays on MiniFuse Monitor.".into();
    };
    if channels < 2 {
        return "The MiniFuse playback device has no stereo ports yet.".into();
    }
    let outputs = run(&[PW_LINK, "-o"]).unwrap_or_default();
    let inputs = run(&[PW_LINK, "-i"]).unwrap_or_default();
    let outs: Vec<&str> = outputs.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let ins: Vec<&str> = inputs.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let mon_l = find_port(&outs, &["mfcc_mon"], &["monitor_FL", "output_FL", "playback_FL"]);
    let mon_r = find_port(&outs, &["mfcc_mon"], &["monitor_FR", "output_FR", "playback_FR"]);
    let hw_ports: Vec<&str> = ins.iter().copied().filter(|p| p.contains(hw) || (p.to_ascii_lowercase().contains("minifuse") && p.contains("playback_"))).collect();
    let hw_l = pick_port(&hw_ports, &["playback_AUX0", "playback_FL"]);
    let hw_r = pick_port(&hw_ports, &["playback_AUX1", "playback_FR"]);
    let mut linked = 0;
    if let (Some(a), Some(b)) = (mon_l, hw_l) {
        if run(&[PW_LINK, a, b]).is_ok() { linked += 1; }
    }
    if let (Some(a), Some(b)) = (mon_r, hw_r) {
        if run(&[PW_LINK, a, b]).is_ok() { linked += 1; }
    }
    if channels >= 4 {
        let a_l = find_port(&outs, &["mfcc_a"], &["monitor_FL", "output_FL"]);
        let a_r = find_port(&outs, &["mfcc_a"], &["monitor_FR", "output_FR"]);
        let hw3 = pick_port(&hw_ports, &["playback_AUX2", "playback_FC", "playback_RL"]);
        let hw4 = pick_port(&hw_ports, &["playback_AUX3", "playback_LFE", "playback_RR"]);
        if let (Some(a), Some(b)) = (a_l, hw3) {
            if run(&[PW_LINK, a, b]).is_ok() { linked += 1; }
        }
        if let (Some(a), Some(b)) = (a_r, hw4) {
            if run(&[PW_LINK, a, b]).is_ok() { linked += 1; }
        }
    }
    if linked == 0 {
        "Could not link mixes into the MiniFuse playback ports. The mix sinks are still recordable.".into()
    } else {
        format!("Linked {linked} mix ports into the MiniFuse.")
    }
}

fn pick_port<'a>(ports: &[&'a str], keys: &[&str]) -> Option<&'a str> {
    ports.iter().copied().find(|port| keys.iter().any(|key| port.contains(key)))
}

fn find_port<'a>(ports: &[&'a str], names: &[&str], suffixes: &[&str]) -> Option<&'a str> {
    ports.iter().copied().find(|port| {
        names.iter().any(|name| port.contains(name)) && suffixes.iter().any(|suffix| port.contains(suffix))
    })
}

fn set_send(media: &str, left: f32, right: f32) -> Result<(), String> {
    let left = format!("{:.1}%", (left.clamp(0.0, 1.5) * 100.0));
    let right = format!("{:.1}%", (right.clamp(0.0, 1.5) * 100.0));
    for _ in 0..12 {
        let inputs = pactl_json("sink-inputs").unwrap_or_default();
        let mut found = false;
        for item in inputs {
            let name = item.pointer("/properties/media.name").and_then(Value::as_str);
            if name != Some(media) {
                continue;
            }
            found = true;
            let Some(index) = item.get("index").and_then(Value::as_u64) else { continue };
            run(&[PACTL, "set-sink-input-volume", &index.to_string(), &left, &right])?;
        }
        if found {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(40));
    }
    Err(format!("Mix send {media} is not running."))
}

fn set_device_rate(capture: Option<&str>, playback: Option<&str>, rate: u32) -> String {
    let mut ids = Vec::new();
    if let Some(name) = capture {
        ids.extend(capture_node_ids(Some(name)));
    }
    if let Some(name) = playback {
        ids.extend(capture_node_ids(Some(name)));
    }
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return "MiniFuse is not open as an audio device.".into();
    }
    let allowed = format!("[ {rate} ]");
    let param = serde_json::json!({
        "params": ["audio.rate", rate, "audio.allowed-rates", allowed]
    }).to_string();
    let changed = ids.into_iter().filter(|id| set_node_props(*id, &param)).count();
    if changed == 0 {
        "Could not change the sample rate.".into()
    } else {
        format!("Sample rate is {rate} Hz.")
    }
}

fn set_node_props(node: u32, param: &str) -> bool {
    Command::new(PW_CLI)
        .args(["s", &node.to_string(), "Props", param])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn set_quantum(samples: u32) -> String {
    match run(&[PW_META, "-n", "settings", "0", "clock.force-quantum", &samples.to_string()]) {
        Ok(_) if samples == 0 => "Buffer size is automatic.".into(),
        Ok(_) => format!("Buffer size is {samples} samples."),
        Err(_) => "Could not change the buffer size.".into(),
    }
}

fn pactl_default(kind: &str) -> String {
    run(&[PACTL, &format!("get-default-{kind}")]).unwrap_or_default().trim().to_string()
}

fn park_defaults(fallback_sink: &str, fallback_source: &str) {
    let sink = pactl_default("sink");
    if sink.contains("mfcc_") && !fallback_sink.is_empty() && !fallback_sink.contains("mfcc_") {
        let _ = run(&[PACTL, "set-default-sink", fallback_sink]);
    }
    let source = pactl_default("source");
    if source.contains("mfcc_") {
        let hardware = hardware_input();
        let target = if !hardware.is_empty() {
            hardware
        } else if !fallback_source.contains("mfcc_") {
            fallback_source.to_string()
        } else {
            String::new()
        };
        if !target.is_empty() {
            let _ = run(&[PACTL, "set-default-source", &target]);
        }
    }
}

fn hardware_input() -> String {
    run(&[PACTL, "list", "short", "sources"])
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.split_whitespace().nth(1))
        .find(|name| {
            let name = name.to_ascii_lowercase();
            (name.contains("minifuse") || name.contains("arturia"))
                && name.contains("input")
                && !name.contains("mfcc_")
                && !name.ends_with(".monitor")
        })
        .unwrap_or("")
        .to_string()
}

fn restore_os_defaults(sink: &str, source: &str) {
    restore_one("sink", sink);
    restore_one("source", source);
}

fn restore_one(kind: &str, saved: &str) {
    if saved.is_empty() {
        return;
    }
    let current = pactl_default(kind);
    if current == saved || current.is_empty() {
        return;
    }
    let stolen = if kind == "source" {
        current.contains("mfcc_")
    } else {
        current.contains("mfcc_")
            || (current.to_ascii_lowercase().contains("minifuse") && !saved.to_ascii_lowercase().contains("minifuse"))
    };
    if stolen {
        let _ = run(&[PACTL, &format!("set-default-{kind}"), saved]);
    }
}

fn load_module(args: &[&str]) -> Result<u32, String> {
    let mut cmd = vec![PACTL, "load-module"];
    cmd.extend_from_slice(args);
    let text = run(&cmd)?;
    text.trim().parse::<u32>().map_err(|_| format!("Unexpected pactl reply: {text}"))
}

fn unload_orphans() -> Result<(), String> {
    let text = run(&[PACTL, "list", "short", "modules"]).unwrap_or_default();
    let mut ids: Vec<u32> = Vec::new();
    for line in text.lines() {
        if !(line.contains("mfcc_") || line.contains("MF_mon_") || line.contains("MF_a_") || line.contains("MF_b_") || line.contains("MF_inputs_") || line.contains("MF_playback_")) {
            continue;
        }
        if let Some(id) = line.split_whitespace().next().and_then(|s| s.parse().ok()) {
            ids.push(id);
        }
    }
    ids.sort_unstable();
    ids.dedup();
    ids.reverse();
    for id in ids {
        let _ = run(&[PACTL, "unload-module", &id.to_string()]);
    }
    Ok(())
}

fn pactl_json(kind: &str) -> Result<Vec<Value>, String> {
    let text = run(&[PACTL, "-f", "json", "list", kind])?;
    let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    Ok(value.as_array().cloned().unwrap_or_default())
}

fn run(args: &[&str]) -> Result<String, String> {
    let output = Command::new(args[0]).args(&args[1..]).output().map_err(|e| format!("{}: {e}", args[0]))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if stderr.is_empty() { format!("{} failed", args[0]) } else { stderr })
    }
}
