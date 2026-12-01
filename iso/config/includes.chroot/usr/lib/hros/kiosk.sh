#!/bin/sh
# Shows HrOS full screen. Waits for the backend first, and opens HrOS again if Chromium closes.
for i in $(seq 1 80); do
  curl -fs -o /dev/null http://127.0.0.1:7171/api/ping && break
  sleep 0.25
done
while true; do
  PROXY=$(cat /etc/hros/chromium-proxy 2>/dev/null)
  # shellcheck disable=SC2086
  chromium --ozone-platform=wayland --kiosk --app=http://127.0.0.1:7171/ \
    --no-first-run --noerrdialogs --disable-session-crashed-bubble --disable-infobars \
    --password-store=basic --user-data-dir="$HOME/.config/hros-chromium" \
    --autoplay-policy=no-user-gesture-required --check-for-update-interval=31536000 \
    --ignore-gpu-blocklist --enable-gpu-rasterization --enable-zero-copy --num-raster-threads=4 \
    --enable-features=VaapiVideoDecodeLinuxGL,OverlayScrollbar,CanvasOopRasterization \
    --disable-features=DisableLoadExtensionCommandLineSwitch --load-extension=/usr/share/hros/liveframe --disk-cache-size=104857600 \
    $PROXY
  sleep 1
done
