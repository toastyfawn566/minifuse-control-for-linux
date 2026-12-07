# Optional kernel helper

The app works without this. Install it when you want the last two pieces:

- Pressing a button on the MiniFuse moves that switch in the window.
- Clicking a switch in the app leaves the microphone open. Without the helper, the mic goes quiet for about a second.

The helper is a small kernel module. It reads and sets the four switches this app already uses: instrument 1, instrument 2, +48 V phantom, and direct monitor. It talks only to a MiniFuse. The device node is `/dev/minifuse_cmd`, owned by root and the `audio` group.

A program running as a user in the `audio` group can flip those switches, including phantom. The app still asks before it turns phantom on. The helper does not open a network port, and it does not change disk encryption or Secure Boot.

The built module is not in this repository. Each computer builds and signs its own. A prebuilt module would not be trusted under Secure Boot on someone else's machine.

## What you need

- The headers package for the kernel you are running (`uname -r`)
- `openssl`
- `mokutil` when Secure Boot is on
- `dkms` if you want a kernel update to rebuild the helper for you
- Your user in the `audio` group

Arch and CachyOS:

```sh
sudo pacman -S dkms openssl mokutil
```

Debian and Ubuntu:

```sh
sudo apt install dkms openssl mokutil "linux-headers-$(uname -r)"
```

Fedora:

```sh
sudo dnf install dkms openssl mokutil kernel-devel
```

On Arch-family systems the header package name follows the kernel, such as `linux-headers` or `linux-cachyos-headers`. Install the one that matches `uname -r`.

## Install from the app

Open the menu and choose Updates. The window says whether the helper is installed. If it is missing, Install helper asks for your password and runs the same installer as the commands below.

## Install from a git checkout

From the repository root:

```sh
sudo ./kmod/install-helper.sh
```

## Install from the AppImage

```sh
sudo ./MiniFuse-Control-x86_64.AppImage --install-helper
```

## After it installs

Quit MiniFuse Control and open it again.

The helper is working when this file exists:

```sh
ls -l /dev/minifuse_cmd
```

Secure Boot stays on. On some computers the script asks for a one-time password, then the next boot shows a blue screen. Choose **Enroll MOK**, then **Continue**, then **Yes**, and type that password. That password is only for that screen. It does not replace your disk passphrase or your firmware password.

Limine, and some other bootloaders, do not show that screen. The script loads the module anyway when the kernel accepts it. If `/dev/minifuse_cmd` is there after you return to the desktop, you are done.

## Kernel updates

With DKMS installed, the next kernel update rebuilds and signs the helper with the same key. You do not enroll a new key. Without DKMS, run the install script again after the update.

## Remove it

```sh
sudo dkms remove -m minifuse-cmd -v 1.0.0 --all
sudo rm -f /etc/modules-load.d/minifuse-cmd.conf /etc/udev/rules.d/60-minifuse-helper.rules
sudo rm -rf /usr/src/minifuse-cmd-1.0.0
```

The app keeps working. Switch clicks go back to the short microphone gap, and the window stops following the hardware buttons.
