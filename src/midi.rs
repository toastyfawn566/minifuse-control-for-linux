//! ALSA MIDI from the app: keyboard, CC, clock, sysex, and thru.

use std::sync::mpsc::{self, Receiver};
use std::time::Instant;

use midir::{MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};

pub struct Engine {
    output: Option<MidiOutputConnection>,
    input: Option<MidiInputConnection<()>>,
    incoming: Receiver<Vec<u8>>,
    pub input_name: String,
    pub output_name: String,
    clock_on: bool,
    last_clock: Instant,
}

impl Engine {
    pub fn new() -> Self {
        let (_tx, incoming) = mpsc::channel();
        Self {
            output: None,
            input: None,
            incoming,
            input_name: String::new(),
            output_name: String::new(),
            clock_on: false,
            last_clock: Instant::now(),
        }
    }

    pub fn input_ports() -> Vec<String> {
        let Ok(input) = MidiInput::new("MiniFuse Control scan") else { return Vec::new() };
        input.ports().iter().filter_map(|port| input.port_name(port).ok()).collect()
    }

    pub fn output_ports() -> Vec<String> {
        let Ok(output) = MidiOutput::new("MiniFuse Control scan") else { return Vec::new() };
        output.ports().iter().filter_map(|port| output.port_name(port).ok()).collect()
    }

    pub fn connect_input(&mut self, name: &str) -> Result<(), String> {
        self.input = None;
        self.input_name.clear();
        if name.is_empty() {
            return Ok(());
        }
        let input = MidiInput::new("MiniFuse Control Center").map_err(|e| e.to_string())?;
        let port = input
            .ports()
            .into_iter()
            .find(|port| input.port_name(port).ok().as_deref() == Some(name))
            .ok_or_else(|| format!("MIDI input {name} is gone."))?;
        let (tx, rx) = mpsc::channel();
        let connection = input
            .connect(&port, "Control", move |_stamp, message, _| {
                let _ = tx.send(message.to_vec());
            }, ())
            .map_err(|e| e.to_string())?;
        self.input = Some(connection);
        self.incoming = rx;
        self.input_name = name.to_string();
        Ok(())
    }

    pub fn connect_output(&mut self, name: &str) -> Result<(), String> {
        self.output = None;
        self.output_name.clear();
        if name.is_empty() {
            return Ok(());
        }
        let output = MidiOutput::new("MiniFuse Control Center").map_err(|e| e.to_string())?;
        let port = output
            .ports()
            .into_iter()
            .find(|port| output.port_name(port).ok().as_deref() == Some(name))
            .ok_or_else(|| format!("MIDI output {name} is gone."))?;
        let connection = output.connect(&port, "Control").map_err(|e| e.to_string())?;
        self.output = Some(connection);
        self.output_name = name.to_string();
        Ok(())
    }

    pub fn poll(&mut self) -> Vec<Vec<u8>> {
        let mut messages = Vec::new();
        while let Ok(message) = self.incoming.try_recv() {
            messages.push(message);
        }
        messages
    }

    pub fn same_port(&self) -> bool {
        !self.input_name.is_empty() && self.input_name == self.output_name
    }

    pub fn send(&mut self, message: &[u8]) -> Result<(), String> {
        let output = self.output.as_mut().ok_or_else(|| "Choose a MIDI output.".to_string())?;
        output.send(message).map_err(|e| e.to_string())
    }

    pub fn note_on(&mut self, channel: u8, note: u8, velocity: u8) -> Result<(), String> {
        self.send(&[0x90 | (channel & 0x0F), note & 0x7F, velocity & 0x7F])
    }

    pub fn note_off(&mut self, channel: u8, note: u8) -> Result<(), String> {
        self.send(&[0x80 | (channel & 0x0F), note & 0x7F, 0])
    }

    pub fn control(&mut self, channel: u8, controller: u8, value: u8) -> Result<(), String> {
        self.send(&[0xB0 | (channel & 0x0F), controller & 0x7F, value & 0x7F])
    }

