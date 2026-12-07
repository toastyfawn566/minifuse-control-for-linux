mod audio;
mod i18n;
mod midi;
mod usb;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use serde::{Deserialize, Serialize};

use audio::{AudioCtl, AudioEv, Levels, SendKind, SendSpec};
use midi::Engine;

const SAND: egui::Color32 = egui::Color32::from_rgb(230, 214, 186);
const SAND_DIM: egui::Color32 = egui::Color32::from_rgb(176, 156, 124);
const INK: egui::Color32 = egui::Color32::from_rgb(20, 20, 20);
const TEXT: egui::Color32 = egui::Color32::from_rgb(230, 230, 230);
const MUTED: egui::Color32 = egui::Color32::from_rgb(150, 150, 150);
const GREEN: egui::Color32 = egui::Color32::from_rgb(54, 204, 96);
const AMBER: egui::Color32 = egui::Color32::from_rgb(224, 164, 72);
const ORANGE: egui::Color32 = egui::Color32::from_rgb(242, 154, 46);
const RED: egui::Color32 = egui::Color32::from_rgb(196, 48, 42);
const CYAN: egui::Color32 = egui::Color32::from_rgb(0, 206, 224);
const APP_BG: egui::Color32 = egui::Color32::from_rgb(22, 22, 22);
const PANEL: egui::Color32 = egui::Color32::from_rgb(36, 36, 36);
const TRACK: egui::Color32 = egui::Color32::from_rgb(12, 12, 12);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Inputs,
    Outputs,
    Midi,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GearTab {
    Preferences,
    Firmware,
    Buffer,
}

#[derive(Clone)]
struct Strip {
    id: String,
    name: String,
    kind: SendKind,
    pan: f32,
    db: f32,
    mute: bool,
}

