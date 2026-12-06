# MiniFuse Control

A small Linux control center for the Arturia MiniFuse 1, 2, and 4. It talks to the interface over USB, builds the recordable mixes in PipeWire, and sends and receives MIDI.

The wordmark is sand on a dark window. It is not Arturia's logo, and this app is not published by Arturia.

## What it controls

- Instrument inputs and direct-mono, which is the same switch as the front-panel button
- +48 V phantom, only after a confirmation. The command line will not turn phantom on
- Input meters, including the hardware loopback return on channels 3 and 4
- Three mixes: Monitor & Phones, Loopback 3/4, and a software Loopback 5/6
- MIDI keyboard, CC, program change, pitch bend, system exclusive, clock, transport, thru, and panic
- CC 102, 103, and 105 map to inst 1, inst 2, and direct mono. CC 104 moves phantom only while Arm phantom is on

Speaker and headphone blend of the analog inputs is still the knob on the interface. The Monitor mix starts with its input send muted so the app does not add a second copy on top of that knob. Computer audio for the mixes should be played into the MiniFuse-Playback device.

## Firmware

The running version is shown from the USB device descriptor. This app does not write firmware. That protocol is unpublished, and a bad write can brick the interface. Update firmware from Arturia's Windows or macOS control center.

## Build

```sh
cargo build --release
install -Dm755 target/release/minifuse-control ~/.local/bin/minifuse-control
```

The binary also installs a menu entry the first time it runs. USB control needs the usbfs node writable by the `audio` group. If opening the device fails, run `install-permissions.sh` and replug the interface.

## Playback and PipeWire

Changing a switch asks PipeWire to let go of the card, sends the command, and hands the card back. The microphone goes quiet for that moment. PipeWire is not left looking at a missing device. This app does not install a kernel module, and it does not change Secure Boot. The app does not reset the USB port.

Meters listen through PipeWire, so another program can record the MiniFuse at the same time. Hardware buttons update the window immediately. The system default output is not changed.
