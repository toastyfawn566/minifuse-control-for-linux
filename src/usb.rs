//! MiniFuse discovery and the published USB feature protocol.
//!
//! Hardware toggles are one class control transfer on interface 0:
//!
//!     bmRequestType 0x21 (set) or 0xA1 (get)
//!     bRequest 0x22 (set) or 0xA2 (get)
//!     wIndex 0
//!     wValue = (selector << 8) | channel
//!     payload 01 00 = on, 00 00 = off
//!
//! Interface 0 is owned by snd-usb-audio while the card is streaming. A control
//! transfer needs that interface, so the driver is disconnected for the few
//! milliseconds of the transfer and then probed again. Disconnecting every
//! audio interface and attaching interface 0 brings playback and capture back.
//! A port reset is not used: on this kernel it drops the playback device.

use std::fs::{self, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub const VENDOR: u16 = 0x1C75;

const SET_REQUEST: u8 = 0x22;
const GET_REQUEST: u8 = 0xA2;

#[derive(Clone, Copy)]
pub struct Model {
    pub name: &'static str,
    pub installer: bool,
    pub inst_channels: u8,
    pub phantom: Option<u8>,
    pub direct: Option<u8>,
}

pub fn model_for(product: u16) -> Option<Model> {
    Some(match product {
        0xAF80 => Model { name: "MiniFuse 1", installer: false, inst_channels: 1, phantom: Some(0x04), direct: Some(0x05) },
        0xAF82 => Model { name: "MiniFuse 1", installer: true, inst_channels: 1, phantom: Some(0x04), direct: Some(0x05) },
        0xAF90 => Model { name: "MiniFuse 2", installer: false, inst_channels: 2, phantom: Some(0x04), direct: Some(0x05) },
        0xAF92 => Model { name: "MiniFuse 2", installer: true, inst_channels: 2, phantom: Some(0x04), direct: Some(0x05) },
        0xAF70 => Model { name: "MiniFuse 4", installer: false, inst_channels: 2, phantom: Some(0x03), direct: None },
        _ => return None,
    })
}

/// bcdDevice nibbles. 0x0150 is firmware 1.5.0.
pub fn firmware(bcd: u16) -> String {
    format!("{}.{}.{}", (bcd >> 8) & 0x0F, (bcd >> 4) & 0x0F, bcd & 0x0F)
}

#[derive(Clone)]
pub struct DeviceInfo {
    pub sysfs: String,
    pub product: u16,
    pub bcd_device: u16,
    pub product_name: String,
    pub serial: String,
    pub bus: u8,
    pub address: u8,
    pub model: Model,
    pub card_index: Option<u32>,
    pub card_id: Option<String>,
}

impl DeviceInfo {
    pub fn firmware(&self) -> String {
        firmware(self.bcd_device)
    }

    pub fn usb_id(&self) -> String {
        format!("1c75:{:04x}", self.product)
    }
}

#[derive(Clone, Copy, Default)]
pub struct Features {
    pub inst: [Option<bool>; 2],
    pub phantom: Option<bool>,
    pub direct: Option<bool>,
}

#[derive(Clone)]
pub struct Snapshot {
    pub device: DeviceInfo,
    pub features: Features,
    pub playback_pcm: bool,
    pub driver_bound: bool,
    pub recovered: bool,
}

pub fn list_devices() -> Vec<DeviceInfo> {
    let root = Path::new("/sys/bus/usb/devices");
    let mut found = Vec::new();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(_) => return found,
    };
    for entry in entries.flatten() {
        let node = entry.path();
        if read_trim(&node.join("idVendor")).to_ascii_lowercase() != "1c75" {
            continue;
        }
        let Ok(product) = u16::from_str_radix(&read_trim(&node.join("idProduct")), 16) else {
            continue;
        };
        let Some(model) = model_for(product) else { continue };
        let Ok(bcd) = u16::from_str_radix(&read_trim(&node.join("bcdDevice")), 16) else {
            continue;
        };
        let Ok(bus) = read_trim(&node.join("busnum")).parse::<u8>() else { continue };
        let Ok(address) = read_trim(&node.join("devnum")).parse::<u8>() else { continue };
        let card_index = card_index(&node);
        found.push(DeviceInfo {
            sysfs: node.to_string_lossy().to_string(),
            product,
            bcd_device: bcd,
            product_name: {
                let name = read_trim(&node.join("product"));
                if name.is_empty() { model.name.to_string() } else { name }
            },
            serial: clean_serial(&read_trim(&node.join("serial"))),
            bus,
            address,
            model,
            card_id: card_index.and_then(card_id),
            card_index,
        });
    }
    found.sort_by_key(|d| (d.model.installer, d.bus, d.address));
    found
}