#[derive(Clone)]
struct Mix {
    key: &'static str,
    title: &'static str,
    strips: Vec<Strip>,
    master_db: f32,
    master_mute: bool,
    link_inputs: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct StripSave {
    name: String,
    pan: f32,
    db: f32,
    mute: bool,
}

fn default_red_db() -> f32 {
    -1.0
}

fn default_profile_name() -> String {
    "Default".into()
}

fn default_ui_scale() -> f32 {
    1.0
}

fn default_lang() -> String {
    "en".into()
}

fn bind_inputs() -> String {
    "1".into()
}

fn bind_outputs() -> String {
    "2".into()
}

fn bind_midi() -> String {
    "3".into()
}

fn bind_close() -> String {
    "Escape".into()
}

fn bind_label(token: &str) -> String {
    match token {
        "" => "—".into(),
        "Escape" => "Esc".into(),
        other => other.to_string(),
    }
}

fn bind_pressed(ctx: &egui::Context, token: &str) -> bool {
    egui::Key::from_name(token).is_some_and(|key| ctx.input(|input| input.key_pressed(key)))
}

#[derive(Clone, Serialize, Deserialize)]
struct Binds {
    #[serde(default = "bind_inputs")]
    inputs: String,
    #[serde(default = "bind_outputs")]
    outputs: String,
    #[serde(default = "bind_midi")]
    midi: String,
    #[serde(default = "bind_close")]
    close: String,
}

impl Default for Binds {
    fn default() -> Self {
        Self {
            inputs: bind_inputs(),
            outputs: bind_outputs(),
            midi: bind_midi(),
            close: bind_close(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BindId {
    Inputs,
    Outputs,
    Midi,
    Close,
}

#[derive(Clone, Copy, Default)]
struct PopupSet {
    menu: bool,
    resize: bool,
    gear: bool,
    preset: bool,
    save_as: bool,
    language: bool,
    manual: bool,
    about: bool,
    shortcuts: bool,
    updates: bool,
    phantom: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedStrip {
    id: String,
    name: String,
    pan: f32,
    db: f32,
    mute: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedMix {
    key: String,
    master_db: f32,
    master_mute: bool,
    #[serde(default)]
    link_inputs: bool,
    strips: Vec<SavedStrip>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedProfile {
    mixes: Vec<SavedMix>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Config {
    orange_db: f32,
    #[serde(default = "default_red_db")]
    red_db: f32,
    clip_hold: String,
    peak_hold: bool,
    arm_phantom: bool,
    strips: BTreeMap<String, StripSave>,
    #[serde(default)]
    profiles: BTreeMap<String, SavedProfile>,
    #[serde(default = "default_profile_name")]
    active_profile: String,
    #[serde(default = "default_lang")]
    language: String,
    #[serde(default = "default_ui_scale")]
    ui_scale: f32,
    #[serde(default)]
    binds: Binds,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            orange_db: -6.0,
            red_db: -1.0,
            clip_hold: "inf".into(),
            peak_hold: true,
            arm_phantom: false,
            strips: BTreeMap::new(),
            profiles: BTreeMap::new(),
            active_profile: default_profile_name(),
            language: default_lang(),
            ui_scale: default_ui_scale(),
            binds: Binds::default(),
        }
    }
}

enum UsbCmd {
    Refresh,
    Set { selector: u8, channel: u8, on: bool, label: String },
}

enum UsbEv {
    Snapshot(usb::Snapshot),
    State(usb::Features),
    Note(String),
    Err(String),
}

struct Edit {
    changed: bool,
    commit: bool,
}

fn main() -> eframe::Result<()> {
    if std::env::args().any(|arg| arg == "--install-helper") {
        install_helper();
    }
    if std::env::args().any(|arg| arg == "--smoke") {
        match smoke() {
            Ok(text) => {
                println!("{text}");
                return Ok(());
            }
            Err(err) => {
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
    }
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1320.0, 780.0])
        .with_min_inner_size([1100.0, 680.0])
        .with_title("MiniFuse Control Center");
    if std::env::var_os("MFCC_ONTOP").is_some() {
        viewport = viewport.with_always_on_top();
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        "MiniFuse Control",
        options,
        Box::new(|cc| Ok(Box::new(MfApp::new(cc)))),
    )
}

fn smoke() -> Result<String, String> {
    let snap = usb::set_feature(0, 0, false)?;
    if snap.features.inst[0] != Some(false) {
        return Err("Input 1 Inst did not read back off.".into());
    }
    if snap.device.card_index.is_none() || !snap.driver_bound {
        return Err("The MiniFuse sound card did not come back after the USB control.".into());
    }
    let midi_live = Engine::input_ports().iter().any(|name| name.contains("MiniFuse"));
    let graph = audio::discover(None, None);
    Ok(format!(
        "SMOKE {} firmware {} usb {} card {:?} driver bound playback_pcm {} midi {} pipewire_in {} pipewire_out {}",
        snap.device.product_name,
        snap.device.firmware(),
        snap.device.usb_id(),
        snap.device.card_index,
        snap.playback_pcm,
        midi_live,
        graph.capture.as_deref().unwrap_or("none"),
        graph.playback.as_deref().unwrap_or("none"),
    ))
}

struct MfApp {
    page: Page,
    gear: bool,
    gear_tab: GearTab,
    menu: bool,
    about: bool,
    shortcuts: bool,
    manual: bool,
    resize_open: bool,
    language_open: bool,
    updates_open: bool,
    helper_note: Arc<Mutex<String>>,
    helper_busy: Arc<AtomicBool>,
    phantom_prompt: bool,
    preset_open: bool,
    save_as_open: bool,
    save_as_name: String,
    profile_dirty: bool,
    popup_before: PopupSet,
    rebind: Option<BindId>,
    scale_resize_pending: bool,
    device: Option<usb::DeviceInfo>,
    feature_dev: Option<String>,
    features: usb::Features,
    playback_pcm: bool,
    driver_bound: bool,
    status: String,
    usb_tx: Sender<UsbCmd>,
    usb_rx: Receiver<UsbEv>,
    audio: AudioCtl,
    graph: audio::Graph,
    meter: Option<audio::Meter>,
    meter_key: String,
    hold_meter: bool,
    quiet_until: Instant,
    fault_since: Option<Instant>,
    levels: Arc<Mutex<Levels>>,
    mixes_on: bool,
    mixes_stopped: bool,
    mix_key: String,
    mix_index: usize,
    mixes: Vec<Mix>,
    prefs: Config,
    midi: Engine,
    inputs: Vec<String>,
    outputs: Vec<String>,
    midi_in: String,
    midi_out: String,
    channel: u8,
    cc: u8,
    cc_value: u8,
    program: u8,
    bend: f32,
    sysex: String,
    thru: bool,
    clock: bool,
    bpm: f32,
    held: Vec<u8>,
    log: Vec<String>,
    peaks: [f32; 4],
    holds: [f32; 4],
    clips: [Option<Instant>; 4],
    meter_error: String,
    opened: Instant,
    last_graph: Instant,
    last_ports: Instant,
    profile_card: String,
    usb_ready: bool,
    exit_after: Option<Duration>,
    last_state: Instant,
}

impl MfApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_theme(&cc.egui_ctx);
        install_desktop();
        let (usb_tx, usb_rx) = spawn_usb();
        let mut prefs = load_config();
        prefs.ui_scale = prefs.ui_scale.clamp(0.75, 1.75);
        cc.egui_ctx.set_zoom_factor(prefs.ui_scale);
        let mut app = Self {
            page: match std::env::var("MFCC_PAGE").as_deref() {
                Ok("outputs") => Page::Outputs,
                Ok("midi") => Page::Midi,
                _ => Page::Inputs,
            },
            gear: false,
            gear_tab: GearTab::Preferences,
            menu: false,
            about: false,
            shortcuts: false,
            manual: false,
            resize_open: false,
            language_open: false,
            updates_open: false,
            helper_note: Arc::new(Mutex::new(String::new())),
            helper_busy: Arc::new(AtomicBool::new(false)),
            phantom_prompt: false,
            preset_open: false,
            save_as_open: false,
            save_as_name: "My mix".into(),
            profile_dirty: false,
            popup_before: PopupSet::default(),
            rebind: None,
            scale_resize_pending: (prefs.ui_scale - 1.0).abs() > 0.02,
            device: None,
            feature_dev: None,
            features: usb::Features::default(),
            playback_pcm: false,
            driver_bound: false,
            status: "Looking for a MiniFuse.".into(),
            usb_tx,
            usb_rx,
            audio: AudioCtl::new(),
            graph: audio::Graph::default(),
            meter: None,
            meter_key: String::new(),
            hold_meter: false,
            quiet_until: Instant::now(),
            fault_since: None,
            levels: Arc::new(Mutex::new(Levels { peaks: [0.0; 4], error: String::new() })),
            mixes_on: false,
            mixes_stopped: false,
            mix_key: String::new(),
            mix_index: 0,
            mixes: default_mixes(),
            prefs,
            midi: Engine::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            midi_in: String::new(),
            midi_out: String::new(),
            channel: 0,
            cc: 7,
            cc_value: 100,
            program: 0,
            bend: 0.0,
            sysex: "F0 7E 7F 06 01 F7".into(),
            thru: false,
            clock: false,
            bpm: 120.0,
            held: Vec::new(),
            log: Vec::new(),
            peaks: [0.0; 4],
            holds: [0.0; 4],
            clips: [None; 4],
            meter_error: String::new(),
            opened: Instant::now(),
            last_graph: Instant::now() - Duration::from_secs(10),
            last_ports: Instant::now() - Duration::from_secs(10),
            profile_card: String::new(),
            usb_ready: false,
            exit_after: std::env::var("MFCC_EXIT_MS").ok().and_then(|v| v.parse().ok()).map(Duration::from_millis),
            last_state: Instant::now(),
        };
        app.restore_strips();
        app.inputs = Engine::input_ports();
        app.outputs = Engine::output_ports();
        app
    }

    fn restore_strips(&mut self) {
        if self.prefs.profiles.is_empty() && !self.prefs.strips.is_empty() {
            self.migrate_legacy_strips();
            let name = self.prefs.active_profile.clone();
            self.prefs.profiles.insert(name, self.snapshot_profile());
        }
        if let Some(saved) = self.prefs.profiles.get(&self.prefs.active_profile).cloned() {
            self.apply_profile(&saved);
        }
    }

    fn migrate_legacy_strips(&mut self) {
        for mix in &mut self.mixes {
            if let Some(saved) = self.prefs.strips.get(&format!("{}/inputs", mix.key)) {
                for id in ["in1", "in2"] {
                    if let Some(strip) = mix.strips.iter_mut().find(|strip| strip.id == id) {
                        strip.db = saved.db;
                        strip.mute = saved.mute;
                        if id == "in1" {
                            strip.pan = saved.pan;
                        }
                    }
                }
            }
            if let Some(saved) = self.prefs.strips.get(&format!("{}/playback", mix.key)) {
                if let Some(strip) = mix.strips.iter_mut().find(|strip| strip.id == "main") {
                    strip.db = saved.db;
                    strip.pan = saved.pan;
                    strip.mute = saved.mute;
                    if saved.name != "Playback" && saved.name != "Main 1/2" {
                        strip.name = saved.name.clone();
                    }
                }
            }
        }
    }

    fn remember_strips(&mut self) {
        let name = self.prefs.active_profile.clone();
        let snap = self.snapshot_profile();
        self.prefs.profiles.insert(name, snap);
        self.prefs.strips.clear();
        for mix in &self.mixes {
            for strip in &mix.strips {
                self.prefs.strips.insert(
                    format!("{}/{}", mix.key, strip.id),
                    StripSave { name: strip.name.clone(), pan: strip.pan, db: strip.db, mute: strip.mute },
                );
            }
        }
    }

    fn snapshot_profile(&self) -> SavedProfile {
        SavedProfile {
            mixes: self.mixes.iter().map(|mix| SavedMix {
                key: mix.key.to_string(),
                master_db: mix.master_db,
                master_mute: mix.master_mute,
                link_inputs: mix.link_inputs,
                strips: mix.strips.iter().map(|strip| SavedStrip {
                    id: strip.id.clone(),
                    name: strip.name.clone(),
                    pan: strip.pan,
                    db: strip.db,
                    mute: strip.mute,
                }).collect(),
            }).collect(),
        }
    }

    fn apply_profile(&mut self, saved: &SavedProfile) {
        for mix in &mut self.mixes {
            let Some(src) = saved.mixes.iter().find(|item| item.key == mix.key) else { continue };
            mix.master_db = src.master_db;
            mix.master_mute = src.master_mute;
            mix.link_inputs = src.link_inputs;
            let mut strips = Vec::new();
            for item in &src.strips {
                if let Some(kind) = kind_for(&item.id) {
                    strips.push(Strip {
                        id: item.id.clone(),
                        name: item.name.clone(),
                        kind,
                        pan: item.pan,
                        db: item.db,
                        mute: item.mute,
                    });
                }
            }
            let ok = ["in1", "in2", "main"].iter().all(|id| strips.iter().any(|strip| strip.id == *id));
            if ok {
                mix.strips = strips;
            }
        }
    }

    fn store_active_profile(&mut self) {
        let name = self.prefs.active_profile.clone();
        let snap = self.snapshot_profile();
        self.prefs.profiles.insert(name, snap);
        self.profile_dirty = false;
        self.persist();
    }

    fn load_profile(&mut self, name: &str) {
        if name != self.prefs.active_profile {
            self.remember_strips();
        }
        if let Some(saved) = self.prefs.profiles.get(name).cloned() {
            self.prefs.active_profile = name.to_string();
            self.apply_profile(&saved);
            self.profile_dirty = false;
            if self.mixes_on {
                self.launch_mixes();
            }
            self.persist();
        }
    }

    fn save_as_profile(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.prefs.active_profile = name.to_string();
        self.store_active_profile();
    }

    fn delete_profile(&mut self, name: &str) {
        if self.prefs.profiles.len() <= 1 && self.prefs.active_profile == name {
            return;
        }
        let deleting_active = self.prefs.active_profile == name;
        self.prefs.profiles.remove(name);
        if deleting_active {
            if let Some(other) = self.prefs.profiles.keys().next().cloned() {
                if let Some(saved) = self.prefs.profiles.get(&other).cloned() {
                    self.prefs.active_profile = other;
                    self.apply_profile(&saved);
                    self.profile_dirty = false;
                    if self.mixes_on {
                        self.launch_mixes();
                    }
                }
            }
        }
        self.persist();
    }

    fn pump(&mut self, ctx: &egui::Context) {
        let mut note = None;
        let mut usb_event = false;
        while let Ok(event) = self.usb_rx.try_recv() {
            match event {
                UsbEv::State(features) => {
                    if !self.hold_meter && Instant::now() >= self.quiet_until {
                        self.features = features;
                    }
                }
                UsbEv::Snapshot(snap) => {
                    usb_event = true;
                    let ready = format!("{} ready, firmware {}.", snap.device.model.name, snap.device.firmware());
                    self.device = Some(snap.device);
                    self.features = snap.features;
                    self.playback_pcm = snap.playback_pcm;
                    self.driver_bound = snap.driver_bound;
                    self.usb_ready = true;
                    if self.status.starts_with("Looking") {
                        self.status = ready;
                    }
                }
                UsbEv::Note(text) => {
                    usb_event = true;
                    note = Some(text);
                }
                UsbEv::Err(text) => {
                    usb_event = true;
                    self.status = text;
                }
            }
        }
        if let Some(text) = note {
            self.status = text;
        }
        if usb_event {
            self.hold_meter = false;
            self.quiet_until = Instant::now() + Duration::from_millis(600);
            self.ensure_meter();
            self.last_ports = Instant::now() - Duration::from_secs(1);
        }
        self.note_faults();
        for event in self.audio.poll() {
            match event {
                AudioEv::Note(text) => self.status = text,
                AudioEv::Mixes { running, detail } => {
                    self.mixes_on = running;
                    self.status = detail;
                }
            }
        }
        if self.last_graph.elapsed() > Duration::from_secs(1) {
            self.last_graph = Instant::now();
            self.graph = audio::discover(self.graph.capture.as_deref(), self.graph.playback.as_deref());
            let found = usb::list_devices().into_iter().find(|device| !device.model.installer);
            if let Some(fresh) = found {
                self.playback_pcm = usb::playback_present(fresh.card_index);
                self.driver_bound = usb::driver_bound(&fresh);
                if self.driver_bound {
                    self.usb_ready = true;
                    if self.status.starts_with("Looking") {
                        self.status = format!("{} ready, firmware {}.", fresh.model.name, fresh.firmware());
                    }
                    if self.feature_dev.as_deref() != Some(fresh.sysfs.as_str()) && !self.hold_meter {
                        self.feature_dev = Some(fresh.sysfs.clone());
                        let _ = self.usb_tx.send(UsbCmd::Refresh);
                    }
                }
                self.device = Some(fresh);
            } else {
                self.feature_dev = None;
            }
            self.ensure_profile();
            self.ensure_meter();
        }
        if self.usb_ready && self.driver_bound && self.last_ports.elapsed() > Duration::from_secs(2) {
            self.last_ports = Instant::now();
            self.inputs = Engine::input_ports();
            self.outputs = Engine::output_ports();
            if self.usb_ready && self.driver_bound {
                if let Some(name) = self.inputs.iter().find(|n| n.contains("MiniFuse")).cloned() {
                    if self.midi_in != name || !midi::input_connected() {
                        match self.midi.connect_input(&name) {
                            Ok(()) => self.midi_in = name,
                            Err(err) => {
                                self.midi_in.clear();
                                self.status = err;
                            }
                        }
                    }
                }
                if let Some(name) = self.outputs.iter().find(|n| n.contains("MiniFuse")).cloned() {
                    if self.midi_out != name || !midi::output_connected() {
                        match self.midi.connect_output(&name) {
                            Ok(()) => self.midi_out = name,
                            Err(err) => {
                                self.midi_out.clear();
                                self.status = err;
                            }
                        }
                    }
                }
            }
        }
        self.read_meters();
        for message in self.midi.poll() {
            self.on_midi(&message);
        }
        self.midi.clock_tick(self.bpm);
        self.apply_ui_scale(ctx);
        self.handle_keys(ctx);
        if self.exit_after.is_some_and(|limit| self.opened.elapsed() > limit) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let repaint = if self.clock { Duration::from_millis(12) } else { Duration::from_millis(33) };
        ctx.request_repaint_after(repaint);
        // A fullscreen app leaves this window occluded, and eframe then skips
        // painting. Ask for the frame anyway so meters and status stay current.
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
        self.write_state();
    }

    fn write_state(&mut self) {
        if self.last_state.elapsed() < Duration::from_millis(400) {
            return;
        }
        self.last_state = Instant::now();
        let path = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("minifuse-control.state");
        let text = format!(
            "status={}\ndriver={}\nusb_ready={}\nplayback={}\npw_in={}\nmeter={}\n",
            self.status,
            self.driver_bound,
            self.usb_ready,
            self.playback_pcm,
            self.graph.capture.as_deref().unwrap_or(""),
            self.meter_key,
        );
        let _ = std::fs::write(path, text);
    }

    fn on_midi(&mut self, message: &[u8]) {
        if message.first() != Some(&0xF8) {
            self.push_log(midi::describe(message));
        }
        if self.thru && !self.midi.same_port() && message.first() != Some(&0xF8) && message.first() != Some(&0xFE) {
            if let Err(err) = self.midi.send(message) {
                self.status = err;
            }
        }
        let message = if message.len() >= 4 && message[0] & 0x80 == 0 { &message[1..] } else { message };
        if message.len() >= 3 && message[0] & 0xF0 == 0xB0 {
            let on = message[2] > 0;
            // A CC from the MiniFuse is the unit reporting a button it already changed.
            // Writing that same CC back over USB only stalls the card.
            let echo = self.midi_in.to_ascii_lowercase().contains("minifuse");
            match message[1] {
                102 if echo => self.show_switch(0, 0, on, "Input 1 Inst"),
                103 if echo => self.show_switch(0, 1, on, "Input 2 Inst"),
                105 if echo => self.show_switch(self.device.as_ref().and_then(|d| d.model.direct).unwrap_or(0x05), 0, on, "Direct mono"),
                104 if echo => self.show_switch(self.device.as_ref().and_then(|d| d.model.phantom).unwrap_or(0x04), 0, on, "Phantom"),
                102 => self.request_hw(0, 0, on, "Input 1 Inst"),
                103 => self.request_hw(0, 1, on, "Input 2 Inst"),
                105 => self.request_hw_direct(on),
                104 if self.prefs.arm_phantom => self.request_hw_phantom(on),
                _ => {}
            }
        }
    }

    fn show_switch(&mut self, selector: u8, channel: u8, on: bool, label: &str) {
        self.store_switch(selector, channel, on);
        self.status = format!("{label} is {}.", if on { "on" } else { "off" });
    }

    fn store_switch(&mut self, selector: u8, channel: u8, on: bool) {
        if selector == 0 && channel < 2 {
            self.features.inst[channel as usize] = Some(on);
        } else if self.device.as_ref().and_then(|device| device.model.direct) == Some(selector) {
            self.features.direct = Some(on);
        } else if self.device.as_ref().and_then(|device| device.model.phantom) == Some(selector) {
            self.features.phantom = Some(on);
        }
    }

    fn push_log(&mut self, line: String) {
        self.log.push(line);
        if self.log.len() > 8 {
            self.log.remove(0);
        }
    }

    fn request_hw(&mut self, selector: u8, channel: u8, on: bool, label: &str) {
        let current = if selector == 0 && channel < 2 {
            self.features.inst[channel as usize]
        } else {
            None
        };
        if current == Some(on) {
            return;
        }
        self.store_switch(selector, channel, on);
        self.status = format!("{label} is {}.", if on { "on" } else { "off" });
        self.release_meter_for_switch();
        let _ = self.usb_tx.send(UsbCmd::Set { selector, channel, on, label: label.into() });
    }

    fn release_meter_for_switch(&mut self) {
        if std::path::Path::new("/dev/minifuse_cmd").exists() {
            self.quiet_until = Instant::now() + Duration::from_millis(500);
            return;
        }
        self.hold_meter = true;
        self.quiet_until = Instant::now() + Duration::from_secs(3);
        self.meter = None;
        self.meter_key.clear();
    }

    fn note_faults(&mut self) {
        let installer = self.device.as_ref().is_some_and(|device| device.model.installer);
        let fault = self.device.is_some() && !installer && (!self.playback_pcm || self.graph.capture.is_none());
        let switching = self.hold_meter || Instant::now() < self.quiet_until;
        if fault && !switching {
            let since = *self.fault_since.get_or_insert_with(Instant::now);
            if since.elapsed() > Duration::from_secs(4) {
                self.status = if !self.playback_pcm {
                    "Playback dropped. Unplug the MiniFuse and plug it back in.".into()
                } else {
                    "PipeWire has not opened the MiniFuse yet.".into()
                };
            }
        } else {
            self.fault_since = None;
        }
    }

    fn request_hw_direct(&mut self, on: bool) {
        let Some(selector) = self.device.as_ref().and_then(|d| d.model.direct) else { return };
        if self.features.direct == Some(on) {
            return;
        }
        self.store_switch(selector, 0, on);
        self.status = format!("Direct mono is {}.", if on { "on" } else { "off" });
        self.release_meter_for_switch();
        let _ = self.usb_tx.send(UsbCmd::Set { selector, channel: 0, on, label: "Direct mono".into() });
    }

    fn request_hw_phantom(&mut self, on: bool) {
        let Some(selector) = self.device.as_ref().and_then(|d| d.model.phantom) else { return };
        if self.features.phantom == Some(on) {
            return;
        }
        self.store_switch(selector, 0, on);
        self.status = format!("Phantom is {}.", if on { "on" } else { "off" });
        self.release_meter_for_switch();
        let _ = self.usb_tx.send(UsbCmd::Set { selector, channel: 0, on, label: "Phantom".into() });
    }

    fn ensure_profile(&mut self) {
        let Some(card) = self.graph.card_name.clone() else { return };
        if self.profile_card == card {
            return;
        }
        let profile = self.graph.profile.as_deref().unwrap_or("");
        let has_input = profile == "pro-audio" || profile.contains("input");
        if has_input {
            self.profile_card = card;
            return;
        }
        if self.graph.profiles.iter().any(|name| name == "pro-audio") {
            self.audio.profile(card.clone(), "pro-audio".into());
            self.profile_card = card;
        }
    }

    fn ensure_meter(&mut self) {
        if self.hold_meter || !self.driver_bound {
            return;
        }
        if self.meter.as_ref().is_some_and(|meter| !meter.alive()) {
            self.meter = None;
            self.meter_key.clear();
        }
        let Some(capture) = &self.graph.capture else {
            return;
        };
        // Always four hardware channels, in order: input 1, input 2, loopback 3, loopback 4.
        let target = capture.clone();
        if target == self.meter_key && self.meter.is_some() {
            return;
        }
        self.meter = Some(audio::Meter::start(target.clone(), 4, self.levels.clone()));
        self.meter_key = target;
    }

    fn read_meters(&mut self) {
        if let Ok(levels) = self.levels.lock() {
            self.peaks = levels.peaks;
            self.meter_error = levels.error.clone();
        }
        let now = Instant::now();
        for index in 0..4 {
            if self.peaks[index] > self.holds[index] {
                self.holds[index] = self.peaks[index];
            }
            if self.peaks[index] >= 0.99 {
                self.clips[index] = Some(now);
            }
        }
    }

    fn reset_marks(&mut self) {
        self.holds = [0.0; 4];
        self.clips = [None; 4];
    }

    fn clip_lit(&self, index: usize) -> bool {
        let Some(at) = self.clips[index] else { return false };
        match self.prefs.clip_hold.as_str() {
            "1" => at.elapsed() < Duration::from_secs(1),
            "3" => at.elapsed() < Duration::from_secs(3),
            "5" => at.elapsed() < Duration::from_secs(5),
            _ => true,
        }
    }

    fn t(&self, english: &'static str) -> &'static str {
        i18n::tr(self.lang(), english)
    }

    fn lang(&self) -> i18n::Lang {
        i18n::Lang::from_code(&self.prefs.language)
    }

    fn popup_now(&self) -> PopupSet {
        PopupSet {
            menu: self.menu,
            resize: self.resize_open,
            gear: self.gear,
            preset: self.preset_open,
            save_as: self.save_as_open,
            language: self.language_open,
            manual: self.manual,
            about: self.about,
            shortcuts: self.shortcuts,
            updates: self.updates_open,
            phantom: self.phantom_prompt,
        }
    }

    fn apply_ui_scale(&mut self, ctx: &egui::Context) {
        let scale = self.prefs.ui_scale.clamp(0.75, 1.75);
        self.prefs.ui_scale = scale;
        if (ctx.zoom_factor() - scale).abs() > 0.01 {
            ctx.set_zoom_factor(scale);
            self.scale_resize_pending = true;
        } else if self.scale_resize_pending {
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(1320.0, 780.0)));
            self.scale_resize_pending = false;
        }
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        let pressed = ctx.input(|input| {
            input.events.iter().find_map(|event| match event {
                egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. }
                    if !modifiers.ctrl && !modifiers.command && !modifiers.alt => Some(*key),
                _ => None,
            })
        });
        if let Some(slot) = self.rebind {
            if let Some(key) = pressed {
                if key != egui::Key::Escape {
                    self.assign_bind(slot, key.name());
                    self.persist();
                }
                self.rebind = None;
            }
            return;
        }
        let typing = ctx.egui_wants_keyboard_input();
        if !typing {
            if bind_pressed(ctx, &self.prefs.binds.inputs) {
                self.page = Page::Inputs;
            }
            if bind_pressed(ctx, &self.prefs.binds.outputs) {
                self.page = Page::Outputs;
            }
            if bind_pressed(ctx, &self.prefs.binds.midi) {
                self.page = Page::Midi;
            }
        }
        if bind_pressed(ctx, &self.prefs.binds.close) {
            self.menu = false;
            self.about = false;
            self.shortcuts = false;
            self.manual = false;
            self.resize_open = false;
            self.language_open = false;
            self.updates_open = false;
            self.gear = false;
            self.phantom_prompt = false;
            self.preset_open = false;
            self.save_as_open = false;
            self.rebind = None;
        }
    }

    fn assign_bind(&mut self, slot: BindId, token: &str) {
        let mut binds = self.prefs.binds.clone();
        if binds.inputs == token { binds.inputs.clear(); }
        if binds.outputs == token { binds.outputs.clear(); }
        if binds.midi == token { binds.midi.clear(); }
        if binds.close == token { binds.close.clear(); }
        match slot {
            BindId::Inputs => binds.inputs = token.to_string(),
            BindId::Outputs => binds.outputs = token.to_string(),
            BindId::Midi => binds.midi = token.to_string(),
            BindId::Close => binds.close = token.to_string(),
        }
        self.prefs.binds = binds;
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        self.popup_before = self.popup_now();
        let header = egui::Frame::new()
            .fill(egui::Color32::from_rgb(32, 32, 32))
            .inner_margin(egui::Margin::symmetric(0, 4));
        egui::Panel::top("header").exact_size(66.0).frame(header).show(ui, |ui| self.header(ui));
        egui::Panel::bottom("status").exact_size(22.0).show(ui, |ui| self.footer(ui));
        egui::CentralPanel::default().show(ui, |ui| match self.page {
            Page::Inputs => self.inputs_page(ui),
            Page::Outputs => self.outputs_page(ui),
            Page::Midi => self.midi_page(ui),
        });
        self.overlays(ui.ctx());
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let device = match &self.device {
            Some(device) if device.model.installer => format!("{} - installer", device.model.name.replace(' ', "")),
            Some(device) => format!("{} - {}", device.model.name.replace(' ', ""), device.serial),
            None => self.t("No interface connected").into(),
        };
        let rate = self.graph.device_rate.or(self.graph.rate).map(format_rate).unwrap_or_else(|| "—".into());
        let available = ui.available_rect_before_wrap();
        let rect = egui::Rect::from_min_size(available.min, egui::vec2(available.width().max(900.0), 52.0));
        ui.allocate_rect(rect, egui::Sense::hover());

        let menu_rect = egui::Rect::from_min_size(rect.min + egui::vec2(8.0, 8.0), egui::vec2(36.0, 36.0));
        let menu = ui.scope_builder(egui::UiBuilder::new().max_rect(menu_rect), |ui| icon_button(ui, "menu"));
        if menu.inner.clicked() {
            self.menu = !self.menu;
        }

        let logo_rect = egui::Rect::from_min_size(rect.min + egui::vec2(52.0, 6.0), egui::vec2(158.0, 42.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(logo_rect), |ui| {
            ui.set_clip_rect(logo_rect);
            ui.label(egui::RichText::new("MINIFUSE").size(16.0).strong().color(SAND).extra_letter_spacing(0.7));
            ui.label(egui::RichText::new("CONTROL CENTER").size(9.0).color(SAND).extra_letter_spacing(0.55));
        });

        let name_rect = egui::Rect::from_min_max(egui::pos2(rect.left() + 220.0, rect.top()), egui::pos2(rect.right() - 680.0, rect.bottom()));
        if name_rect.width() > 24.0 {
            ui.scope_builder(egui::UiBuilder::new().max_rect(name_rect), |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(device).size(15.0).color(egui::Color32::from_rgb(220, 220, 220)))
                            .truncate(),
                    );
                });
            });
        }

