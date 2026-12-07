# MiniFuse Control for Linux

An alternative to the MiniFuse Control Center for Linux, with MIDI control and extra everyday features.

The sand wordmark is not Arturia's logo, and this app is not published by Arturia.

<p align="center">
  <a href="https://buymeacoffee.com/toastyfawn566"><img src="https://cdn.buymeacoffee.com/buttons/v2/default-yellow.png" alt="Buy Me a Coffee" height="48"></a>
</p>

## Download

Grab the AppImage, mark it executable, and run it:

[MiniFuse-Control-x86_64.AppImage](MiniFuse-Control-x86_64.AppImage)

```sh
chmod +x MiniFuse-Control-x86_64.AppImage
./MiniFuse-Control-x86_64.AppImage
```

It needs 64-bit Linux with glibc 2.43 or newer, PipeWire, and your user in the `audio` group. Current Arch and CachyOS qualify. If a switch cannot open the interface, run `install-permissions.sh` and plug the MiniFuse in again.

You can also build it yourself:

```sh
cargo build --release
install -Dm755 target/release/minifuse-control ~/.local/bin/minifuse-control
```

The program writes a menu entry the first time it runs.

## Optional helper

The download works without this. Switches still work. Two things need the helper in [`kmod/`](kmod/README.md):

- A press on the MiniFuse moves that switch in the window.
- A click in the app leaves the microphone open, instead of going quiet for about a second.

It is a small kernel module. Each computer builds and signs its own, so Secure Boot stays on. The signing key is not in this repository. People who only run the AppImage can skip it.

Open the menu in the app and choose Updates. That window says whether the helper is installed. If it is missing, Install helper asks for your password and runs the installer.

From a git checkout, after installing the kernel headers, `dkms`, `openssl`, and `mokutil`:

```sh
sudo ./kmod/install-helper.sh
```

From the AppImage:

```sh
sudo ./MiniFuse-Control-x86_64.AppImage --install-helper
```

Quit the app and open it again. Full steps, including what to do when a blue enrollment screen does or does not appear, are in [kmod/README.md](kmod/README.md).

## A new MiniFuse

A unit that has never been opened still shows up as Arturia's installer drive. Switches, the mixer, and the DIN MIDI port stay unavailable until it enumerates as the audio interface. This app does not register the unit or make that switch.

Plug it into Windows, install MiniFuse Control Center from that drive, and run the Windows app once with the MiniFuse connected. Unplug it afterward and it is ready here. The macOS Control Center does the same one-time step. A unit that already works as an audio interface on another computer can skip it.

## Screenshots

![Inputs](docs/inputs.png)
![Outputs](docs/outputs.png)
![MIDI](docs/midi.png)
![Preferences](docs/preferences.png)
![Sample rate](docs/asio.png)
![Firmware](docs/firmware.png)
![Menu](docs/menu.png)

## What it controls

- Instrument inputs and direct monitor, the same switch as the button on the unit
- +48 V phantom, only after a confirmation. Nothing turns phantom on by itself
- Input meters, including the hardware loopback return on channels 3 and 4
- Three mixes: Monitor & Phones, Loopback 3/4, and a software Loopback 5/6
- Saved mix profiles, a percentage window scale, more languages, and shortcuts you can change
- MIDI keyboard, CC, program change, pitch bend, system exclusive, clock, transport, thru, and panic
- CC 102, 103, and 105 map to inst 1, inst 2, and direct monitor. CC 104 moves phantom only while ARM 48V is on

The knob on the interface still blends the analog inputs with playback. Monitor starts with its input sends muted so the app does not add a second copy of that blend. Play computer audio for the mixes into MiniFuse Playback.

## Firmware

The running version is shown from the USB device descriptor. This app does not write firmware. Update firmware from Arturia's Windows or macOS control center.

## Playback and PipeWire

Without the optional helper, changing a switch asks PipeWire to let go of the card, sends the command, and hands the card back. The microphone goes quiet for that moment. With the helper installed, that gap does not happen. Meters listen through PipeWire, so another program can record the MiniFuse at the same time. The system default output is not changed. The app does not turn Secure Boot off.
