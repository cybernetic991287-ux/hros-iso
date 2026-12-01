#!/bin/bash
# Builds the Go 18 ISO. Run as root on Debian 13 (trixie): in GitHub Actions, in Docker
# (build-on-mac.sh), or in a Debian virtual machine. Makes iso/out/go18-<version>-<arch>.iso
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/.." && pwd)
ARCH=$(dpkg --print-architecture)
VER=$(grep -o 'HROS_VERSION="[0-9.]*"' "$ROOT/hros17.html" | head -1 | cut -d'"' -f2)
VER=${VER:-17}
echo "== Go $VER for $ARCH =="

if [ "$(id -u)" != 0 ]; then echo "Run this as root (sudo)."; exit 1; fi

# tools
need=""
for c in lb cargo curl; do command -v "$c" >/dev/null || need=1; done
if [ -n "$need" ]; then
  apt-get update
  apt-get install -y --no-install-recommends live-build cargo rustc ca-certificates curl xorriso squashfs-tools mtools dosfstools
fi

# 1. the backend
echo "== building hros-backend =="
(cd "$ROOT/backend" && cargo build --release)
BIN="$ROOT/backend/target/release/hros-backend"
"$BIN" --version

# 2. the live-build folder
W=${WORK:-/tmp/hros-iso-work}
rm -rf "$W"; mkdir -p "$W"; cd "$W"
if [ "$ARCH" = arm64 ]; then
  EXTRA=(--bootloaders grub-efi --binary-image iso)
else
  EXTRA=(--binary-image iso-hybrid)
fi
lb config \
  --distribution trixie \
  --archive-areas "main contrib non-free non-free-firmware" \
  --architecture "$ARCH" \
  --linux-flavours "$ARCH" \
  --debian-installer none \
  --apt-recommends false \
  --firmware-chroot false --firmware-binary false \
  --memtest none \
  --iso-application "Go 18" --iso-publisher "Go 18" --iso-volume "GO18" \
  --bootappend-live "boot=live components quiet splash loglevel=3 username=hros hostname=go18 noautologin locales=en_US.UTF-8 keyboard-layouts=us" \
  "${EXTRA[@]}"

cp -a "$HERE/config/." config/
# this computer's own extra packages (bootloader, CPU microcode)
rm -f config/package-lists/*.arch
[ -f "$HERE/config/package-lists/hros-$ARCH.arch" ] && cp "$HERE/config/package-lists/hros-$ARCH.arch" "config/package-lists/hros-$ARCH.list.chroot"
install -D -m 0755 "$BIN" config/includes.chroot/usr/lib/hros/hros-backend
install -D -m 0644 "$ROOT/hros17.html" config/includes.chroot/usr/share/hros/hros17.html
chmod +x config/hooks/normal/*.hook.chroot

# 3. build
echo "== building the ISO (this takes 20-40 minutes) =="
lb build 2>&1 | tee "$W/build.log"
ISO=$(ls "$W"/*.iso 2>/dev/null | head -1)
if [ -z "$ISO" ]; then echo "The ISO wasn't made. The end of build.log says why."; tail -40 "$W/build.log"; exit 1; fi
mkdir -p "$HERE/out"
OUT="$HERE/out/go18-$VER-$ARCH.iso"
mv "$ISO" "$OUT"
(cd "$HERE/out" && sha256sum "$(basename "$OUT")" > "$(basename "$OUT").sha256")
echo "== done: $OUT ($(du -h "$OUT" | cut -f1)) =="