        let right = egui::Rect::from_min_max(egui::pos2(rect.right() - 668.0, rect.top()), rect.max);
        ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                if icon_button(ui, "gear").clicked() {
                    self.gear = !self.gear;
                }
                ui.add_space(12.0);
                ui.allocate_ui_with_layout(egui::vec2(108.0, 44.0), egui::Layout::top_down(egui::Align::RIGHT), |ui| {
                    ui.label(egui::RichText::new(self.t("Sample Rate")).size(11.0).color(MUTED));
                    ui.label(egui::RichText::new(rate).size(15.0).color(TEXT));
                });
                ui.add_space(12.0);
                if mode_button(ui, self.t("OUTPUTS"), self.page == Page::Outputs).clicked() {
                    self.page = Page::Outputs;
                }
                ui.add_space(6.0);
                if mode_button(ui, self.t("INPUTS"), self.page == Page::Inputs).clicked() {
                    self.page = Page::Inputs;
                }
                ui.add_space(6.0);
                if mode_button(ui, "MIDI", self.page == Page::Midi).clicked() {
                    self.page = Page::Midi;
                }
            });
        });
    }

    fn footer(&mut self, ui: &mut egui::Ui) {
        let line = if !self.meter_error.is_empty() {
            self.meter_error.as_str()
        } else if self.status == "Looking for a MiniFuse." {
            self.t("Looking for a MiniFuse.")
        } else {
            self.status.as_str()
        };
        ui.add_space(1.0);
        ui.label(egui::RichText::new(line).size(12.0).color(MUTED));
    }

    fn inputs_page(&mut self, ui: &mut egui::Ui) {
        self.banners(ui);
        let orange = self.prefs.orange_db;
        let red = self.prefs.red_db;
        let peak_hold = self.prefs.peak_hold;
        let peaks = self.peaks;
        let holds = self.holds;
        let clips = [self.clip_lit(0), self.clip_lit(1), self.clip_lit(2), self.clip_lit(3)];
        let inst = self.features.inst;
        let phantom_on = self.features.phantom.unwrap_or(false);
        let inst_channels = self.device.as_ref().map(|device| device.model.inst_channels).unwrap_or(0);
        let can_phantom = self.device.as_ref().and_then(|device| device.model.phantom).is_some();
        let installer = self.device.as_ref().is_some_and(|device| device.model.installer);
        let width = ui.available_width();
        let height = ui.available_height().max(520.0);
        let col_w = width / 5.0;
        let mut reset = false;
        let mut toggle_inst: Option<u8> = None;
        let mut phantom_click = false;
        let mut columns = [egui::Rect::NOTHING; 5];
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for col in 0..5 {
                let column = ui.allocate_ui_with_layout(
                    egui::vec2(col_w, height),
                    egui::Layout::top_down(egui::Align::Center),
                    |ui| {
                        ui.add_space(18.0);
                        icon_badge(ui, if col < 2 { "mic" } else { "screen" });
                        ui.add_space(6.0);
                        let title = [
                            self.t("Input 1"),
                            self.t("Input 2"),
                            self.t("Virtual 3/4"),
                            self.t("Virtual 5/6"),
                            self.t("Virtual 7/8"),
                        ][col];
                        ui.label(egui::RichText::new(title).size(16.0).strong().color(TEXT));
                        ui.add_space(10.0);
                        let meter_h = (height - 160.0).clamp(280.0, 460.0);
                        let clicked = match col {
                            0 => vu_meters(ui, &[peaks[0]], &[holds[0]], &[clips[0]], orange, red, peak_hold, meter_h),
                            1 => vu_meters(ui, &[peaks[1]], &[holds[1]], &[clips[1]], orange, red, peak_hold, meter_h),
                            2 => vu_meters(ui, &[peaks[2], peaks[3]], &[holds[2], holds[3]], &[clips[2], clips[3]], orange, red, peak_hold, meter_h),
                            _ => vu_meters(ui, &[0.0, 0.0], &[0.0, 0.0], &[false, false], orange, red, peak_hold, meter_h),
                        };
                        if clicked {
                            reset = true;
                        }
                    },
                );
                columns[col] = column.response.rect;
                if col < 4 {
                    let rect = column.response.rect;
                    ui.painter().vline(rect.right(), rect.y_range().shrink(12.0), egui::Stroke::new(1.0, egui::Color32::from_rgb(46, 46, 46)));
                }
            }
        });
        let button_y = columns[0].bottom() + 26.0;
        if hw_at(ui, columns[0].center().x, button_y, "INST", inst[0].unwrap_or(false), !installer && inst_channels > 0) {
            toggle_inst = Some(0);
        }
        if hw_at(ui, columns[0].right(), button_y, "+48V", phantom_on, can_phantom && !installer) {
            phantom_click = true;
        }
        if hw_at(ui, columns[1].center().x, button_y, "INST", inst[1].unwrap_or(false), !installer && inst_channels > 1) {
            toggle_inst = Some(1);
        }
        let direct_on = self.features.direct.unwrap_or(false);
        let can_direct = !installer && self.device.as_ref().and_then(|device| device.model.direct).is_some();
        if hw_at(ui, columns[2].right(), button_y, "DIRECT", direct_on, can_direct) {
            self.request_hw_direct(!direct_on);
        }
        if reset {
            self.reset_marks();
        }
        if let Some(channel) = toggle_inst {
            let on = self.features.inst[channel as usize].unwrap_or(false);
            let label = if channel == 0 { "Input 1 Inst" } else { "Input 2 Inst" };
            self.request_hw(0, channel, !on, label);
        }
        if phantom_click {
            if self.features.phantom.unwrap_or(false) {
                self.request_hw_phantom(false);
            } else {
                self.phantom_prompt = true;
            }
        }
    }

    fn outputs_page(&mut self, ui: &mut egui::Ui) {
        self.banners(ui);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.add_space(6.0);
            let count = self.mixes.len();
            for index in 0..count {
                let title = self.t(self.mixes[index].title);
                let accent = mix_color(self.mixes[index].key);
                if mix_tab(ui, title, self.mix_index == index, accent).clicked() {
                    self.mix_index = index;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(12.0);
                let name = self.prefs.active_profile.clone();
                if preset_chip(ui, &name, self.profile_dirty).clicked() {
                    self.preset_open = !self.preset_open;
                }
            });
        });
        ui.add_space(2.0);
        let accent = mix_color(self.mixes[self.mix_index].key);
        let mut dirty = false;
        let body = ui.available_rect_before_wrap();
        let master_w = 210.0;
        let strips_rect = egui::Rect::from_min_max(body.min, egui::pos2((body.right() - master_w).max(body.left() + 280.0), body.bottom()));
        let master_rect = egui::Rect::from_min_max(egui::pos2(strips_rect.right(), body.top()), body.max);
        let fader_h = (strips_rect.height() - 250.0).clamp(160.0, 320.0);
        let strips = ui.scope_builder(egui::UiBuilder::new().max_rect(strips_rect), |ui| {
            ui.set_clip_rect(strips_rect);
            egui::ScrollArea::horizontal().show(ui, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::TOP), |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    ui.add_space(8.0);
                    let mut changed = self.draw_strips(ui, self.mix_index, accent, fader_h);
                    if self.missing_virtual().is_some() && plus_button(ui).clicked() {
                        self.add_virtual();
                        changed = true;
                    }
                    changed
                }).inner
            }).inner
        });
        dirty |= strips.inner;
        let master = ui.scope_builder(egui::UiBuilder::new().max_rect(master_rect), |ui| {
            self.master_card(ui, accent, fader_h)
        });
        dirty |= master.inner;
        if dirty {
            self.profile_dirty = true;
            if self.mixes_on {
                self.push_volumes();
            }
        }
    }

    fn missing_virtual(&self) -> Option<&'static str> {
        let mix = &self.mixes[self.mix_index];
        ["virt34", "virt56", "virt78"].into_iter().find(|id| mix.strips.iter().all(|strip| strip.id != *id))
    }

    fn add_virtual(&mut self) {
        let Some(id) = self.missing_virtual() else { return };
        let relaunch = id == "virt34" && self.mixes_on;
        self.mixes[self.mix_index].strips.push(Strip {
            id: id.to_string(),
            name: String::new(),
            kind: SendKind::Inputs,
            pan: 0.0,
            db: 0.0,
            mute: false,
        });
        self.profile_dirty = true;
        if relaunch {
            self.launch_mixes();
        }
    }

    fn draw_strips(&mut self, ui: &mut egui::Ui, mix_index: usize, accent: egui::Color32, fader_h: f32) -> bool {
        let mut dirty = false;
        let mut remove: Option<usize> = None;
        let count = self.mixes[mix_index].strips.len();
        let linked = self.mixes[mix_index].link_inputs;
        let column_h = strip_column_height(fader_h);
        let link_tip = self.t("Links Input 1 and Input 2. Their faders and mutes move together.");
        let mut fader_anchor = 0.0;
        for index in 0..count {
            let id = self.mixes[mix_index].strips[index].id.clone();
            if index > 0 {
                if id == "in2" {
                    if link_button(ui, linked, column_h, fader_anchor, link_tip).clicked() {
                        self.mixes[mix_index].link_inputs = !linked;
                        if !linked {
                            self.copy_input_link(mix_index);
                        }
                        dirty = true;
                    }
                } else {
                    strip_gap(ui, column_h);
                }
            }
            let before_db = self.mixes[mix_index].strips[index].db;
            let before_mute = self.mixes[mix_index].strips[index].mute;
            let before_pan = self.mixes[mix_index].strips[index].pan;
            let before_name = self.mixes[mix_index].strips[index].name.clone();
            let mut killed = false;
            let (changed, fader_mid) = self.channel_strip(ui, mix_index, index, accent, fader_h, &mut killed);
            dirty |= changed;
            if id == "in1" {
                fader_anchor = fader_mid;
            }
            if killed {
                remove = Some(index);
            }
            let strip = &self.mixes[mix_index].strips[index];
            if strip.db != before_db || strip.mute != before_mute || strip.pan != before_pan || strip.name != before_name {
                dirty = true;
                if self.mixes[mix_index].link_inputs && (id == "in1" || id == "in2") {
                    let db = strip.db;
                    let mute = strip.mute;
                    let other = if id == "in1" { "in2" } else { "in1" };
                    if let Some(peer) = self.mixes[mix_index].strips.iter_mut().find(|strip| strip.id == other) {
                        peer.db = db;
                        peer.mute = mute;
                    }
                }
            }
        }
        if let Some(index) = remove {
            let id = self.mixes[mix_index].strips[index].id.clone();
            self.mixes[mix_index].strips.remove(index);
            dirty = true;
            if self.mixes_on && id == "virt34" {
                self.launch_mixes();
            }
        }
        dirty
    }

    fn copy_input_link(&mut self, mix_index: usize) {
        let linked = self.mixes[mix_index].strips.iter().find(|strip| strip.id == "in1").map(|strip| (strip.db, strip.mute));
        if let Some((db, mute)) = linked {
            if let Some(peer) = self.mixes[mix_index].strips.iter_mut().find(|strip| strip.id == "in2") {
                peer.db = db;
                peer.mute = mute;
            }
        }
    }

    fn channel_strip(&mut self, ui: &mut egui::Ui, mix_index: usize, index: usize, accent: egui::Color32, fader_h: f32, remove: &mut bool) -> (bool, f32) {
        let id = self.mixes[mix_index].strips[index].id.clone();
        let salt = format!("{}-{id}", self.mixes[mix_index].key);
        let color = strip_accent(&id, accent);
        let title = self.t(strip_title(&id));
        let name_hint = self.t("Enter Name");
        let removable = id.starts_with("virt");
        let mut dirty = false;
        let mid = ui.allocate_ui_with_layout(
            egui::vec2(STRIP_W, strip_column_height(fader_h)),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                ui.set_width(STRIP_W);
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(8.0);
                let (row, _) = ui.allocate_exact_size(egui::vec2(STRIP_W, 36.0), egui::Sense::hover());
                let icon_rect = egui::Rect::from_center_size(row.center(), egui::vec2(36.0, 36.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(icon_rect), |ui| {
                    icon_badge(ui, if id.starts_with("in") { "mic" } else { "screen" });
                });
                if removable {
                    let xrect = egui::Rect::from_center_size(egui::pos2(row.right() - 10.0, row.center().y), egui::vec2(16.0, 16.0));
                    let close = ui.interact(xrect, ui.id().with(("strip-x", salt.clone())), egui::Sense::click());
                    ui.painter().text(xrect.center(), egui::Align2::CENTER_CENTER, "×", egui::FontId::proportional(16.0), MUTED);
                    if close.clicked() {
                        *remove = true;
                    }
                }
                ui.add_space(6.0);
                let (title_rect, _) = ui.allocate_exact_size(egui::vec2(STRIP_W, 20.0), egui::Sense::hover());
                ui.painter().text(title_rect.center(), egui::Align2::CENTER_CENTER, title, egui::FontId::proportional(14.0), TEXT);
                ui.add_space(6.0);
                let strip = &mut self.mixes[mix_index].strips[index];
                let name = ui.add(
                    egui::TextEdit::singleline(&mut strip.name)
                        .hint_text(name_hint)
                        .desired_width(108.0)
                        .font(egui::FontId::proportional(12.0))
                        .background_color(egui::Color32::from_rgb(24, 24, 24))
                        .text_color(egui::Color32::from_rgb(210, 210, 210)),
                );
                if name.changed() {
                    dirty = true;
                }
                ui.add_space(10.0);
                let pan = channel_knob(ui, &mut strip.pan, color);
                ui.add_space(8.0);
                let (fader, fader_rect) = channel_fader(ui, &mut strip.db, color, fader_h);
                ui.add_space(8.0);
                if mute_mark(ui, &mut strip.mute) {
                    dirty = true;
                }
                ui.add_space(6.0);
                if db_readout(ui, &salt, &mut strip.db) {
                    dirty = true;
                }
                if pan.changed || fader.changed {
                    dirty = true;
                }
                fader_rect.center().y
            },
        ).inner;
        (dirty, mid)
    }

    fn master_card(&mut self, ui: &mut egui::Ui, accent: egui::Color32, fader_h: f32) -> bool {
        let mix_index = self.mix_index;
        let key = self.mixes[mix_index].key;
        let title = self.t(match key {
            "a" => "Loopback Mix 3/4",
            "b" => "Loopback Mix 5/6",
            _ => "Monitor & Phones",
        });
        let subtitle = if key == "mon" { self.t("+ Loopback 7/8") } else { "" };
        let salt = format!("{key}-master");
        let mut dirty = false;
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, egui::Color32::from_rgb(46, 48, 52));
        ui.vertical_centered(|ui| {
            ui.add_space(12.0);
            icon_badge(ui, if key == "mon" { "phones" } else { "loop" });
            ui.add_space(8.0);
            ui.label(egui::RichText::new(title).size(15.0).strong().color(TEXT));
            if !subtitle.is_empty() {
                ui.label(egui::RichText::new(subtitle).size(12.0).color(MUTED));
            }
            ui.add_space(12.0);
            let (fader, _) = channel_fader(ui, &mut self.mixes[mix_index].master_db, accent, fader_h);
            ui.add_space(8.0);
            if db_readout(ui, &salt, &mut self.mixes[mix_index].master_db) || fader.changed {
                dirty = true;
            }
        });
        dirty
    }

    fn launch_mixes(&mut self) {
        let sends = self.send_specs();
        self.audio.start_mixes(
            self.graph.capture.clone(),
            self.graph.playback.clone(),
            self.graph.playback_channels,
            sends,
        );
    }

    fn push_volumes(&self) {
        for spec in self.send_specs() {
            self.audio.volume(spec.media, spec.left, spec.right);
        }
    }

    fn send_specs(&self) -> Vec<SendSpec> {
        let mut sends = Vec::new();
        for mix in &self.mixes {
            let in1 = mix.strips.iter().find(|strip| strip.id == "in1");
            let in2 = mix.strips.iter().find(|strip| strip.id == "in2");
            let (left, right) = paired_input_gains(in1, in2, mix.master_db, mix.master_mute);
            sends.push(SendSpec {
                media: format!("MF_{}_inputs", mix.key),
                kind: SendKind::Inputs,
                left,
                right,
            });
            if let Some(strip) = mix.strips.iter().find(|strip| strip.id == "main") {
                let (left, right) = gains(strip.db, strip.pan, strip.mute, mix.master_db, mix.master_mute);
                sends.push(SendSpec {
                    media: format!("MF_{}_main", mix.key),
                    kind: SendKind::Playback,
                    left,
                    right,
                });
            }
            if let Some(strip) = mix.strips.iter().find(|strip| strip.id == "virt34") {
                let (left, right) = gains(strip.db, strip.pan, strip.mute, mix.master_db, mix.master_mute);
                sends.push(SendSpec {
                    media: format!("MF_{}_virt34", mix.key),
                    kind: SendKind::Inputs,
                    left,
                    right,
                });
            }
        }
        sends
    }

    fn midi_page(&mut self, ui: &mut egui::Ui) {
        self.banners(ui);
        let body = ui.available_rect_before_wrap();
        let _ = ui.allocate_rect(body, egui::Sense::hover());
        let keys_h = (body.height() * 0.44).clamp(168.0, 240.0);
        let keys_rect = egui::Rect::from_min_size(body.min, egui::vec2(body.width(), keys_h));
        let lower = egui::Rect::from_min_max(egui::pos2(body.left(), keys_rect.bottom() + 8.0), body.max);
        ui.scope_builder(egui::UiBuilder::new().max_rect(keys_rect), |ui| {
            ui.painter().rect_filled(keys_rect, 0.0, egui::Color32::from_rgb(28, 28, 28));
            ui.add_space(12.0);
            let (title, _) = ui.allocate_exact_size(egui::vec2(keys_rect.width(), 22.0), egui::Sense::hover());
            ui.painter().text(title.center(), egui::Align2::CENTER_CENTER, "Keyboard", egui::FontId::proportional(16.0), TEXT);
            ui.add_space(8.0);
            let area = ui.available_rect_before_wrap().shrink2(egui::vec2(20.0, 4.0));
            let note = self.log.last().cloned().unwrap_or_default();
            let key_h = if note.is_empty() { area.height() } else { (area.height() - 22.0).max(96.0) };
            let key_rect = egui::Rect::from_min_size(area.min, egui::vec2(area.width(), key_h));
            ui.scope_builder(egui::UiBuilder::new().max_rect(key_rect), |ui| self.keyboard(ui));
            if !note.is_empty() {
                let caption = egui::Rect::from_min_max(egui::pos2(area.left(), key_rect.bottom()), area.max);
                ui.painter().text(caption.center(), egui::Align2::CENTER_CENTER, note, egui::FontId::proportional(12.0), MUTED);
            }
        });
        let col_w = lower.width() / 5.0;
        let fader_h = (lower.height() - 230.0).clamp(110.0, 210.0);
        ui.scope_builder(egui::UiBuilder::new().max_rect(lower), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for index in 0..5 {
                    let column = ui.allocate_ui_with_layout(
                        egui::vec2(col_w, lower.height()),
                        egui::Layout::top_down(egui::Align::Center),
                        |ui| {
                            ui.set_width(col_w);
                            ui.spacing_mut().item_spacing.y = 0.0;
                            match index {
                                0 => self.midi_port_column(ui, col_w, true),
                                1 => self.midi_port_column(ui, col_w, false),
                                2 => self.midi_channel_column(ui, col_w),
                                3 => self.midi_control_column(ui, col_w, fader_h),
                                _ => self.midi_clock_column(ui, col_w),
                            }
                        },
                    );
                    if index < 4 {
                        let rect = column.response.rect;
                        ui.painter().vline(rect.right(), rect.y_range().shrink(14.0), egui::Stroke::new(1.0, egui::Color32::from_rgb(46, 46, 46)));
                    }
                }
            });
        });
    }

    fn midi_port_column(&mut self, ui: &mut egui::Ui, width: f32, input: bool) {
        ui.add_space(14.0);
        let (row, _) = ui.allocate_exact_size(egui::vec2(width, 36.0), egui::Sense::hover());
        let icon = egui::Rect::from_center_size(row.center(), egui::vec2(36.0, 36.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(icon), |ui| icon_badge(ui, "midi"));
        ui.add_space(6.0);
        column_title(ui, width, if input { "Input" } else { "Output" });
        ui.add_space(10.0);
        let (names, selected, salt) = if input {
            (&self.inputs, &mut self.midi_in, "midi-in")
        } else {
            (&self.outputs, &mut self.midi_out, "midi-out")
        };
        let shown = short_port(selected);
        egui::ComboBox::from_id_salt(salt).selected_text(shown).width((width - 36.0).max(120.0)).show_ui(ui, |ui| {
            for name in names {
                ui.selectable_value(selected, name.clone(), name);
            }
        });
        ui.add_space(14.0);
        if pill(ui, "Connect", false, true, 84.0).clicked() {
            self.status = if input {
                self.midi.connect_input(&self.midi_in).map(|()| format!("Listening to {}.", self.midi_in)).unwrap_or_else(|e| e)
            } else {
                self.midi.connect_output(&self.midi_out).map(|()| format!("Sending to {}.", self.midi_out)).unwrap_or_else(|e| e)
            };
        }
        if self.midi.same_port() {
            ui.add_space(10.0);
            let (note, _) = ui.allocate_exact_size(egui::vec2(width - 16.0, 36.0), egui::Sense::hover());
            ui.painter().text(note.center() - egui::vec2(0.0, 8.0), egui::Align2::CENTER_CENTER, "Thru stays off", egui::FontId::proportional(12.0), MUTED);
            ui.painter().text(note.center() + egui::vec2(0.0, 8.0), egui::Align2::CENTER_CENTER, "on this port", egui::FontId::proportional(12.0), MUTED);
        }
    }

    fn midi_channel_column(&mut self, ui: &mut egui::Ui, width: f32) {
        ui.add_space(14.0);
        column_title(ui, width, "Channel");
        ui.add_space(8.0);
        big_readout(ui, &format!("{}", self.channel + 1));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(((width - 80.0) / 2.0).max(0.0));
            if pill(ui, "−", false, self.channel > 0, 36.0).clicked() {
                self.channel = self.channel.saturating_sub(1);
            }
            if pill(ui, "+", false, self.channel < 15, 36.0).clicked() {
                self.channel = (self.channel + 1).min(15);
            }
        });
        ui.add_space(18.0);
        column_title(ui, width, "Program");
        ui.add_space(8.0);
        big_readout(ui, &format!("{}", self.program));
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(((width - 80.0) / 2.0).max(0.0));
            if pill(ui, "−", false, self.program > 0, 36.0).clicked() {
                self.program = self.program.saturating_sub(1);
            }
            if pill(ui, "+", false, self.program < 127, 36.0).clicked() {
                self.program = (self.program + 1).min(127);
            }
        });
        ui.add_space(12.0);
        if pill(ui, "Send", false, true, 72.0).clicked() {
            self.status = self.midi.program(self.channel, self.program).map(|()| "Program sent.".into()).unwrap_or_else(|e| e);
        }
    }

    fn midi_control_column(&mut self, ui: &mut egui::Ui, width: f32, fader_h: f32) {
        ui.add_space(14.0);
        column_title(ui, width, "Control");
        ui.add_space(6.0);
        big_readout(ui, &format!("{}", self.cc));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(((width - 80.0) / 2.0).max(0.0));
            if pill(ui, "−", false, self.cc > 0, 36.0).clicked() {
                self.cc = self.cc.saturating_sub(1);
            }
            if pill(ui, "+", false, self.cc < 127, 36.0).clicked() {
                self.cc = (self.cc + 1).min(127);
            }
        });
        ui.add_space(8.0);
        if byte_fader(ui, &mut self.cc_value, CYAN, fader_h) {
            self.status = self.midi.control(self.channel, self.cc, self.cc_value).map(|()| "CC sent.".into()).unwrap_or_else(|e| e);
        }
        ui.add_space(6.0);
        let (value, _) = ui.allocate_exact_size(egui::vec2(width, 18.0), egui::Sense::hover());
        ui.painter().text(value.center(), egui::Align2::CENTER_CENTER, format!("{}", self.cc_value), egui::FontId::proportional(13.0), TEXT);
        ui.add_space(8.0);
        if pill(ui, "Send", false, true, 72.0).clicked() {
            self.status = self.midi.control(self.channel, self.cc, self.cc_value).map(|()| "CC sent.".into()).unwrap_or_else(|e| e);
        }
        ui.add_space(8.0);
        let (map, _) = ui.allocate_exact_size(egui::vec2(width - 20.0, 48.0), egui::Sense::hover());
        ui.painter().text(map.center() - egui::vec2(0.0, 8.0), egui::Align2::CENTER_CENTER, "102 inst 1     103 inst 2", egui::FontId::proportional(11.0), MUTED);
        ui.painter().text(map.center() + egui::vec2(0.0, 8.0), egui::Align2::CENTER_CENTER, "105 direct     104 phantom", egui::FontId::proportional(11.0), MUTED);
    }

    fn midi_clock_column(&mut self, ui: &mut egui::Ui, width: f32) {
        ui.add_space(14.0);
        column_title(ui, width, "Bend");
        ui.add_space(4.0);
        let mut norm = (self.bend / 8192.0).clamp(-1.0, 1.0);
        let bend = channel_knob(ui, &mut norm, CYAN);
        if bend.changed {
            self.bend = norm * 8191.0;
            let _ = self.midi.pitch_bend(self.channel, self.bend as i16);
        }
        ui.add_space(10.0);
        column_title(ui, width, "Clock");
        ui.add_space(6.0);
        big_readout(ui, &format!("{:.0}", self.bpm));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(((width - 80.0) / 2.0).max(0.0));
            if pill(ui, "−", false, self.bpm > 40.0, 36.0).clicked() {
                self.bpm = (self.bpm - 1.0).max(40.0);
            }
            if pill(ui, "+", false, self.bpm < 240.0, 36.0).clicked() {
                self.bpm = (self.bpm + 1.0).min(240.0);
            }
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(((width - 144.0) / 2.0).max(0.0));
            if pill(ui, "CLOCK", self.clock, true, 72.0).clicked() {
                self.clock = !self.clock;
                self.midi.set_clock(self.clock);
            }
            if pill(ui, "THRU", self.thru, !self.midi.same_port(), 64.0).clicked() {
                if self.midi.same_port() {
                    self.thru = false;
                    self.status = "Thru is disabled on a single port.".into();
                } else {
                    self.thru = !self.thru;
                }
            }
        });
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(((width - 136.0) / 2.0).max(0.0));
            if pill(ui, "Start", false, true, 64.0).clicked() {
                self.status = self.midi.realtime(0xFA).map(|()| "MIDI start.".into()).unwrap_or_else(|e| e);
            }
            if pill(ui, "Stop", false, true, 64.0).clicked() {
                self.status = self.midi.realtime(0xFC).map(|()| "MIDI stop.".into()).unwrap_or_else(|e| e);
            }
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(((width - 156.0) / 2.0).max(0.0));
            if pill(ui, "Continue", false, true, 84.0).clicked() {
                self.status = self.midi.realtime(0xFB).map(|()| "MIDI continue.".into()).unwrap_or_else(|e| e);
            }
            if pill(ui, "Panic", false, true, 64.0).clicked() {
                self.status = self.midi.panic(None).map(|()| "All notes off.".into()).unwrap_or_else(|e| e);
            }
        });
        ui.add_space(12.0);
        if pill(ui, "ARM 48V", self.prefs.arm_phantom, true, 88.0).clicked() {
            self.prefs.arm_phantom = !self.prefs.arm_phantom;
            self.persist();
        }
        ui.add_space(12.0);
        let field_w = (width - 28.0).max(80.0);
        ui.add(
            egui::TextEdit::singleline(&mut self.sysex)
                .hint_text("SysEx")
                .desired_width(field_w)
                .font(egui::FontId::proportional(12.0))
                .background_color(egui::Color32::from_rgb(24, 24, 24))
                .text_color(egui::Color32::from_rgb(210, 210, 210)),
        );
        ui.add_space(8.0);
        if pill(ui, "Send", false, true, 72.0).clicked() {
            match midi::parse_sysex(&self.sysex) {
                Ok(bytes) => self.status = self.midi.send(&bytes).map(|()| "SysEx sent.".into()).unwrap_or_else(|e| e),
                Err(err) => self.status = err,
            }
        }
    }

    fn keyboard(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width().max(520.0);
        let height = ui.available_height().clamp(96.0, 180.0);
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click_and_drag());
        let whites: Vec<u8> = (48..=72).filter(|n| matches!(n % 12, 0 | 2 | 4 | 5 | 7 | 9 | 11)).collect();
        let blacks: Vec<u8> = (48..72).filter(|n| matches!(n % 12, 1 | 3 | 6 | 8 | 10)).collect();
        let white_w = rect.width() / whites.len() as f32;
        let painter = ui.painter_at(rect);
        for (index, note) in whites.iter().enumerate() {
            let key = egui::Rect::from_min_size(
                egui::pos2(rect.left() + index as f32 * white_w, rect.top()),
                egui::vec2(white_w - 2.0, rect.height()),
            );
            let down = self.held.contains(note);
            painter.rect_filled(key, 3.0, if down { SAND } else { egui::Color32::from_rgb(232, 228, 220) });
            painter.text(key.center_bottom() - egui::vec2(0.0, 14.0), egui::Align2::CENTER_CENTER, midi::note_name(*note), egui::FontId::proportional(11.0), INK);
        }
        for note in &blacks {
            let whites_before = whites.iter().filter(|n| *n < note).count();
            let x = rect.left() + whites_before as f32 * white_w - white_w * 0.3;
            let key = egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(white_w * 0.6, rect.height() * 0.62));
            let down = self.held.contains(note);
            painter.rect_filled(key, 2.0, if down { SAND_DIM } else { egui::Color32::from_rgb(28, 28, 30) });
        }
        let active = if response.is_pointer_button_down_on() {
            response.interact_pointer_pos().and_then(|pos| note_at(rect, pos, &whites, &blacks))
        } else {
            None
        };
        if active != self.held.first().copied() || (active.is_none() && !self.held.is_empty()) {
            for note in self.held.drain(..) {
                let _ = self.midi.note_off(self.channel, note);
            }
            if let Some(note) = active {
                if self.midi.note_on(self.channel, note, 100).is_ok() {
                    self.held.push(note);
                }
            }
        }
    }

    fn banners(&mut self, ui: &mut egui::Ui) {
        if self.device.as_ref().is_some_and(|d| d.model.installer) {
            banner(ui, "This MiniFuse is still in installer mode. Switches, the full mixer, and the DIN MIDI port show up after it enumerates as the audio interface.");
        }
    }

    fn overlays(&mut self, ctx: &egui::Context) {
        let menu_frame = egui::Frame::new()
            .fill(egui::Color32::from_rgb(28, 28, 28))
            .inner_margin(8)
            .corner_radius(4)
            .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(60, 60, 60)));
        if self.menu {
            egui::Window::new("Menu")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::LEFT_TOP, egui::vec2(8.0, 60.0))
                .frame(menu_frame)
                .show(ctx, |ui| {
                    ui.set_min_width(260.0);
                    if ui.selectable_label(false, self.t("Resize Window")).clicked() {
                        self.resize_open = !self.resize_open;
                    }
                    if ui.selectable_label(false, self.t("Language")).clicked() {
                        self.language_open = true;
                        self.menu = false;
                    }
                    if ui.selectable_label(false, self.t("Manual")).clicked() {
                        self.manual = true;
                        self.menu = false;
                    }
                    if ui.selectable_label(false, self.t("Shortcuts")).clicked() {
                        self.shortcuts = true;
                        self.menu = false;
                    }
                    if ui.selectable_label(false, self.t("About")).clicked() {
                        self.about = true;
                        self.menu = false;
                    }
                    if ui.selectable_label(false, self.t("Updates")).clicked() {
                        self.updates_open = true;
                        self.menu = false;
                    }
                    ui.separator();
                    let direct = self.features.direct.unwrap_or(false);
                    let direct_label = format!("{}          {}", self.t("Direct mono"), self.t(if direct { "On" } else { "Off" }));
                    if ui.selectable_label(direct, direct_label).clicked() {
                        self.request_hw_direct(!direct);
                        self.menu = false;
                    }
                    if ui.selectable_label(self.page == Page::Midi, "MIDI").clicked() {
                        self.page = Page::Midi;
                        self.menu = false;
                    }
                    let extra = self.t(if self.mixes_on { "Remove extra outputs" } else { "Add extra outputs" });
                    if ui.selectable_label(false, extra).clicked() {
                        if self.mixes_on {
                            self.mixes_stopped = true;
                            self.audio.stop_mixes();
                        } else {
                            self.mixes_stopped = false;
                            self.mix_key.clear();
                            self.launch_mixes();
                        }
                        self.menu = false;
                    }
                });
        }
        if self.resize_open {
            egui::Window::new("Resize")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::LEFT_TOP, egui::vec2(236.0, 60.0))
                .frame(menu_frame)
                .show(ctx, |ui| {
                    ui.set_min_width(180.0);
                    ui.label(egui::RichText::new(self.t("Scales text, meters, and controls.")).size(12.0).color(MUTED));
                    ui.add_space(4.0);
                    for percent in [75, 90, 100, 110, 125, 150, 175] {
                        let selected = (self.prefs.ui_scale * 100.0).round() as i32 == percent;
                        if ui.selectable_label(selected, format!("{percent}%")).clicked() {
                            self.prefs.ui_scale = percent as f32 / 100.0;
                            self.scale_resize_pending = true;
                            ctx.set_zoom_factor(self.prefs.ui_scale);
                            self.persist();
                            self.resize_open = false;
                            self.menu = false;
                        }
                    }
                });
        }
        if self.manual {
            egui::Window::new(self.t("Manual")).id(egui::Id::unique("manual-window")).collapsible(false).resizable(true).default_width(480.0).show(ctx, |ui| {
                for line in [
                    "Input 1 and 2 are the jacks. Virtual 3/4 is the hardware loopback. Virtual 5/6 and 7/8 are saved in the mix; MiniFuse 2 has no fifth hardware channel.",
                    "Monitor starts with the inputs muted so the mic does not feed straight back into the headphones. The knob on the unit still blends the analog inputs with playback.",
                    "Add extra outputs puts Playback, Monitor, Loopback 3/4, and Loopback 5/6 in the sound menu. Remove extra outputs deletes only those.",
                    "The preset menu saves faders, pans, mutes, names, the input link, and which virtual strips are open.",
                ] {
                    ui.label(self.t(line));
                    ui.add_space(6.0);
                }
                if ui.button(self.t("Cancel")).clicked() {
                    self.manual = false;
                }
            });
        }
        if self.about {
            egui::Window::new(self.t("About")).id(egui::Id::unique("about-window")).collapsible(false).resizable(true).show(ctx, |ui| {
                ui.label(self.t("MiniFuse Control Center for Linux."));
                ui.label(self.t("Hardware switches, PipeWire mixes, meters, and MIDI."));
                ui.label(self.t("The sand wordmark is not Arturia's logo."));
                if ui.button(self.t("Cancel")).clicked() {
                    self.about = false;
                }
            });
        }
        if self.language_open {
            egui::Window::new(self.t("Language")).id(egui::Id::unique("language-window")).collapsible(false).show(ctx, |ui| {
                ui.set_min_width(220.0);
                let current = self.lang();
                let mut picked = None;
                for lang in i18n::Lang::ALL {
                    if ui.selectable_label(lang == current, lang.name()).clicked() {
                        picked = Some(lang.code());
                    }
                }
                if let Some(code) = picked {
                    self.prefs.language = code.to_string();
                    self.persist();
                    self.language_open = false;
                }
            });
        }
        if self.updates_open {
            egui::Window::new(self.t("Updates")).id(egui::Id::unique("updates-window")).collapsible(false).show(ctx, |ui| {
                ui.set_min_width(420.0);
                ui.label(self.t("This build does not download application or firmware updates."));
                ui.add_space(8.0);
                let installed = std::path::Path::new("/dev/minifuse_cmd").exists();
                if installed {
                    ui.label(self.t("The kernel helper is installed."));
                } else {
                    ui.label(self.t("The kernel helper is not installed."));
                    ui.label(self.t("A switch click mutes the microphone for about a second, and the hardware buttons do not move the switches here."));
                    ui.add_space(6.0);
                    let busy = self.helper_busy.load(Ordering::Relaxed);
                    if ui.add_enabled(!busy, egui::Button::new(self.t("Install helper"))).clicked() {
                        self.start_helper_install();
                    }
                }
                let note = self.helper_note.lock().map(|text| text.clone()).unwrap_or_default();
                if !note.is_empty() {
                    ui.add_space(6.0);
                    ui.label(self.helper_note_label(&note));
                }
                ui.add_space(8.0);
                if ui.button(self.t("Cancel")).clicked() {
                    self.updates_open = false;
                }
            });
        }
        if self.shortcuts {
            egui::Window::new(self.t("Shortcuts")).id(egui::Id::unique("shortcuts-window")).collapsible(false).resizable(false).show(ctx, |ui| {
                ui.set_min_width(360.0);
                self.shortcut_row(ui, BindId::Inputs, self.t("Inputs"));
                self.shortcut_row(ui, BindId::Outputs, self.t("Outputs"));
                self.shortcut_row(ui, BindId::Midi, "MIDI");
                self.shortcut_row(ui, BindId::Close, self.t("Close dialogs"));
                ui.add_space(6.0);
                ui.label(egui::RichText::new(self.t("Double-click a pan knob or fader to center it.")).size(12.0).color(MUTED));
                if ui.button(self.t("Cancel")).clicked() {
                    self.rebind = None;
                    self.shortcuts = false;
                }
            });
        }
        if self.preset_open {
            egui::Window::new("Presets")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-12.0, 108.0))
                .frame(menu_frame)
                .show(ctx, |ui| {
                    ui.set_min_width(180.0);
                    let mut names: Vec<String> = self.prefs.profiles.keys().cloned().collect();
                    if !names.iter().any(|name| name == &self.prefs.active_profile) {
                        names.insert(0, self.prefs.active_profile.clone());
                    }
                    let mut chosen = None;
                    for name in &names {
                        let mark = if name == &self.prefs.active_profile {
                            if self.profile_dirty { format!("{name} *") } else { name.clone() }
                        } else {
                            name.clone()
                        };
                        if ui.selectable_label(name == &self.prefs.active_profile, mark).clicked() {
                            chosen = Some(name.clone());
                        }
                    }
                    ui.separator();
                    let mut save = false;
                    let mut save_as = false;
                    let mut delete = false;
                    if ui.selectable_label(false, self.t("Save")).clicked() {
                        save = true;
                    }
                    if ui.selectable_label(false, self.t("Save as...")).clicked() {
                        save_as = true;
                    }
                    if ui.selectable_label(false, self.t("Delete")).clicked() {
                        delete = true;
                    }
                    if let Some(name) = chosen {
                        if name != self.prefs.active_profile {
                            self.load_profile(&name);
                        }
                        self.preset_open = false;
                    }
                    if save {
                        self.store_active_profile();
                        self.preset_open = false;
                    }
                    if save_as {
                        self.save_as_name = if self.prefs.active_profile == "Default" {
                            "My mix".into()
                        } else {
                            format!("{} copy", self.prefs.active_profile)
                        };
                        self.save_as_open = true;
                        self.preset_open = false;
                    }
                    if delete {
                        let name = self.prefs.active_profile.clone();
                        self.delete_profile(&name);
                        self.preset_open = false;
                    }
                });
        }
        if self.save_as_open {
            egui::Window::new(self.t("Save profile")).id(egui::Id::unique("save-profile")).collapsible(false).anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0)).show(ctx, |ui| {
                ui.label(self.t("Profile name"));
                ui.add(egui::TextEdit::singleline(&mut self.save_as_name).desired_width(240.0));
                ui.horizontal(|ui| {
                    if ui.button(self.t("Save")).clicked() {
                        let name = self.save_as_name.clone();
                        self.save_as_profile(&name);
                        self.save_as_open = false;
                    }
                    if ui.button(self.t("Cancel")).clicked() {
                        self.save_as_open = false;
                    }
                });
            });
        }
        if self.gear {
            egui::Window::new("Settings")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, -20.0))
                .frame(
                    egui::Frame::new()
                        .fill(egui::Color32::from_rgb(42, 42, 42))
                        .inner_margin(12)
                        .corner_radius(4)
                        .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(70, 70, 70))),
                )
                .show(ctx, |ui| {
                    ui.set_min_width(540.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        if gear_tab_button(ui, self.t("PREFERENCES"), self.gear_tab == GearTab::Preferences).clicked() {
                            self.gear_tab = GearTab::Preferences;
                        }
                        if gear_tab_button(ui, self.t("FIRMWARE"), self.gear_tab == GearTab::Firmware).clicked() {
                            self.gear_tab = GearTab::Firmware;
                        }
                        if gear_tab_button(ui, "ASIO", self.gear_tab == GearTab::Buffer).clicked() {
                            self.gear_tab = GearTab::Buffer;
                        }
                    });
                    ui.add_space(16.0);
                    match self.gear_tab {
                        GearTab::Preferences => {
                            preference_row(ui, self.t("Orange Color Threshold"), |ui| {
                                let current = format!("{} dBFS", self.prefs.orange_db as i32);
                                egui::ComboBox::from_id_salt("orange-db").selected_text(current).width(140.0).show_ui(ui, |ui| {
                                    for value in [-3.0_f32, -6.0, -12.0, -18.0, -24.0] {
                                        ui.selectable_value(&mut self.prefs.orange_db, value, format!("{} dBFS", value as i32));
                                    }
                                });
                            });
                            preference_row(ui, self.t("Red Color Threshold"), |ui| {
                                let current = format!("{} dBFS", self.prefs.red_db as i32);
                                egui::ComboBox::from_id_salt("red-db").selected_text(current).width(140.0).show_ui(ui, |ui| {
                                    for value in [-1.0_f32, -3.0, -6.0, -12.0] {
                                        ui.selectable_value(&mut self.prefs.red_db, value, format!("{} dBFS", value as i32));
                                    }
                                });
                            });
                            if self.prefs.red_db < self.prefs.orange_db {
                                self.prefs.red_db = self.prefs.orange_db;
                            }
                            preference_row(ui, self.t("VuMeter Clip Reset Time"), |ui| {
                                let label = match self.prefs.clip_hold.as_str() {
                                    "1" => "1 s",
                                    "3" => "3 s",
                                    "5" => "5 s",
                                    _ => self.t("Infinite"),
                                };
                                egui::ComboBox::from_id_salt("clip-hold").selected_text(label).width(140.0).show_ui(ui, |ui| {
                                    for (id, text) in [("inf", "Infinite"), ("1", "1 s"), ("3", "3 s"), ("5", "5 s")] {
                                        ui.selectable_value(&mut self.prefs.clip_hold, id.to_string(), text);
                                    }
                                });
                            });
                            preference_row(ui, self.t("VuMeter Peak Reset Time"), |ui| {
                                let label = self.t(if self.prefs.peak_hold { "Hold" } else { "None" });
                                let none = self.t("None");
                                let hold = self.t("Hold");
                                egui::ComboBox::from_id_salt("peak-hold").selected_text(label).width(140.0).show_ui(ui, |ui| {
                                    ui.selectable_value(&mut self.prefs.peak_hold, false, none);
                                    ui.selectable_value(&mut self.prefs.peak_hold, true, hold);
                                });
                            });
                            ui.add_space(8.0);
                            ui.label(egui::RichText::new(self.t("Orange is the level where the meter changes color. Red is the clip point above it.")).size(12.0).color(MUTED));
                        }
                        GearTab::Firmware => {
                            ui.horizontal(|ui| {
                                ui.add_space(24.0);
                                let (rect, _) = ui.allocate_exact_size(egui::vec2(72.0, 72.0), egui::Sense::hover());
                                let painter = ui.painter();
                                painter.rect_stroke(rect.shrink(8.0), 4.0, egui::Stroke::new(1.4, MUTED), egui::StrokeKind::Inside);
                                painter.text(rect.center(), egui::Align2::CENTER_CENTER, "↓", egui::FontId::proportional(22.0), MUTED);
                                ui.add_space(12.0);
                                ui.vertical(|ui| {
                                    version_line(ui, self.t("CURRENT VERSION"), &self.device.as_ref().map(|device| device.firmware()).unwrap_or_else(|| "—".into()));
                                    ui.add_space(8.0);
                                    version_line(ui, self.t("LATEST VERSION"), &self.device.as_ref().map(|device| device.firmware()).unwrap_or_else(|| "—".into()));
                                });
                            });
                            ui.add_space(16.0);
                            ui.horizontal(|ui| {
                                ui.add_enabled(false, egui::Button::new(self.t("Upgrade from File")).min_size(egui::vec2(200.0, 32.0)));
                                ui.add_enabled(false, egui::Button::new(self.t("Upgrade to Latest")).min_size(egui::vec2(200.0, 32.0)));
                            });
                            ui.add_space(12.0);
                            ui.label(egui::RichText::new(self.t("Please unplug your speakers before upgrading firmware.")).color(TEXT));
                            ui.label(egui::RichText::new(self.t("Firmware is not written from this app.")).size(12.0).color(MUTED));
                        }
                        GearTab::Buffer => {
                            let shown = self.graph.device_rate.or(self.graph.rate);
                            let shown_text = shown.map(|rate| rate.to_string()).unwrap_or_else(|| "—".into());
                            let capture = self.graph.capture.clone();
                            let playback = self.graph.playback.clone();
                            let connected = capture.is_some() || playback.is_some();
                            let rate_name = self.t("Sample Rate");
                            let rate_tip = self.t("Sets the sample rate on the MiniFuse. The rest of the system keeps its own rate.");
                            asio_row(ui, rate_name, rate_tip, |ui| {
                                ui.add_enabled_ui(connected, |ui| {
                                    egui::ComboBox::from_id_salt("sample-rate").selected_text(shown_text).width(120.0).show_ui(ui, |ui| {
                                        for rate in [44100, 48000, 88200, 96000, 176400, 192000] {
                                            if ui.selectable_label(shown == Some(rate), rate.to_string()).clicked() {
                                                self.audio.rate(rate, capture.clone(), playback.clone());
                                            }
                                        }
                                    });
                                });
                            });
                            let bits_text = match self.graph.device_bits {
                                Some(16) => self.t("16-bit"),
                                Some(_) => self.t("24-bit"),
                                None => "—",
                            };
                            let bits_name = self.t("Bit Depth");
                            let bits_tip = self.t("The converters are 24-bit.");
                            asio_row(ui, bits_name, bits_tip, |ui| {
                                ui.add_enabled(false, egui::Button::new(bits_text).min_size(egui::vec2(120.0, 28.0)));
                            });
                            let current = self.graph.force_quantum.filter(|quantum| *quantum > 0).or(self.graph.quantum).unwrap_or(0);
                            asio_row(ui, self.t("Buffer Size"), self.t("This is the PipeWire quantum for the whole session."), |ui| {
                                egui::ComboBox::from_id_salt("quantum").selected_text(if current == 0 { "Auto".to_string() } else { current.to_string() }).width(120.0).show_ui(ui, |ui| {
                                    for size in [128, 256, 512, 1024, 2048] {
                                        if ui.selectable_label(current == size, size.to_string()).clicked() {
                                            self.audio.quantum(size);
                                        }
                                    }
                                });
                            });
                            let safe = self.graph.force_quantum == Some(2048);
                            asio_row(ui, self.t("Safe Mode"), self.t("Safe mode forces a 2048 sample quantum."), |ui| {
                                if safe_toggle(ui, safe).clicked() {
                                    self.audio.quantum(if safe { 0 } else { 2048 });
                                }
                            });
                            ui.add_space(12.0);
                            let present = self.device.as_ref().is_some_and(|device| !device.model.installer);
                            let status = self.t(if present { "This is the current ASIO device" } else { "MiniFuse is not open as an audio device" });
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(280.0, 32.0), egui::Sense::hover());
                            let painter = ui.painter();
                            painter.rect_stroke(rect, 3.0, egui::Stroke::new(1.2, CYAN), egui::StrokeKind::Inside);
                            painter.text(rect.center(), egui::Align2::CENTER_CENTER, status, egui::FontId::proportional(13.0), CYAN);
                        }
                    }
                });
        }
        if self.phantom_prompt {
            egui::Window::new(self.t("Phantom power")).id(egui::Id::unique("phantom-window")).collapsible(false).anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0)).show(ctx, |ui| {
                ui.label(self.t("+48 V can damage ribbon microphones and some vintage gear."));
                ui.label(self.t("Turn it on only for microphones that need phantom power."));
                ui.horizontal(|ui| {
                    if ui.button(self.t("Turn on +48 V")).clicked() {
                        self.request_hw_phantom(true);
                        self.phantom_prompt = false;
                    }
                    if ui.button(self.t("Cancel")).clicked() {
                        self.phantom_prompt = false;
                    }
                });
            });
        }
        self.dismiss_outside(ctx);
    }

    fn shortcut_row(&mut self, ui: &mut egui::Ui, slot: BindId, label: &str) {
        let token = match slot {
            BindId::Inputs => self.prefs.binds.inputs.clone(),
            BindId::Outputs => self.prefs.binds.outputs.clone(),
            BindId::Midi => self.prefs.binds.midi.clone(),
            BindId::Close => self.prefs.binds.close.clone(),
        };
        let listening = self.rebind == Some(slot);
        let shown = if listening { self.t("Press a key").to_string() } else { bind_label(&token) };
        let change = self.t("Change");
        ui.horizontal(|ui| {
            ui.set_min_width(340.0);
            ui.label(label);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(change).clicked() {
                    self.rebind = Some(slot);
                }
                ui.label(egui::RichText::new(shown).strong().color(CYAN));
            });
        });
    }

    fn dismiss_outside(&mut self, ctx: &egui::Context) {
        let before = self.popup_before;
        let any = before.menu || before.resize || before.gear || before.preset || before.save_as
            || before.language || before.manual || before.about || before.shortcuts
            || before.updates || before.phantom;
        if !any {
            return;
        }
        let (pos, click) = ctx.input(|input| {
            (input.pointer.interact_pos().or(input.pointer.latest_pos()), input.pointer.any_click())
        });
        if !click {
            return;
        }
        let Some(pos) = pos else { return };
        if let Some(layer) = ctx.layer_id_at(pos) {
            if layer.order >= egui::Order::Middle {
                return;
            }
        }
        if before.menu {
            self.menu = false;
        }
        if before.resize {
            self.resize_open = false;
        }
        if before.gear {
            self.gear = false;
        }
        if before.preset {
            self.preset_open = false;
        }
        if before.save_as {
            self.save_as_open = false;
        }
        if before.language {
            self.language_open = false;
        }
        if before.manual {
            self.manual = false;
        }
        if before.about {
            self.about = false;
        }
        if before.shortcuts {
            self.shortcuts = false;
            self.rebind = None;
        }
        if before.updates {
            self.updates_open = false;
        }
        if before.phantom {
            self.phantom_prompt = false;
        }
    }

    fn persist(&mut self) {
        self.remember_strips();
        save_config(&self.prefs);
    }
}

