# hros-backend 11.0 — the local server behind HrOS 17

A new backend, written from scratch to match everything `hros17.html` (17.12) asks for.
Like the old one, it uses **only the Rust standard library** (no crates), so it builds even
when crates.io is blocked.

## On your Mac

1. Install Rust if you haven't: https://rustup.rs
2. In Terminal, inside this folder:

   ```
   cargo build --release
   cp hros17.html target/release/
   ./target/release/hros-backend
   ```

3. HrOS opens in your browser at **http://127.0.0.1:7171**.

HrOS keeps its data in `target/release/hros-data/` (next to the program). Use `--data FOLDER`
to keep it somewhere else, and `--no-open` if your Electron app opens the page itself.

**Moving from the old backend:** copy the old `hros-data` folder's `storage.json` into
`hros-data/profiles/main/storage.json` and your settings and notes come back.

On a Mac, HrOS never touches the Mac's own files. **This Computer** and everything under
Settings that changes the computer (sound devices, Bluetooth, drives, VPN…) only work when
HrOS is the operating system.

## What it does

| Part | Routes | Mac | HrOS as the OS |
|---|---|---|---|
| Saved data, accounts, Files library, restore points | `/api/data/*` | ✓ | ✓ |
| Sync between two computers (code-protected, port 7172) | `/api/sync/*` | sync *with* | host + sync |
| Battery, disk, memory, model | `/api/system` | ✓ (pmset) | ✓ (/sys) |
| Wi-Fi | `/api/wifi/*` | ✓ (networksetup) | ✓ (NetworkManager) |
| Internet for Weather, Maps, Search, Terminal `curl`, `ping` | `/api/net/*` | ✓ | ✓ |
| Wi-Fi location (BeaconDB) | `/api/location` | – | ✓ |
| Mail (IMAP + SMTP) | `/api/mail/*` | ✓ | ✓ |
| HrBud's AI brain (Ollama, downloaded into hros-data) | `/api/ai/*` | ✓ | ✓ |
| **Heat control** | `/api/os/thermal` | reads macOS | reads + controls |
| Real files, drives | `/api/fs/*`, `/api/os/drive*` | – | ✓ |
| Power, sound, screens, Bluetooth, printers, keyboard, time zone | `/api/os/*` | – | ✓ |
| Linux apps (Flatpak, shown through noVNC), screen recording | `/api/os/apps/*`, `/api/os/record/*` | – | ✓ |
| Updates, firewall, drivers, installer | `/api/os/update/*` … | – | ✓ |
| Battery health, charge limit, hibernate | `/api/os/battery*`, `/api/os/hibernate*` | – | ✓ |
| Ethernet IP settings, proxy, VPN (WireGuard/OpenVPN) | `/api/os/net*`, `/api/os/proxy`, `/api/os/vpn*` | – | ✓ |

## Heat control

Every 4 seconds the backend reads the CPU temperature (hwmon/thermal zones) and smooths it.

- **Quiet** keeps it under 68 °C, **Balanced** 80 °C, **Performance** 90 °C.
- Too hot: it lowers the CPU's top speed — more when it's further over — down to 40%,
  switches the CPU's energy preference towards saving power, and boosts the fan where the
  laptop allows it (ThinkPads).
- Cooled down: the speed comes back **slowly** (a few % every 4 seconds, faster when it's
  much cooler), so it doesn't jump between fast and slow.
- At 96 °C it slows right down at once.
- The page goes lighter while it's hot: no animations, and restore points, sync, mail
  checks and weather updates wait.
- On a Mac, macOS runs the fans itself; HrOS reads `pmset -g therm` and only goes lighter.

Settings › Power › **Temperature** shows it, with a chart and the mode.

## Safety

- Listens only on 127.0.0.1. Requests with another `Host` or `Origin` are refused
  (stops websites in your browser from talking to it).
- Every change (POST) needs the `X-HrOS: 1` header, which other websites can't send.
- Sync listens on the network only when you turn it on, and only answers with the code
  (5 wrong codes = locked for a minute).
- Programs are always run directly, never through a shell. Names, paths and values are
  checked before they're used.
- Real files: only the home folder and plugged-in drives.
- Administrator actions go through `sudo -n hros-backend --root <action>` and are checked
  again there (`src/root.rs`). Mail passwords are stored in a file only you can read.

## Putting it into the HrOS ISO

`packaging/install-on-hros.sh` installs it (binary → `/usr/lib/hros/`, page →
`/usr/share/hros/`, the sudo rule, and a systemd service). The ISO needs these packages:

```
network-manager network-manager-openvpn wireguard-tools pipewire-pulse wireplumber
brightnessctl bluez udisks2 cups-client ufw flatpak tigervnc-standalone-server novnc
websockify xclip openbox wf-recorder wlr-randr pciutils openssl curl upower
power-profiles-daemon calamares (live ISO only)
```

and a session service called `hros-session.service` (the screen), which the backend
restarts after a keyboard change.

## Testing it without the real hardware

`HROS_FAKE_TEMP=/tmp/t` makes heat control read the temperature from a file
(`echo 92 > /tmp/t`). `--os` runs it as the operating system on any Linux computer.
