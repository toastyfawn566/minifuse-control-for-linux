#!/bin/bash
# Grant the audio group access to MiniFuse control transfers.
set -euo pipefail
if [[ "${EUID}" -ne 0 ]]; then
  exec pkexec /bin/bash "$0"
fi
install -d /etc/udev/rules.d
cat > /etc/udev/rules.d/99-minifuse-control.rules << 'EOF'
# MiniFuse control transfers need a writable usbfs node.
SUBSYSTEM=="usb", ATTR{idVendor}=="1c75", ATTR{idProduct}=="af70", MODE="0660", GROUP="audio", TAG+="uaccess"
SUBSYSTEM=="usb", ATTR{idVendor}=="1c75", ATTR{idProduct}=="af80", MODE="0660", GROUP="audio", TAG+="uaccess"
SUBSYSTEM=="usb", ATTR{idVendor}=="1c75", ATTR{idProduct}=="af82", MODE="0660", GROUP="audio", TAG+="uaccess"
SUBSYSTEM=="usb", ATTR{idVendor}=="1c75", ATTR{idProduct}=="af90", MODE="0660", GROUP="audio", TAG+="uaccess"
SUBSYSTEM=="usb", ATTR{idVendor}=="1c75", ATTR{idProduct}=="af92", MODE="0660", GROUP="audio", TAG+="uaccess"
EOF
udevadm control --reload-rules
udevadm trigger --subsystem-match=usb --attr-match=idVendor=1c75
echo "MiniFuse USB permission installed"