impl eframe::App for MfApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.persist();
    }
}

fn default_mixes() -> Vec<Mix> {
    vec![
        mix("mon", "Monitor & Phones", true),
        mix("a", "Loopback Mix 3/4", false),
        mix("b", "Loopback Mix 5/6", false),
    ]
}

fn mix(key: &'static str, title: &'static str, mute_inputs: bool) -> Mix {
    Mix {
        key,
        title,
        master_db: 0.0,
        master_mute: false,
        link_inputs: false,
        strips: vec![
            bare_strip("in1", SendKind::Inputs, mute_inputs),
            bare_strip("in2", SendKind::Inputs, mute_inputs),
            bare_strip("main", SendKind::Playback, false),
        ],
    }
}

fn bare_strip(id: &str, kind: SendKind, mute: bool) -> Strip {
    Strip { id: id.to_string(), name: String::new(), kind, pan: 0.0, db: 0.0, mute }
}

fn kind_for(id: &str) -> Option<SendKind> {
    match id {
        "main" => Some(SendKind::Playback),
        "in1" | "in2" | "virt34" | "virt56" | "virt78" => Some(SendKind::Inputs),
        _ => None,
    }
}

fn strip_title(id: &str) -> &'static str {
    match id {
        "in1" => "Input 1",
        "in2" => "Input 2",
        "main" => "Main 1/2",
        "virt34" => "Virtual 3/4",
        "virt56" => "Virtual 5/6",
        "virt78" => "Virtual 7/8",
        _ => "Channel",
    }
}