pub fn playback_present(card_index: Option<u32>) -> bool {
    let Some(index) = card_index else { return false };
    fs::read_to_string(format!("/proc/asound/card{index}/stream0"))
        .map(|text| text.contains("Playback:"))
        .unwrap_or(false)
}

pub fn read_snapshot() -> Result<Snapshot, String> {
    let device = primary_device().ok_or_else(|| "No MiniFuse is connected.".to_string())?;
    if device.model.installer {
        return Ok(Snapshot {
            playback_pcm: false,
            driver_bound: driver_bound(&device),
            recovered: false,
            device,
            features: Features::default(),
        });
    }
    let (sources, sinks) = release_pipewire();
    let features = with_control(&device, |fd| read_all(fd, &device));
    restore_pipewire(&sources, &sinks);
    let features = features?;
    let device = primary_device().unwrap_or(device);
    Ok(Snapshot {
        playback_pcm: playback_present(device.card_index),
        driver_bound: driver_bound(&device),
        features,
        recovered: false,
        device,
    })
}

/// Ask the kernel helper to flip a switch. This leaves the sound driver attached,
/// so the microphone stays open. Missing helper is `Ok(false)`.
pub fn set_feature_fast(selector: u8, channel: u8, on: bool) -> Result<bool, String> {
    let mut file = match OpenOptions::new().write(true).open("/dev/minifuse_cmd") {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(format!("The MiniFuse helper is there but would not open ({err}).")),
    };
    let value = ((selector as u16) << 8) | channel as u16;
    let line = format!("{value:x} {}\n", u8::from(on));
    std::io::Write::write_all(&mut file, line.as_bytes())
        .map_err(|err| format!("The MiniFuse did not accept that switch ({err})."))?;
    Ok(true)
}

/// Read the four switches through the kernel helper. `Ok(None)` means the
/// helper is not installed, and the caller should leave the sound driver alone.
pub fn read_helper() -> Result<Option<Features>, String> {
    let mut file = match std::fs::File::open("/dev/minifuse_cmd") {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("The MiniFuse helper is there but would not open ({err}).")),
    };
    let mut text = String::new();
    std::io::Read::read_to_string(&mut file, &mut text)
        .map_err(|err| format!("The MiniFuse helper did not answer ({err})."))?;
    let mut parts = text.split_whitespace();
    let inst0 = parts.next();
    let inst1 = parts.next();
    let phantom = parts.next();
    let direct = parts.next();
    match (inst0, inst1, phantom, direct, parts.next()) {
        (Some(inst0), Some(inst1), Some(phantom), Some(direct), None) => Ok(Some(Features {
            inst: [helper_bit(inst0)?, helper_bit(inst1)?],
            phantom: helper_bit(phantom)?,
            direct: helper_bit(direct)?,
        })),
        _ => Err("The MiniFuse helper returned a switch line this app does not understand.".into()),
    }
}

fn helper_bit(token: &str) -> Result<Option<bool>, String> {
    match token {
        "1" => Ok(Some(true)),
        "0" => Ok(Some(false)),
        "-" => Ok(None),
        _ => Err("The MiniFuse helper returned a switch line this app does not understand.".into()),
    }
}

