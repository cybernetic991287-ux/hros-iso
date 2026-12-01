#!/bin/sh
# Installs hros-backend into an HrOS system (run as root inside the ISO build, or on HrOS itself).
# Usage: sudo sh install-on-hros.sh /path/to/hros-backend /path/to/hros17.html
set -eu
BIN=${1:-./hros-backend}
PAGE=${2:-./hros17.html}
[ -f "$BIN" ] || { echo "hros-backend not found: $BIN"; exit 1; }
[ -f "$PAGE" ] || { echo "hros17.html not found: $PAGE"; exit 1; }
here=$(dirname "$0")
install -D -m 0755 "$BIN" /usr/lib/hros/hros-backend
install -D -m 0644 "$PAGE" /usr/share/hros/hros17.html
install -D -m 0440 "$here/hros-backend.sudoers" /etc/sudoers.d/hros-backend
visudo -cf /etc/sudoers.d/hros-backend
install -D -m 0644 "$here/hros-backend.service" /etc/systemd/system/hros-backend.service
mkdir -p /etc/hros
[ -f /etc/hros-release ] || echo "HrOS 17" > /etc/hros-release
systemctl daemon-reload 2>/dev/null || true
systemctl enable hros-backend.service 2>/dev/null || true
echo "hros-backend installed. It starts at boot on http://127.0.0.1:7171"