fn mix_color(key: &str) -> egui::Color32 {
    match key {
        "a" => ORANGE,
        "b" => GREEN,
        _ => CYAN,
    }
}

fn strip_accent(id: &str, mix_color: egui::Color32) -> egui::Color32 {
    match id {
        "main" => mix_color,
        "virt34" => ORANGE,
        "virt56" => GREEN,
        "virt78" => egui::Color32::from_rgb(150, 150, 150),
        _ => egui::Color32::from_rgb(188, 188, 188),
    }
}

fn format_rate(rate: u32) -> String {
    format!("{:.3} Hz", rate as f32 / 1000.0)
}

fn paired_input_gains(in1: Option<&Strip>, in2: Option<&Strip>, master_db: f32, master_mute: bool) -> (f32, f32) {
    if master_mute {
        return (0.0, 0.0);
    }
    let master = 10f32.powf(master_db.clamp(-48.0, 6.0) / 20.0).clamp(0.0, 1.5);
    let side = |strip: Option<&Strip>, left_side: bool| -> f32 {
        let Some(strip) = strip else { return 0.0 };
        if strip.mute {
            return 0.0;
        }
        let lin = 10f32.powf(strip.db.clamp(-48.0, 6.0) / 20.0).clamp(0.0, 1.5) * master;
        let pan = strip.pan.clamp(-1.0, 1.0);
        if left_side { lin * (1.0 - pan.max(0.0)) } else { lin * (1.0 + pan.min(0.0)) }
    };
    (side(in1, true), side(in2, false))
}