    pub fn program(&mut self, channel: u8, program: u8) -> Result<(), String> {
        self.send(&[0xC0 | (channel & 0x0F), program & 0x7F])
    }

    pub fn pitch_bend(&mut self, channel: u8, value: i16) -> Result<(), String> {
        let centered = (value.clamp(-8192, 8191) + 8192) as u16;
        self.send(&[0xE0 | (channel & 0x0F), (centered & 0x7F) as u8, (centered >> 7) as u8])
    }

    pub fn realtime(&mut self, status: u8) -> Result<(), String> {
        self.send(&[status])
    }

    pub fn panic(&mut self, channel: Option<u8>) -> Result<(), String> {
        let channels: Vec<u8> = match channel {
            Some(channel) => vec![channel],
            None => (0..16).collect(),
        };
        for channel in channels {
            self.control(channel, 120, 0)?;
            self.control(channel, 123, 0)?;
        }
        Ok(())
    }

    pub fn set_clock(&mut self, on: bool) {
        self.clock_on = on;
        self.last_clock = Instant::now();
    }

    pub fn clock_tick(&mut self, bpm: f32) {
        if !self.clock_on {
            return;
        }
        let interval = std::time::Duration::from_secs_f32((60.0 / bpm.clamp(20.0, 300.0)) / 24.0);
        if self.last_clock.elapsed() >= interval {
            self.last_clock = std::time::Instant::now();
            let _ = self.realtime(0xF8);
        }
    }
}

pub fn input_connected() -> bool {
    link_present("Connected From")
}

pub fn output_connected() -> bool {
    link_present("Connecting To")
}

fn link_present(marker: &str) -> bool {
    let Ok(output) = std::process::Command::new("aconnect").arg("-l").output() else {
        return false;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut in_app = false;
    for line in text.lines() {
        if line.starts_with("client ") {
            in_app = line.contains("MiniFuse Control Center");
            continue;
        }
        if in_app && line.contains(marker) {
            return true;
        }
    }
    false
}

pub fn parse_sysex(text: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    for token in text.split_whitespace() {
        let token = token.trim_start_matches("0x").trim_start_matches("0X");
        let value = u8::from_str_radix(token, 16).map_err(|_| format!("{token} is not a hex byte."))?;
        bytes.push(value);
    }
    if bytes.first() != Some(&0xF0) || bytes.last() != Some(&0xF7) {
        return Err("SysEx has to start with F0 and end with F7.".into());
    }
    Ok(bytes)
}

pub fn describe(message: &[u8]) -> String {
    if message.is_empty() {
        return "empty".into();
    }
    let status = message[0];
    let kind = status & 0xF0;
    let channel = (status & 0x0F) + 1;
    match kind {
        0x80 if message.len() >= 3 => format!("note off ch{channel} {}", note_name(message[1])),
        0x90 if message.len() >= 3 && message[2] == 0 => format!("note off ch{channel} {}", note_name(message[1])),
        0x90 if message.len() >= 3 => format!("note {} ch{channel} vel {}", note_name(message[1]), message[2]),
        0xB0 if message.len() >= 3 => format!("CC{} ch{channel} = {}", message[1], message[2]),
        0xC0 if message.len() >= 2 => format!("program {} ch{channel}", message[1]),
        0xE0 if message.len() >= 3 => format!("bend ch{channel}"),
        0xF0 => "sysex".into(),
        0xF8 => "clock".into(),
        0xFA => "start".into(),
        0xFB => "continue".into(),
        0xFC => "stop".into(),
        _ => message.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "),
    }
}

pub fn note_name(note: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!("{}{}", NAMES[(note % 12) as usize], note as i16 / 12 - 1)
}

#[cfg(test)]
mod tests {
    use super::parse_sysex;

    #[test]
    fn sysex_round_trip_shape() {
        let bytes = parse_sysex("F0 7E 7F 06 01 F7").unwrap();
        assert_eq!(bytes, vec![0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7]);
    }
}