pub fn set_feature(selector: u8, channel: u8, on: bool) -> Result<Snapshot, String> {
    let device = primary_device().ok_or_else(|| "No MiniFuse is connected.".to_string())?;
    if device.model.installer {
        return Err("The MiniFuse is in installer mode, so hardware switches are not available.".into());
    }
    // PipeWire has to close the card before the driver steps aside, or it
    // reports a missing device. The mic is quiet only while that happens.
    let saved_sink = pactl_line(&["get-default-sink"]);
    let saved_source = pactl_line(&["get-default-source"]);
    let (sources, sinks) = release_pipewire();
    let features = with_control(&device, |fd| {
        write_feature(fd, selector, channel, on)?;
        read_all(fd, &device)
    });
    restore_pipewire(&sources, &sinks);
    restore_default("sink", &saved_sink);
    restore_default("source", &saved_source);
    let features = features?;
    let device = primary_device().unwrap_or(device);
    let got = feature_value(&features, &device, selector, channel);
    if got != Some(on) {
        return Err(format!(
            "The MiniFuse did not keep that switch {}.",
            if on { "on" } else { "off" }
        ));
    }
    Ok(Snapshot {
        playback_pcm: playback_present(device.card_index),
        driver_bound: driver_bound(&device),
        recovered: false,
        features,
        device,
    })
}

fn feature_value(features: &Features, device: &DeviceInfo, selector: u8, channel: u8) -> Option<bool> {
    if selector == 0 && channel < 2 {
        return features.inst[channel as usize];
    }
    if device.model.phantom == Some(selector) {
        return features.phantom;
    }
    if device.model.direct == Some(selector) {
        return features.direct;
    }
    None
}

fn pactl_line(args: &[&str]) -> String {
    Command::new("/usr/bin/pactl")
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_default()
}