impl MfApp {
    fn helper_note_label(&self, note: &str) -> String {
        match note {
            "The kernel helper is installed." => self.t("The kernel helper is installed.").to_string(),
            "Installing the helper…" => self.t("Installing the helper…").to_string(),
            "The install script was not found next to this program." => {
                self.t("The install script was not found next to this program.").to_string()
            }
            "The helper was not installed." => self.t("The helper was not installed.").to_string(),
            "The helper install finished. Open this window again after the next boot if the device file is not there yet." => {
                self.t("The helper install finished. Open this window again after the next boot if the device file is not there yet.").to_string()
            }
            other => other.to_string(),
        }
    }

    fn start_helper_install(&mut self) {
        if self.helper_busy.swap(true, Ordering::Relaxed) {
            return;
        }
        let Some(script) = helper_script() else {
            self.helper_busy.store(false, Ordering::Relaxed);
            if let Ok(mut note) = self.helper_note.lock() {
                *note = "The install script was not found next to this program.".to_string();
            }
            return;
        };
        if let Ok(mut note) = self.helper_note.lock() {
            *note = "Installing the helper…".to_string();
        }
        let note = Arc::clone(&self.helper_note);
        let busy = Arc::clone(&self.helper_busy);
        std::thread::spawn(move || {
            let result = run_helper_install(&script);
            if let Ok(mut slot) = note.lock() {
                *slot = result;
            }
            busy.store(false, Ordering::Relaxed);
        });
    }
}

fn run_helper_install(script: &std::path::Path) -> String {
    let mut command = match helper_terminal() {
        Some(terminal) => terminal_install_command(&terminal, script),
        None => {
            let mut command = std::process::Command::new("pkexec");
            command.arg("/bin/sh").arg(script);
            command
        }
    };
    match command.output() {
        Ok(_) if std::path::Path::new("/dev/minifuse_cmd").exists() => "The kernel helper is installed.".into(),
        Ok(output) if !output.status.success() => {
            let text = install_output(&output);
            if text.is_empty() {
                "The helper was not installed.".into()
            } else {
                text
            }
        }
        Ok(_) => "The helper install finished. Open this window again after the next boot if the device file is not there yet.".into(),
        Err(err) => format!("Could not start the helper install ({err})."),
    }
}

