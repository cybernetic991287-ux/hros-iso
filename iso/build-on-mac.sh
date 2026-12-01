#!/bin/bash
# Builds the Go 18 ISO on a Mac with Docker Desktop (https://www.docker.com/products/docker-desktop/).
# On an Apple-chip Mac it makes an arm64 ISO (fast in UTM); on an Intel Mac, an amd64 ISO.
# Usage:  bash iso/build-on-mac.sh
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
command -v docker >/dev/null || { echo "Install Docker Desktop first, and start it."; exit 1; }
mkdir -p "$ROOT/iso/out"
# builds inside the container's own disk (faster and safer than the Mac's folder), then copies the ISO out
docker run --rm --privileged -v "$ROOT":/src:ro -v "$ROOT/iso/out":/out debian:trixie bash -c '
  set -e
  cp -a /src /build
  rm -rf /build/iso/out /build/backend/target
  bash /build/iso/build.sh
  cp /build/iso/out/* /out/
'
echo "Your ISO is in iso/out/"
