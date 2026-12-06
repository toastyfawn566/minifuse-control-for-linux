#!/bin/sh
# Build, sign, and install the optional MiniFuse helper.
# Secure Boot stays enabled. The app keeps working if you skip this.
set -eu

if [ "$(id -u)" -ne 0 ]; then
  echo "Run this with sudo. From the repository: sudo ./kmod/install-helper.sh" >&2
  exit 1
fi

ROOT=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
if [ -f "$ROOT/minifuse_cmd.c" ]; then
  SRC=$ROOT
elif [ -f "$ROOT/kmod/minifuse_cmd.c" ]; then
  SRC=$ROOT/kmod
else
  echo "Cannot find minifuse_cmd.c next to this script." >&2
  exit 1
fi
KVER=$(uname -r)
KDIR=/lib/modules/$KVER/build
KEYDIR=/var/lib/minifuse-control
MODNAME=minifuse-cmd
MODVER=1.0.0

if ! command -v openssl >/dev/null 2>&1; then
  echo "openssl is not installed. Install it, then run this script again." >&2
  exit 1
fi

if [ ! -d "$KDIR" ]; then
  echo "Kernel headers for $KVER are not installed." >&2
  echo "Install the headers package for this kernel, then run this script again." >&2
  exit 1
fi

sb_on() {
  var=/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c
  [ -r "$var" ] || return 1
  # The last byte is the Secure Boot flag. 1 means it is on.
  flag=$(od -An -t u1 "$var" | awk '{print $NF}')
  [ "$flag" = 1 ]
}

load_helper() {
  modprobe minifuse_cmd
  udevadm trigger --name-match=minifuse_cmd || true
}

install -d /usr/src/$MODNAME-$MODVER
cp "$SRC/minifuse_cmd.c" "$SRC/Makefile" "$SRC/dkms.conf" /usr/src/$MODNAME-$MODVER/

if command -v dkms >/dev/null 2>&1; then
  # DKMS signs the installed module with /var/lib/dkms/mok.key.
  # A later kernel update rebuilds it with that same key.
  CERT=/var/lib/dkms/mok.pub
  dkms remove -m "$MODNAME" -v "$MODVER" --all >/dev/null 2>&1 || true
  dkms add -m "$MODNAME" -v "$MODVER"
  dkms install -m "$MODNAME" -v "$MODVER" -k "$KVER"
  if [ ! -f "$CERT" ]; then
    echo "DKMS did not leave a signing certificate at $CERT." >&2
    exit 1
  fi
else
  mkdir -p "$KEYDIR"
  chmod 700 "$KEYDIR"
  if [ ! -f "$KEYDIR/MOK.priv" ] || [ ! -f "$KEYDIR/MOK.der" ]; then
    openssl req -new -x509 -newkey rsa:2048 -nodes -days 3650 \
      -keyout "$KEYDIR/MOK.priv" -outform DER -out "$KEYDIR/MOK.der" \
      -subj "/CN=MiniFuse Control module key/"
    chmod 600 "$KEYDIR/MOK.priv" "$KEYDIR/MOK.der"
    echo "Created a signing key for this computer in $KEYDIR."
    echo "That key stays on this machine. It is not part of the app download."
  fi
  CERT=$KEYDIR/MOK.der
  make -C "$SRC" clean
  make -C "$SRC"
  "$KDIR/scripts/sign-file" sha256 "$KEYDIR/MOK.priv" "$KEYDIR/MOK.der" "$SRC/minifuse_cmd.ko"
  install -D -m 644 "$SRC/minifuse_cmd.ko" "/lib/modules/$KVER/extra/minifuse_cmd.ko"
  depmod -a "$KVER"
  echo "DKMS is not installed. Run this script again after the next kernel update."
fi

cat > /etc/udev/rules.d/60-minifuse-helper.rules << 'EOF'
KERNEL=="minifuse_cmd", GROUP="audio", MODE="0660"
EOF
udevadm control --reload || true

echo minifuse_cmd > /etc/modules-load.d/minifuse-cmd.conf

finish_loaded() {
  echo "The helper is loaded. Secure Boot is still on."
  echo "Quit MiniFuse Control and open it again."
  echo "It is working when this file exists: /dev/minifuse_cmd"
}

if sb_on; then
  if ! command -v mokutil >/dev/null 2>&1; then
    if load_helper; then
      finish_loaded
      echo "mokutil is not installed. This kernel accepted the module without it."
      exit 0
    fi
    echo "Secure Boot is on, the module did not load, and mokutil is not installed." >&2
    echo "Install mokutil, then run this script again. Secure Boot stays on." >&2
    exit 1
  fi
  report=$(mokutil --test-key "$CERT" 2>&1 || true)
  case "$report" in
    *"is enrolled"*)
      load_helper
      finish_loaded
      ;;
    *"is not enrolled"*)
      if load_helper; then
        finish_loaded
        echo "This kernel accepted the module without the blue enrollment screen."
      else
        echo
        echo "Secure Boot stays on. This kernel will load the module after you enroll its signing key."
        echo "You will type a password twice. Remember it for the next boot."
        echo "On the blue screen choose Enroll MOK, then Continue, then Yes, and type that password."
        echo "Some bootloaders do not show that screen. If you return straight to the desktop, check /dev/minifuse_cmd."
        echo
        mokutil --import "$CERT"
        echo
        echo "Reboot to finish. The app keeps working until then, with the short microphone gap."
      fi
      ;;
    *)
      echo "$report" >&2
      echo "Could not tell whether $CERT is enrolled." >&2
      exit 1
      ;;
  esac
else
  load_helper
  finish_loaded
fi