fn install_output(output: &std::process::Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !err.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&err);
    }
    text
}

fn helper_terminal() -> Option<PathBuf> {
    ["/usr/bin/konsole", "/usr/bin/kitty", "/usr/bin/alacritty", "/usr/bin/gnome-terminal", "/usr/bin/xterm"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
}

fn terminal_install_command(terminal: &std::path::Path, script: &std::path::Path) -> std::process::Command {
    let mut command = std::process::Command::new(terminal);
    match terminal.file_name().and_then(|name| name.to_str()) {
        Some("gnome-terminal") => {
            command.args(["--wait", "--", "pkexec", "/bin/sh"]).arg(script);
        }
        Some("konsole") => {
            command.args(["--hold", "-e", "pkexec", "/bin/sh"]).arg(script);
        }
        Some("kitty") => {
            command.args(["--hold", "pkexec", "/bin/sh"]).arg(script);
        }
        Some("xterm") => {
            command.args(["-hold", "-e", "pkexec", "/bin/sh"]).arg(script);
        }
        _ => {
            command.arg("-e").args(["pkexec", "/bin/sh"]).arg(script);
        }
    }
    command
}

fn install_helper() -> ! {
    let Some(script) = helper_script() else {
        eprintln!("install-helper.sh was not found next to this program.");
        std::process::exit(1);
    };
    let status = std::process::Command::new(&script).status().unwrap_or_else(|err| {
        eprintln!("Could not run {}: {err}", script.display());
        std::process::exit(1);
    });
    std::process::exit(status.code().unwrap_or(1));
}

fn helper_script() -> Option<PathBuf> {
    if let Ok(appdir) = std::env::var("APPDIR") {
        let bundled = PathBuf::from(appdir).join("usr/lib/minifuse-control/install-helper.sh");
        if bundled.is_file() {
            return Some(bundled);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for relative in [
                "install-helper.sh",
                "kmod/install-helper.sh",
                "../lib/minifuse-control/install-helper.sh",
                "../share/minifuse-control/install-helper.sh",
            ] {
                let candidate = dir.join(relative);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    if let Ok(dir) = std::env::current_dir() {
        for relative in ["kmod/install-helper.sh", "install-helper.sh"] {
            let local = dir.join(relative);
            if local.is_file() {
                return Some(local);
            }
        }
    }
    None
}

fn spawn_usb() -> (Sender<UsbCmd>, Receiver<UsbEv>) {
    let (tx, rx) = mpsc::channel();
    let (ev_tx, ev_rx) = mpsc::channel();
    std::thread::spawn(move || {
        loop {
            let event = match rx.recv_timeout(Duration::from_millis(300)) {
                Err(RecvTimeoutError::Timeout) => {
                    if let Ok(Some(features)) = usb::read_helper() {
                        let _ = ev_tx.send(UsbEv::State(features));
                    }
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Ok(UsbCmd::Refresh) => match usb::read_helper() {
                    Ok(Some(features)) => UsbEv::State(features),
                    Ok(None) => match usb::read_snapshot() {
                        Ok(snap) => UsbEv::Snapshot(snap),
                        Err(err) => UsbEv::Err(err),
                    },
                    Err(err) => UsbEv::Err(err),
                },
                Ok(UsbCmd::Set { selector, channel, on, label }) => match usb::set_feature_fast(selector, channel, on) {
                    Ok(true) => UsbEv::Note(format!("{label} is {}.", if on { "on" } else { "off" })),
                    Ok(false) => match usb::set_feature(selector, channel, on) {
                        Ok(snap) => {
                            let _ = ev_tx.send(UsbEv::Note(format!("{label} is {}.", if on { "on" } else { "off" })));
                            UsbEv::Snapshot(snap)
                        }
                        Err(err) => UsbEv::Err(err),
                    },
                    Err(err) => UsbEv::Err(err),
                },
            };
            let _ = ev_tx.send(event);
        }
    });
    (tx, ev_rx)
}

fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = egui::Color32::from_rgb(42, 42, 42);
    visuals.panel_fill = APP_BG;
    visuals.extreme_bg_color = TRACK;
    visuals.faint_bg_color = egui::Color32::from_rgb(40, 40, 40);
    visuals.widgets.noninteractive.bg_fill = egui::Color32::from_rgb(40, 40, 40);
    visuals.widgets.noninteractive.fg_stroke.color = TEXT;
    visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(54, 54, 54);
    visuals.widgets.inactive.fg_stroke.color = TEXT;
    visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(66, 66, 66);
    visuals.widgets.hovered.fg_stroke.color = TEXT;
    visuals.widgets.active.bg_fill = egui::Color32::from_rgb(24, 32, 34);
    visuals.widgets.active.fg_stroke.color = CYAN;
    visuals.selection.bg_fill = egui::Color32::from_rgb(0, 80, 90);
    visuals.selection.stroke.color = CYAN;
    visuals.hyperlink_color = CYAN;
    ctx.set_visuals(visuals);
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.spacing.button_padding = egui::vec2(10.0, 6.0);
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    });
}

fn icon_button(ui: &mut egui::Ui, kind: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::click());
    let painter = ui.painter();
    let color = if response.hovered() { TEXT } else { egui::Color32::from_rgb(210, 210, 210) };
    let center = rect.center();
    if kind == "menu" {
        for step in 0..3 {
            let y = center.y - 6.0 + step as f32 * 6.0;
            painter.hline(egui::Rangef::new(center.x - 8.0, center.x + 8.0), y, egui::Stroke::new(1.6, color));
        }
    } else {
        painter.circle_stroke(center, 6.5, egui::Stroke::new(1.5, color));
        painter.circle_filled(center, 2.0, color);
        for step in 0..8 {
            let angle = step as f32 * std::f32::consts::TAU / 8.0;
            let inner = center + egui::vec2(angle.cos(), angle.sin()) * 8.0;
            let outer = center + egui::vec2(angle.cos(), angle.sin()) * 11.0;
            painter.line_segment([inner, outer], egui::Stroke::new(1.7, color));
        }
    }
    response
}

fn mode_button(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(118.0, 36.0), egui::Sense::click());
    let painter = ui.painter();
    let fill = if selected { egui::Color32::from_rgb(16, 22, 24) } else { egui::Color32::from_rgb(58, 58, 58) };
    painter.rect_filled(rect, 2.0, fill);
    if selected {
        painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.6, CYAN), egui::StrokeKind::Inside);
    }
    let color = if selected { CYAN } else { egui::Color32::from_rgb(214, 214, 214) };
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(14.0), color);
    response
}

fn mix_tab(ui: &mut egui::Ui, title: &str, selected: bool, accent: egui::Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(188.0, 36.0), egui::Sense::click());
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(30, 30, 30));
    }
    let bars = if selected { accent } else { egui::Color32::from_rgb(96, 96, 96) };
    let x = rect.left() + 12.0;
    let y = rect.center().y - 7.0;
    painter.rect_filled(egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(2.0, 14.0)), 0.0, bars);
    painter.rect_filled(egui::Rect::from_min_size(egui::pos2(x + 5.0, y), egui::vec2(2.0, 14.0)), 0.0, bars);
    let color = if selected { accent } else { egui::Color32::from_rgb(150, 150, 150) };
    painter.text(egui::pos2(x + 16.0, rect.center().y), egui::Align2::LEFT_CENTER, title, egui::FontId::proportional(14.0), color);
    response
}

fn preset_chip(ui: &mut egui::Ui, name: &str, dirty: bool) -> egui::Response {
    let label = if dirty { format!("{name} *") } else { name.to_string() };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(168.0, 28.0), egui::Sense::click());
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, egui::Color32::from_rgb(18, 18, 18));
    painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.0, egui::Color32::from_rgb(70, 70, 70)), egui::StrokeKind::Inside);
    painter.text(rect.left_center() + egui::vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(13.0), TEXT);
    painter.text(rect.right_center() - egui::vec2(12.0, 0.0), egui::Align2::CENTER_CENTER, "▾", egui::FontId::proportional(12.0), MUTED);
    response
}

fn gear_tab_button(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(176.0, 36.0), egui::Sense::click());
    let painter = ui.painter();
    let fill = if selected { egui::Color32::from_rgb(32, 32, 32) } else { egui::Color32::from_rgb(62, 62, 62) };
    painter.rect_filled(rect, 2.0, fill);
    if selected {
        painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.5, CYAN), egui::StrokeKind::Inside);
    }
    let color = if selected { CYAN } else { egui::Color32::from_rgb(210, 210, 210) };
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(14.0), color);
    response
}

fn preference_row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_width(520.0);
        ui.label(egui::RichText::new(label).size(14.0).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add);
    });
    ui.add_space(4.0);
    let rect = ui.available_rect_before_wrap();
    ui.painter().hline(egui::Rangef::new(rect.left(), rect.left() + 520.0), ui.cursor().top(), egui::Stroke::new(1.0, egui::Color32::from_rgb(58, 58, 58)));
    ui.add_space(8.0);
}

fn asio_row(ui: &mut egui::Ui, label: &str, tip: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        ui.set_min_width(520.0);
        ui.label(egui::RichText::new(label).size(14.0).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (rect, response) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
            ui.painter().circle_stroke(rect.center(), 8.0, egui::Stroke::new(1.2, CYAN));
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "i", egui::FontId::proportional(11.0), CYAN);
            response.on_hover_text(tip);
            ui.add_space(8.0);
            add(ui);
        });
    });
    ui.add_space(10.0);
}

fn safe_toggle(ui: &mut egui::Ui, on: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(88.0, 28.0), egui::Sense::click());
    let painter = ui.painter();
    painter.rect_stroke(rect, 2.0, egui::Stroke::new(1.4, CYAN), egui::StrokeKind::Inside);
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, if on { "On" } else { "Off" }, egui::FontId::proportional(14.0), TEXT);
    response
}

fn version_line(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.set_min_width(280.0);
        ui.label(egui::RichText::new(label).size(13.0).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::Frame::new().fill(egui::Color32::from_rgb(58, 58, 58)).inner_margin(egui::Margin::symmetric(16, 6)).show(ui, |ui| {
                ui.label(egui::RichText::new(value).size(14.0).color(CYAN));
            });
        });
    });
}

fn column_title(ui: &mut egui::Ui, width: f32, title: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 22.0), egui::Sense::hover());
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, title, egui::FontId::proportional(15.0), TEXT);
}

fn big_readout(ui: &mut egui::Ui, text: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(88.0, 36.0), egui::Sense::hover());
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(28.0), TEXT);
}

fn short_port(name: &str) -> String {
    let name = name.trim();
    if name.is_empty() {
        return "—".into();
    }
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= 22 {
        name.to_string()
    } else {
        format!("{}…", chars.into_iter().take(21).collect::<String>())
    }
}

fn pill(ui: &mut egui::Ui, label: &str, on: bool, enabled: bool, width: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 28.0), egui::Sense::click());
    let painter = ui.painter();
    let fill = if !enabled {
        egui::Color32::from_rgb(42, 42, 42)
    } else if on {
        egui::Color32::from_rgb(24, 36, 40)
    } else {
        egui::Color32::from_rgb(52, 52, 52)
    };
    painter.rect_filled(rect, 4.0, fill);
    if on && enabled {
        painter.rect_stroke(rect, 4.0, egui::Stroke::new(1.2, CYAN), egui::StrokeKind::Inside);
    }
    let color = if !enabled {
        egui::Color32::from_rgb(110, 110, 110)
    } else if on {
        CYAN
    } else {
        egui::Color32::from_rgb(230, 230, 230)
    };
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(12.0), color);
    if enabled { response } else { ui.allocate_response(egui::Vec2::ZERO, egui::Sense::hover()) }
}

fn byte_fader(ui: &mut egui::Ui, value: &mut u8, accent: egui::Color32, height: f32) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(36.0, height), egui::Sense::click_and_drag());
    if response.double_clicked() {
        *value = 64;
    } else if response.dragged() || response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let t = (1.0 - (pos.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
            *value = (t * 127.0).round() as u8;
        }
    }
    let painter = ui.painter();
    let track = egui::Rect::from_center_size(rect.center(), egui::vec2(4.0, rect.height() - 18.0));
    painter.rect_filled(track, 2.0, egui::Color32::from_rgb(16, 16, 16));
    let t = *value as f32 / 127.0;
    let y = track.bottom() - track.height() * t;
    let mut fill = track;
    fill.set_top(y);
    painter.rect_filled(fill, 2.0, accent);
    painter.circle_filled(egui::pos2(track.center().x, y), 7.0, egui::Color32::WHITE);
    painter.circle_stroke(egui::pos2(track.center().x, y), 7.0, egui::Stroke::new(1.0, egui::Color32::from_rgb(30, 30, 30)));
    response.drag_stopped() || response.clicked() || response.double_clicked()
}

fn hw_width(label: &str) -> f32 {
    if label.starts_with('+') { 64.0 } else if label.len() > 5 { 84.0 } else { 72.0 }
}

fn hw_at(ui: &mut egui::Ui, center_x: f32, center_y: f32, label: &str, on: bool, enabled: bool) -> bool {
    let rect = egui::Rect::from_center_size(egui::pos2(center_x, center_y), egui::vec2(hw_width(label), 28.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| hw_button(ui, label, on, enabled).clicked()).inner
}

fn hw_button(ui: &mut egui::Ui, label: &str, on: bool, enabled: bool) -> egui::Response {
    let width = hw_width(label);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 28.0), egui::Sense::click());
    let painter = ui.painter();
    let fill = if !enabled {
        egui::Color32::from_rgb(42, 42, 42)
    } else if on {
        egui::Color32::from_rgb(24, 36, 40)
    } else if label.starts_with('+') {
        egui::Color32::from_rgb(78, 78, 78)
    } else {
        egui::Color32::from_rgb(52, 52, 52)
    };
    painter.rect_filled(rect, 4.0, fill);
    if on && enabled {
        painter.rect_stroke(rect, 4.0, egui::Stroke::new(1.2, CYAN), egui::StrokeKind::Inside);
    }
    let color = if !enabled {
        egui::Color32::from_rgb(110, 110, 110)
    } else if on {
        CYAN
    } else {
        egui::Color32::from_rgb(230, 230, 230)
    };
    painter.text(rect.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(12.0), color);
    if enabled { response } else { ui.allocate_response(egui::Vec2::ZERO, egui::Sense::hover()) }
}

