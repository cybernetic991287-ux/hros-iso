# HrOS 17 — ISO

HrOS 17 as a real operating system: Debian 13 underneath, the HrOS page as the whole screen,
and the Rust backend (`backend/`, v11.1) doing the real work (files, Wi-Fi/VPN/proxy, battery,
hibernate, heat control, touchpad, Linux apps, alarms that wake the computer).

## Get the ISO
GitHub builds it for you. Open the **Actions** tab to watch it (about 30–60 minutes), then
download it from **Releases**:

- `hros17-…-arm64.iso` → Macs with Apple chips (M1–M4) in UTM
- `hros17-…-amd64.iso` → Intel Macs in UTM, or a normal PC from a USB stick

To build again, change anything and push, or press **Run workflow** on the Actions tab.

## Try it in UTM (Mac)
1. UTM → **Create a New Virtual Machine** → **Virtualize** → **Linux**.
2. Boot ISO image: pick the arm64 ISO.
3. Memory **4096 MB**, CPU **2–4 cores**, storage **32 GB**.
4. Before saving, tick **Open VM Settings** → Display → choose **virtio-gpu-gl-pci** (GPU acceleration).
5. Start it. HrOS opens by itself (live mode). To install, open the installer from HrOS,
   then remove the ISO in UTM (CD/DVD → Clear) and restart.

Nothing in the virtual machine touches your Mac.

## What's inside
| Part | Where |
|---|---|
| Page (17.13) | `hros17.html` → `/usr/share/hros/hros17.html` |
| Backend (11.1) | `backend/` → `/usr/bin/hros-backend`, runs as `hros-backend.service` |
| Screen | labwc (Wayland) + Chromium kiosk, `hros-session.service` |
| Memory | zram (half of RAM, zstd) |
| Hibernate | swap file + resume, set up from Settings → Power |
| Network | NetworkManager (Wi-Fi, Ethernet, VPN: WireGuard/OpenVPN, proxy) |
| Linux apps | Flatpak (Flathub), ⚡ Full speed opens them natively |
| Voice | Whisper tiny model built in (offline) |
| Installer | Calamares |

## Build it yourself instead
- On a Mac with Docker Desktop: `bash iso/build-on-mac.sh`
- On Debian 13: `sudo bash iso/build.sh`