fn pactl_ok(args: &[&str]) -> bool {
    Command::new("/usr/bin/pactl")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn minifuse_nodes(kind: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in pactl_line(&["list", "short", kind]).lines() {
        let Some(name) = line.split_whitespace().nth(1) else { continue };
        let lower = name.to_ascii_lowercase();
        if lower.contains("mfcc_") || lower.ends_with(".monitor") {
            continue;
        }
        if !(lower.contains("minifuse") || lower.contains("arturia")) {
            continue;
        }
        let wanted = if kind == "sources" { "input" } else { "output" };
        if lower.contains(wanted) {
            names.push(name.to_string());
        }
    }
    names
}

fn release_pipewire() -> (Vec<String>, Vec<String>) {
    let sources = minifuse_nodes("sources");
    let sinks = minifuse_nodes("sinks");
    for name in &sources {
        let _ = pactl_ok(&["suspend-source", name, "1"]);
    }
    for name in &sinks {
        let _ = pactl_ok(&["suspend-sink", name, "1"]);
    }
    thread::sleep(Duration::from_millis(20));
    (sources, sinks)
}

fn restore_pipewire(sources: &[String], sinks: &[String]) {
    let start = Instant::now();
    let mut source_back = sources.is_empty();
    let mut sink_back = sinks.is_empty();
    while start.elapsed() < Duration::from_millis(450) && (!source_back || !sink_back) {
        if !source_back {
            source_back = sources.iter().all(|name| pactl_ok(&["suspend-source", name, "0"]));
        }
        if !sink_back {
            sink_back = sinks.iter().all(|name| pactl_ok(&["suspend-sink", name, "0"]));
        }
        if source_back && sink_back {
            return;
        }
        thread::sleep(Duration::from_millis(15));
    }
}

fn restore_default(kind: &str, saved: &str) {
    if saved.is_empty() {
        return;
    }
    let current = pactl_line(&[format!("get-default-{kind}").as_str()]);
    if current == saved || current.is_empty() {
        return;
    }
    let stolen = current.contains("mfcc_")
        || (current.to_ascii_lowercase().contains("minifuse") && !saved.to_ascii_lowercase().contains("minifuse"));
    if stolen {
        let _ = pactl_ok(&[&format!("set-default-{kind}"), saved]);
    }
}

fn primary_device() -> Option<DeviceInfo> {
    let devices = list_devices();
    devices.iter().find(|d| !d.model.installer).cloned().or_else(|| devices.into_iter().next())
}

const USBDEVFS_CONTROL: libc::c_ulong = 0xc018_5500;
const USBDEVFS_CLAIMINTERFACE: libc::c_ulong = 0x8004_550f;
const USBDEVFS_RELEASEINTERFACE: libc::c_ulong = 0x8004_5510;
const USBDEVFS_IOCTL: libc::c_ulong = 0xc010_5512;
const USBDEVFS_DISCONNECT: i32 = 0x5516;
const USBDEVFS_CONNECT: i32 = 0x5517;

#[repr(C)]
struct CtrlTransfer {
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
    timeout: u32,
    data: *mut u8,
}

#[repr(C)]
struct InterfaceIoctl {
    ifno: i32,
    ioctl_code: i32,
    data: *mut libc::c_void,
}

fn with_control<T>(device: &DeviceInfo, body: impl FnOnce(i32) -> Result<T, String>) -> Result<T, String> {
    let node = format!("/dev/bus/usb/{:03}/{:03}", device.bus, device.address);
    let file = OpenOptions::new().read(true).write(true).open(&node).map_err(|err| {
        format!("Cannot open the MiniFuse ({err}). USB control needs a device node writable by the audio group.")
    })?;
    let fd = file.as_raw_fd();
    for iface in [4, 3, 2, 1, 0] {
        let _ = interface_ioctl(fd, iface, USBDEVFS_DISCONNECT);
    }
    claim_interface(fd)?;
    let result = body(fd);
    let _ = release_interface(fd);
    let mut attached = false;
    for _ in 0..8 {
        let rc = interface_ioctl(fd, 0, USBDEVFS_CONNECT);
        if rc == 1 || driver_bound(device) {
            attached = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    if !driver_bound_iface(device, 1) {
        let _ = interface_ioctl(fd, 1, USBDEVFS_CONNECT);
    }
    if !driver_bound_iface(device, 2) {
        let _ = interface_ioctl(fd, 2, USBDEVFS_CONNECT);
    }
    let _ = interface_ioctl(fd, 3, USBDEVFS_CONNECT);
    let _ = interface_ioctl(fd, 4, USBDEVFS_CONNECT);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(250) {
        if driver_bound(device) && playback_present(device.card_index) {
            attached = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    if !attached {
        return Err("The MiniFuse audio driver did not come back.".into());
    }
    result
}

fn interface_ioctl(fd: i32, iface: i32, code: i32) -> i32 {
    let ctrl = InterfaceIoctl { ifno: iface, ioctl_code: code, data: std::ptr::null_mut() };
    unsafe { libc::ioctl(fd, USBDEVFS_IOCTL, &ctrl) }
}

fn claim_interface(fd: i32) -> Result<(), String> {
    let mut iface: u32 = 0;
    let rc = unsafe { libc::ioctl(fd, USBDEVFS_CLAIMINTERFACE, &mut iface) };
    if rc < 0 {
        Err(format!("Could not claim the MiniFuse control interface ({}).", std::io::Error::last_os_error()))
    } else {
        Ok(())
    }
}

fn release_interface(fd: i32) -> Result<(), String> {
    let mut iface: u32 = 0;
    let rc = unsafe { libc::ioctl(fd, USBDEVFS_RELEASEINTERFACE, &mut iface) };
    if rc < 0 { Err(std::io::Error::last_os_error().to_string()) } else { Ok(()) }
}

fn control(fd: i32, request_type: u8, request: u8, value: u16, data: &mut [u8]) -> Result<usize, String> {
    let mut xfer = CtrlTransfer {
        request_type,
        request,
        value,
        index: 0,
        length: data.len() as u16,
        timeout: 400,
        data: data.as_mut_ptr(),
    };
    let rc = unsafe { libc::ioctl(fd, USBDEVFS_CONTROL, &mut xfer) };
    if rc < 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EPIPE) {
            return Ok(0);
        }
        Err(format!("USB control failed ({err})."))
    } else {
        Ok(rc as usize)
    }
}

fn write_feature(fd: i32, selector: u8, channel: u8, on: bool) -> Result<(), String> {
    let value = ((selector as u16) << 8) | channel as u16;
    let mut payload = [u8::from(on), 0];
    let wrote = control(fd, 0x21, SET_REQUEST, value, &mut payload)?;
    if wrote != 2 {
        return Err(format!("The MiniFuse accepted {wrote} of 2 bytes."));
    }
    Ok(())
}

fn read_all(fd: i32, device: &DeviceInfo) -> Result<Features, String> {
    let mut features = Features::default();
    for channel in 0..device.model.inst_channels {
        features.inst[channel as usize] = read_feature(fd, 0, channel)?;
    }
    if let Some(selector) = device.model.phantom {
        features.phantom = read_feature(fd, selector, 0)?;
    }
    if let Some(selector) = device.model.direct {
        features.direct = read_feature(fd, selector, 0)?;
    }
    Ok(features)
}

fn read_feature(fd: i32, selector: u8, channel: u8) -> Result<Option<bool>, String> {
    let value = ((selector as u16) << 8) | channel as u16;
    let mut buf = [0u8; 2];
    let n = control(fd, 0xA1, GET_REQUEST, value, &mut buf)?;
    if n >= 1 && buf[0] <= 1 {
        Ok(Some(buf[0] == 1))
    } else {
        Ok(None)
    }
}

pub fn driver_bound(device: &DeviceInfo) -> bool {
    driver_bound_iface(device, 0)
}

fn driver_bound_iface(device: &DeviceInfo, iface: u8) -> bool {
    let path = PathBuf::from(&device.sysfs);
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    let Some(parent) = path.parent() else { return false };
    parent.join(format!("{name}:1.{iface}")).join("driver").exists()
}

fn card_index(device: &Path) -> Option<u32> {
    let name = device.file_name()?.to_str()?;
    let root = device.parent()?;
    for entry in fs::read_dir(root).ok()?.flatten() {
        let iface = entry.file_name();
        let iface = iface.to_str()?;
        if !iface.starts_with(&format!("{name}:")) {
            continue;
        }
        let sound = entry.path().join("sound");
        let Ok(cards) = fs::read_dir(sound) else { continue };
        for card in cards.flatten() {
            let card_name = card.file_name();
            let card_name = card_name.to_str().unwrap_or("");
            if let Some(index) = card_name.strip_prefix("card") {
                if let Ok(index) = index.parse() {
                    return Some(index);
                }
            }
        }
    }
    None
}

fn card_id(index: u32) -> Option<String> {
    let text = fs::read_to_string("/proc/asound/cards").ok()?;
    for line in text.lines() {
        let line = line.trim();
        let mut parts = line.split_whitespace();
        if parts.next() == Some(&index.to_string()) {
            let id = parts.next()?.trim_matches('[').trim_matches(']');
            if !id.is_empty() {
                return Some(id.to_string());
            }
        }
    }
    None
}

fn clean_serial(raw: &str) -> String {
    raw.chars()
        .take_while(|ch| ch.is_ascii() && (ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_'))
        .collect()
}

fn read_trim(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default().trim().trim_matches('\0').to_string()
}

#[cfg(test)]
mod tests {
    use super::firmware;

    #[test]
    fn firmware_nibble_encoding() {
        assert_eq!(firmware(0x0150), "1.5.0");
        assert_eq!(firmware(0x0100), "1.0.0");
    }

    #[test]
    fn usb_ioctl_layouts_match_the_kernel() {
        assert_eq!(std::mem::size_of::<super::CtrlTransfer>(), 24);
        assert_eq!(std::mem::size_of::<super::InterfaceIoctl>(), 16);
    }
}