fn icon_badge(ui: &mut egui::Ui, kind: &str) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::hover());
    let painter = ui.painter();
    let center = rect.center();
    let color = egui::Color32::from_rgb(186, 186, 186);
    painter.circle_stroke(center, 15.0, egui::Stroke::new(1.2, color));
    match kind {
        "mic" => {
            painter.circle_stroke(center + egui::vec2(0.0, -3.0), 4.0, egui::Stroke::new(1.3, color));
            painter.vline(center.x, egui::Rangef::new(center.y + 1.0, center.y + 8.0), egui::Stroke::new(1.3, color));
            painter.hline(egui::Rangef::new(center.x - 5.0, center.x + 5.0), center.y + 8.0, egui::Stroke::new(1.3, color));
        }
        "phones" => {
            painter.circle_stroke(center + egui::vec2(-5.0, 1.0), 4.0, egui::Stroke::new(1.3, color));
            painter.circle_stroke(center + egui::vec2(5.0, 1.0), 4.0, egui::Stroke::new(1.3, color));
            painter.line_segment([center + egui::vec2(-5.0, -3.0), center + egui::vec2(5.0, -3.0)], egui::Stroke::new(1.3, color));
        }
        "midi" => {
            painter.circle_stroke(center, 6.5, egui::Stroke::new(1.3, color));
            for step in 0..5 {
                let angle = -1.15 + step as f32 * 0.57;
                painter.circle_filled(center + egui::vec2(angle.cos(), angle.sin()) * 3.6, 1.15, color);
            }
        }
        "loop" => {
            painter.circle_stroke(center, 6.0, egui::Stroke::new(1.3, color));
            painter.text(center, egui::Align2::CENTER_CENTER, "↻", egui::FontId::proportional(12.0), color);
        }
        _ => {
            let screen = egui::Rect::from_center_size(center + egui::vec2(0.0, -2.0), egui::vec2(16.0, 11.0));
            painter.rect_stroke(screen, 1.0, egui::Stroke::new(1.3, color), egui::StrokeKind::Inside);
            painter.vline(center.x, egui::Rangef::new(screen.bottom(), screen.bottom() + 4.0), egui::Stroke::new(1.3, color));
            painter.hline(egui::Rangef::new(center.x - 5.0, center.x + 5.0), screen.bottom() + 4.0, egui::Stroke::new(1.3, color));
        }
    }
}

fn vu_meters(ui: &mut egui::Ui, peaks: &[f32], holds: &[f32], clips: &[bool], orange: f32, red: f32, peak_hold: bool, height: f32) -> bool {
    let bars = peaks.len().max(1);
    let width = 46.0 + bars as f32 * 14.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let painter = ui.painter();
    let scale_w = 26.0;
    let meter_top = rect.top();
    let meter_h = rect.height();
    for label in [0.0_f32, 6.0, 12.0, 18.0, 24.0, 30.0, 36.0, 42.0, 60.0] {
        let y = meter_top + meter_h * (label / 60.0);
        painter.text(egui::pos2(rect.left() + scale_w - 2.0, y), egui::Align2::RIGHT_CENTER, format!("{label:.0}"), egui::FontId::proportional(11.0), MUTED);
        painter.hline(egui::Rangef::new(rect.left() + scale_w, rect.left() + scale_w + 8.0), y, egui::Stroke::new(1.0, egui::Color32::from_rgb(120, 120, 120)));
    }
    let bar_w = 9.0;
    let gap = 5.0;
    for index in 0..bars {
        let x = rect.left() + scale_w + 14.0 + index as f32 * (bar_w + gap);
        let bar = egui::Rect::from_min_size(egui::pos2(x, meter_top), egui::vec2(bar_w, meter_h));
        painter.rect_filled(bar, 1.0, TRACK);
        let db = peak_db(peaks.get(index).copied().unwrap_or(0.0));
        let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
        if frac > 0.004 {
            let mut fill = bar;
            fill.set_top(bar.bottom() - bar.height() * frac);
            painter.rect_filled(fill, 1.0, meter_color(db, orange, red));
        }
        if peak_hold {
            let hold = ((peak_db(holds.get(index).copied().unwrap_or(0.0)) + 60.0) / 60.0).clamp(0.0, 1.0);
            let y = bar.bottom() - bar.height() * hold;
            painter.hline(egui::Rangef::new(bar.left(), bar.right()), y, egui::Stroke::new(2.0, egui::Color32::WHITE));
        }
        if clips.get(index).copied().unwrap_or(false) {
            painter.rect_filled(egui::Rect::from_min_size(bar.left_top(), egui::vec2(bar_w, 3.0)), 0.0, RED);
        }
    }
    response.clicked()
}

const STRIP_W: f32 = 128.0;

fn strip_column_height(fader_h: f32) -> f32 {
    8.0 + 36.0 + 6.0 + 20.0 + 6.0 + 28.0 + 10.0 + 48.0 + 8.0 + fader_h + 8.0 + 20.0 + 6.0 + 28.0 + 8.0
}

fn strip_gap(ui: &mut egui::Ui, height: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, height), egui::Sense::hover());
    ui.painter().vline(
        rect.center().x,
        rect.y_range().shrink(16.0),
        egui::Stroke::new(1.0, egui::Color32::from_rgb(54, 54, 54)),
    );
}

fn link_button(ui: &mut egui::Ui, linked: bool, height: f32, center_y: f32, tip: &str) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(28.0, height), egui::Sense::hover());
    let painter = ui.painter();
    painter.vline(
        rect.center().x,
        rect.y_range().shrink(16.0),
        egui::Stroke::new(1.0, egui::Color32::from_rgb(54, 54, 54)),
    );
    let y = if center_y > 0.0 { center_y } else { rect.top() + height * 0.55 };
    let button = egui::Rect::from_center_size(egui::pos2(rect.center().x, y), egui::vec2(26.0, 18.0));
    painter.rect_filled(button.expand(3.0), 0.0, APP_BG);
    let response = ui.interact(button, ui.id().with("input-link"), egui::Sense::click()).on_hover_text(tip);
    let color = if linked { CYAN } else { egui::Color32::from_rgb(168, 168, 168) };
    let center = button.center();
    painter.circle_stroke(center + egui::vec2(-4.6, 0.0), 4.4, egui::Stroke::new(1.5, color));
    painter.circle_stroke(center + egui::vec2(4.6, 0.0), 4.4, egui::Stroke::new(1.5, color));
    response
}

fn plus_button(ui: &mut egui::Ui) -> egui::Response {
    ui.vertical(|ui| {
        ui.add_space(8.0);
        let (rect, response) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
        ui.painter().rect_filled(rect, 3.0, egui::Color32::from_rgb(48, 48, 48));
        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "+", egui::FontId::proportional(16.0), TEXT);
        response
    }).inner
}

fn x_button(ui: &mut egui::Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::click());
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "×", egui::FontId::proportional(16.0), MUTED);
    response
}

fn channel_knob(ui: &mut egui::Ui, pan: &mut f32, accent: egui::Color32) -> Edit {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(54.0, 48.0), egui::Sense::click_and_drag());
    if response.double_clicked() {
        *pan = 0.0;
    } else if response.dragged() {
        *pan = (*pan - response.drag_delta().y * 0.012).clamp(-1.0, 1.0);
    }
    let painter = ui.painter();
    let center = rect.center();
    let radius = 16.0;
    painter.circle_filled(center, radius, egui::Color32::from_rgb(28, 28, 28));
    painter.circle_stroke(center, radius, egui::Stroke::new(3.0, egui::Color32::from_rgb(48, 48, 48)));
    let start = -2.45_f32;
    let end = 2.45_f32;
    let steps = 36;
    for step in 0..steps {
        let a0 = start + (end - start) * (step as f32 / steps as f32);
        let a1 = start + (end - start) * ((step + 1) as f32 / steps as f32);
        let p0 = center + egui::vec2(a0.sin(), -a0.cos()) * radius;
        let p1 = center + egui::vec2(a1.sin(), -a1.cos()) * radius;
        painter.line_segment([p0, p1], egui::Stroke::new(2.4, accent));
    }
    let angle = pan.clamp(-1.0, 1.0) * 2.15;
    let dot = center + egui::vec2(angle.sin(), -angle.cos()) * (radius - 1.0);
    painter.circle_filled(dot, 3.4, egui::Color32::WHITE);
    Edit { changed: response.dragged() || response.double_clicked(), commit: response.drag_stopped() || response.double_clicked() }
}

fn channel_fader(ui: &mut egui::Ui, db: &mut f32, accent: egui::Color32, height: f32) -> (Edit, egui::Rect) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(36.0, height), egui::Sense::click_and_drag());
    if response.double_clicked() {
        *db = 0.0;
    } else if response.dragged() || response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let t = (1.0 - (pos.y - rect.top()) / rect.height()).clamp(0.0, 1.0);
            *db = -48.0 + t * 54.0;
        }
    }
    let painter = ui.painter();
    let track = egui::Rect::from_center_size(rect.center(), egui::vec2(4.0, rect.height() - 18.0));
    painter.rect_filled(track, 2.0, egui::Color32::from_rgb(16, 16, 16));
    let t = ((*db + 48.0) / 54.0).clamp(0.0, 1.0);
    let y = track.bottom() - track.height() * t;
    let mut fill = track;
    fill.set_top(y);
    painter.rect_filled(fill, 2.0, accent);
    painter.circle_filled(egui::pos2(track.center().x, y), 7.0, egui::Color32::WHITE);
    painter.circle_stroke(egui::pos2(track.center().x, y), 7.0, egui::Stroke::new(1.0, egui::Color32::from_rgb(30, 30, 30)));
    (
        Edit { changed: response.dragged() || response.clicked() || response.double_clicked(), commit: response.drag_stopped() || response.double_clicked() },
        rect,
    )
}

fn mute_mark(ui: &mut egui::Ui, mute: &mut bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(26.0, 20.0), egui::Sense::click());
    if response.clicked() {
        *mute = !*mute;
    }
    let fill = if *mute { RED } else { egui::Color32::from_rgb(58, 58, 58) };
    let fg = if *mute { egui::Color32::WHITE } else { egui::Color32::from_rgb(170, 170, 170) };
    ui.painter().rect_filled(rect, 3.0, fill);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "M", egui::FontId::proportional(12.0), fg);
    response.clicked()
}

fn db_readout(ui: &mut egui::Ui, salt: &str, db: &mut f32) -> bool {
    let id = ui.id().with(salt);
    let focused = ui.memory(|memory| memory.has_focus(id));
    let mut text = if focused {
        ui.data(|data| data.get_temp::<String>(id)).unwrap_or_else(|| format!("{:.1}", *db))
    } else {
        format!("{:.1} dB", *db)
    };
    let response = ui.add(
        egui::TextEdit::singleline(&mut text)
            .id(id)
            .desired_width(72.0)
            .font(egui::FontId::proportional(12.0))
            .align(egui::Align2::CENTER_CENTER)
            .background_color(egui::Color32::TRANSPARENT)
            .text_color(egui::Color32::from_rgb(210, 210, 210)),
    );
    if response.changed() {
        ui.data_mut(|data| data.insert_temp(id, text.clone()));
    }
    if response.lost_focus() {
        ui.data_mut(|data| data.remove::<String>(id));
        let cleaned = text.trim().trim_end_matches("dB").trim_end_matches("db").trim();
        if let Ok(value) = cleaned.parse::<f32>() {
            *db = value.clamp(-48.0, 6.0);
            return true;
        }
    }
    false
}

fn banner(ui: &mut egui::Ui, text: &str) {
    egui::Frame::new()
        .fill(egui::Color32::from_rgb(54, 42, 28))
        .inner_margin(8)
        .corner_radius(4)
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(13.0).color(SAND));
        });
}


fn note_at(rect: egui::Rect, pos: egui::Pos2, whites: &[u8], blacks: &[u8]) -> Option<u8> {
    if !rect.contains(pos) {
        return None;
    }
    let white_w = rect.width() / whites.len() as f32;
    for note in blacks {
        let whites_before = whites.iter().filter(|n| *n < note).count();
        let x = rect.left() + whites_before as f32 * white_w - white_w * 0.3;
        let key = egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(white_w * 0.6, rect.height() * 0.62));
        if key.contains(pos) {
            return Some(*note);
        }
    }
    let index = ((pos.x - rect.left()) / white_w).floor() as usize;
    whites.get(index).copied()
}

fn combo(ui: &mut egui::Ui, salt: &str, selected: &mut String, options: &[String]) {
    egui::ComboBox::from_id_salt(salt).selected_text(if selected.is_empty() { "—" } else { selected.as_str() }).width(220.0).show_ui(ui, |ui| {
        for option in options {
            ui.selectable_value(selected, option.clone(), option);
        }
    });
}

fn gains(db: f32, pan: f32, mute: bool, master_db: f32, master_mute: bool) -> (f32, f32) {
    if mute || master_mute {
        return (0.0, 0.0);
    }
    let lin = 10f32.powf((db + master_db).clamp(-48.0, 6.0) / 20.0).clamp(0.0, 1.5);
    let pan = pan.clamp(-1.0, 1.0);
    let left = lin * if pan > 0.0 { 1.0 - pan } else { 1.0 };
    let right = lin * if pan < 0.0 { 1.0 + pan } else { 1.0 };
    (left, right)
}

fn peak_db(peak: f32) -> f32 {
    if peak < 1e-5 { -60.0 } else { (20.0 * peak.log10()).clamp(-60.0, 6.0) }
}

fn db_text(peak: f32) -> String {
    if peak < 1e-5 { "-inf".into() } else { format!("{:.0} dB", 20.0 * peak.log10()) }
}

fn db_box(ui: &mut egui::Ui, salt: &str, db: &mut f32) -> bool {
    let id = ui.id().with(salt);
    let focused = ui.memory(|memory| memory.has_focus(id));
    let mut text = if focused {
        ui.data(|data| data.get_temp::<String>(id)).unwrap_or_else(|| format!("{:.1}", *db))
    } else {
        format!("{:.1}", *db)
    };
    let response = ui.add(egui::TextEdit::singleline(&mut text).id(id).desired_width(72.0));
    if response.changed() {
        ui.data_mut(|data| data.insert_temp(id, text.clone()));
    }
    if response.lost_focus() {
        ui.data_mut(|data| data.remove::<String>(id));
        let cleaned = text.trim().trim_end_matches("dB").trim_end_matches("db").trim();
        if let Ok(value) = cleaned.parse::<f32>() {
            *db = value.clamp(-48.0, 6.0);
            return true;
        }
    }
    false
}

fn meter_color(db: f32, orange: f32, red: f32) -> egui::Color32 {
    let red = red.max(orange);
    if db >= red { RED } else if db >= orange { ORANGE } else if db >= -18.0 { AMBER } else { GREEN }
}

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("minifuse-control")
}

fn load_config() -> Config {
    let path = config_dir().join("config.json");
    fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

fn save_config(config: &Config) {
    let dir = config_dir();
    let _ = fs::create_dir_all(&dir);
    if let Ok(text) = serde_json::to_string_pretty(config) {
        let _ = fs::write(dir.join("config.json"), text);
    }
}

fn install_desktop() {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return };
    let exe = std::env::current_exe().unwrap_or_else(|_| home.join(".local/bin/minifuse-control"));
    let dir = home.join(".local/share/applications");
    let _ = fs::create_dir_all(&dir);
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=MiniFuse Control\nGenericName=Audio Interface Control\nComment=Inputs, mixes, and MIDI for the Arturia MiniFuse\nExec={}\nIcon=audio-card\nTerminal=false\nCategories=AudioVideo;Audio;Midi;\nStartupWMClass=minifuse-control\n",
        exe.display()
    );
    let _ = fs::write(dir.join("minifuse-control.desktop"), text);
}
