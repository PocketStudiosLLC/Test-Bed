# Test Bed

Native Arch Linux (GTK4 + libadwaita) app for viewing and controlling up to
four Android phones over Wi-Fi (five with `max_slots = 5`). The full design is in [`spec.md`](spec.md).

## Status: v2.0 — Test Bed

New in 2.0 ([`spec2.md`](spec2.md)):

- **Reconnect** (toolbar button, Ctrl+R): finds every saved phone again after its
  address changed, with no re-pairing. It asks mDNS, adb and the ARP table, then
  sweeps your local network, and checks each phone's identity before accepting it.
  A phone it cannot bring back says why on its tile.
- **Monitor mode** (the display button on a tile, or *Use as PC monitor* in the
  phone's helper): the phone becomes an extra Hyprland monitor. Tap to click, drag,
  hold to right-click, two fingers to scroll. A bar along the top of the phone has
  **Exit** (top left), left/right click for a tap, the keyboard, paste, and sending
  and receiving files. If the phone drops, windows stay on its monitor for 30 s, and the picture
  returns when it does.
  - Needs Hyprland, Wireless Debugging Keeper 0.8 on the phone, and an ADB
    connection. Connections without ADB are refused because they are not encrypted.
  - On `adb tcpip`, which is also unencrypted, touch is off until you turn it on.
  - Anyone holding the phone sees that monitor. The status bar names every phone
    that can control the pointer.
  - Settings are in `[monitor]` in `config.toml`. On Intel graphics, install
    `intel-media-driver`, or encoding runs on the CPU.
  - **Not yet tested on a real phone.** See [`spec2.md` §10](spec2.md).
- `monitor_probe` tests this PC's half without a phone (it adds a monitor and takes
  over the pointer briefly, and refuses to run over a fullscreen app):
  `cargo run --release -p ac-monitor --example monitor_probe`

Settings move from `test-bed-multi` or `android-controller` to `test-bed` automatically on first start.

## PC tab: remote access to PCs on your network

The PC tab is [RemoteLinux](https://github.com/Malverma/RemoteLinux), built in.
Both PCs run Test Bed on the same local network.

1. **On the PC to control:** turn on **Share this PC**. It then starts at every
   login, even when Test Bed is closed (the `test-bed-share` user service). If
   **Finish setup** shows, click **Allow** once; it lets the shared PC create a
   virtual keyboard and mouse, and opens ufw to your home network (UDP 47800).
   Then click **Show pairing code**.

   On Windows, Windows blocks clicks and typing in windows running as
   administrator (Task Manager, admin terminals, some installers) unless
   sharing runs as administrator too: turn on **Control administrator
   windows** and accept Windows' prompt. Sharing then starts from a scheduled
   task with your highest rights. Windows' own UAC prompts stay out of reach;
   they appear on a separate, secure desktop.
2. **On the other PC:** the shared PC appears under **Computers**. Click **Pair**
   and type the code. (Or use **Pair by address**.)
3. Click **Connect**. The remote screen fills the PC tab. Buttons 1–4 switch
   between its monitors, and Fullscreen hides Test Bed's own bars.
4. **Add a PC**, above the screen, goes back to the list to connect another
   one; the connected PCs stay connected (a banner there leads back). Each PC
   is a tile, like the phones: click one to give it the keyboard and mouse
   (it gets an outline), and its magnifier button shows it alone until
   **Show all**.

While the remote PC has the keyboard, every key goes to it, Super shortcuts
included, except Page Up: Test Bed never sends Page Up to a PC or a phone, so
it stays free for this PC's screenshot shortcut. Ctrl+Alt+Shift with **Q** releases (click the picture to take it back),
**F** toggles fullscreen, **D** disconnects, **S** switches sides, **R**
reconnects, **W** floats the window in front, and **1–9** switch monitors. The remote PC's sound is muted at
first; the speaker button next to **Switch sides** plays it on this PC.

If the keyboard or mouse stops reaching the PC, the reconnect button (↻) drops
the connection and dials again at once: the PC lets go of every key and button
and starts input afresh. It also cuts short a wait between retries.

**Send file** copies files to the PC's Downloads folder (or drop them on its
screen). **Receive files** goes the other way: browse the PC's folders and tick
files or whole folders (a folder comes with everything in it). They're copied
to this PC's Downloads, or to the folder picked with **Change…** at the bottom
of the dialog, which is remembered. It opens in the folder it showed last for
that PC. The search box filters the folder shown by name (start typing
anywhere in the dialog), and the **Name**, **Size** and **Modified** headings
sort it: click one again to reverse it (Modified starts newest first). Folders
stay above files. The camera button saves
what the PC's screen shows now as a PNG in Pictures/Screenshots. The PC shows a notification
for each file taken. The PC needs a Test Bed newer than 2.5 to share its files.

**Float** opens a picker with the PC's open apps on the left (the window in
front first) and its recent folders on the right: folders from the PC's own
recent-files history, and those browsed in Receive files or floated before.
A folder opens in the PC's file manager, and that window floats. The star at
the top right of an app's or folder's icon keeps it at the top, per PC (a
starred app's windows go first; a starred folder stays listed when it's no
longer recent). The picker needs Test Bed 2.10 or newer on the PC; with an
older one, Float takes the window in front straight away.

Float takes the chosen window (PowerShell full screen, say) and shows it in a window of its own on this PC, which tiles beside your other
apps on Hyprland. On a Hyprland PC it works like an external monitor: the
window moves alone onto a virtual monitor of its own (beside the PC's real
screens, the size the window was), and the float window shows that monitor,
menus and dialogs included. Nothing open on the PC's own screens can cover it
or take its clicks, and it goes back where it was when the float closes (that
needs a Test Bed newer than 2.6.2 on the PC). A Windows PC does the same with
the virtual display Test Bed's installer offers ("Virtual display for Float",
the open-source Virtual Display Driver; it asks for administrator rights once):
the display stays off until a window floats, comes on at the smallest size the
window fits in, and goes off again after (Test Bed 2.10.1 or newer on the PC).
Without it, a Windows PC streams just that window, moving it to another real
monitor if there is one. Either way it stays live while the PC tab shows something
else. Keys and clicks in the float window focus that window on the PC. Using the PC tab again puts back the
window that was in front before. Hyprland's shortcuts stay with this PC in
the float window. Its toolbar has Fullscreen, a camera button that saves
just that window as a PNG in Pictures/Screenshots, and Close, which stops the
stream (as closing the window does). Floating something else replaces it. Floating needs a Test Bed newer than 2.5.3
on the PC: Hyprland there, or Windows 10 1903 or later (a minimised window
isn't captured until it's restored).

**Sharp text** encodes for legible text over speed: at most 30 fps, a slower
encoder preset and room for a full screen of new text in one go, at a little
more delay. It's on by itself when the PC is reached over the internet, off on
the local network; clicking it sets it for that viewer from then on. It applies
to a floated window too, and needs a Test Bed newer than 2.5.4 on the PC. Over
the internet a PC paired on the local network streams at 8 Mbps unless
`client.toml` asks for more (`bitrate_kbps = 20000`, say); `resolution` and
`fps` there apply to every PC this one views.

**Switch sides** flips control: the PC you're viewing then controls this one.
Test Bed shares this PC if it wasn't already, the two PCs trust each other over
the connection that's already paired (no second code), and the other PC's
sharing opens Test Bed there, connected back here. Both PCs need Test Bed for
this; a PC running RemoteLinux can't switch.

Test Bed replaces the standalone RemoteLinux. The first start brings over its
pairings and identity (computers paired before stay paired) and switches its
`rl-host` service off, with sharing moved to Test Bed's. The wire protocol is the
same, so Test Bed can still connect to a PC running RemoteLinux.
Settings: `~/.config/test-bed/remote/host.toml` and `client.toml`.

Working (Milestones 1–2):

- **Discovery & pairing**: Avahi browsing, QR / 6-digit code / manual `IP[:port]`
  pairing, and the legacy USB → `adb tcpip 5555` bootstrap.
- **Connection lifecycle**: the per-slot state machine from spec §3.3 with
  reconnects, identity binding and give-up after 300 s.
- **Mirroring & input**: hardware-decoded video (VA-API dma-buf, with copy and
  software fallbacks), touch, pinch, scroll, keyboard, hardware buttons,
  clipboard sync, and a focus view.
- **Persistence**: `devices.toml` and `config.toml` (spec §7.3–7.4).

New in Milestone 3:

- **Grid layout** (spec §6.1): every rows × columns shape is scored by visible
  phone area and the best one wins (relayout animates over 200 ms).
- **Focus view thumbnails** (§6.2): the other phones stay live in a rail on the
  left; click one or press Alt+1…5 to switch. Escape (pointer off the phone)
  or Alt+G returns to the grid. Only the switched phone's stream restarts.
- **Input to several phones** (§4.10): see Mirror clicks below. Taps are
  mapped to each phone's own resolution. Power is excluded unless
  `input.broadcast_includes_power = true`.
- **Per-device profile overrides** (`[device.profile_overrides.grid|focus]` in
  `devices.toml`) and grid `max_size = "auto"` restarts with 25 % hysteresis.
- **Status strip**: fps · codec · Mbit/s · size · decoder per tile; total
  bandwidth and decoder in the status bar. `video.graphics_offload = "never"`
  turns off Wayland graphics offload.
- **`state.toml`** (§7.6): window size, focus view and the phones left out of Mirror clicks.

Started in Milestone 4:

- **File transfer** (spec §5): drop files or folders on a tile (or use the
  tile's send button → *Send Files…* / *Send Folder…*) to copy them to
  `transfer.default_target_dir` (`/sdcard/Download`). Large files go in
  resumable 32 MiB segments: after a Wi-Fi drop the transfer continues from
  the last finished segment. Files ≥ 64 MiB are checked with SHA-256. A
  name already on the phone gets ` (1)` (`transfer.on_conflict`). Photos,
  videos and music are added to the gallery. A progress strip under the tile
  shows rate, ETA and a cancel button. While a phone is mirroring, its
  transfers are capped at 40 Mbit/s so video keeps up. With Mirror clicks on, a
  drop on a ticked phone goes to every ticked phone. *Folder on the Phone…* in the same menu
  picks a different folder on that phone for this session.
- **Receiving files**: the send button's *Receive from Phone…* browses the
  phone's storage; tick files and folders (folders come with everything in
  them) and choose where they go on this PC with *Change…* (remembered as
  `transfer.receive_dir`, default `~/Downloads`). A name already on the PC
  is handled by `transfer.on_conflict`. Needs a wireless-debugging (ADB)
  connection: the helper alone can't read other apps' files.
- **APK install**: a dropped `.apk` is installed (Shift+drop copies it
  instead; see `transfer.apk_drop_action`).

- **Android helper** ([`android-helper/`](android-helper/README.md)): an
  optional app for the phones that keeps wireless debugging on (and restarts
  Wi-Fi when a router drop leaves the phone disconnected), so phones
  reconnect without anyone touching them. `android-helper/setup.sh`
  installs it over adb.
- **Phones without ADB** (Android 10 and older, no USB cable): the helper's
  *PC connection without ADB* mirrors the screen (Android screen capture,
  H.264 in scrcpy's stream format), takes taps, swipes and typing through an
  accessibility service, and receives files and APKs. Pair it under
  **Add Device › No ADB** with the code the phone shows (`crates/ac-direct`).
- **Transfers survive an app restart**: unfinished jobs are kept in
  `~/.local/state/test-bed/transfers.json` (spec §7.5). On the next
  launch they wait for their phone and continue from the part already on
  it. A file that changed while the app was closed is skipped with a notice.
- **Audio in focus view**: the focused phone's sound plays on the PC through
  PipeWire (`pw-cat`, from `pipewire-audio`). Needs Android 11+ and an ADB
  connection; while it plays, the phone's own speaker is quiet. Turn it off
  or set the volume in Preferences.
- **Preferences** (menu › Preferences, or Ctrl+,): video quality, audio,
  keyboard and mouse, file transfer folder/conflicts/speed limits, look.
  Changes are saved to `config.toml` at once.
- **Mirror clicks** (toolbar button, or Alt+Shift+M): taps, swipes, keys and
  typing on a ticked phone repeat on every other ticked phone that is
  mirroring, at the same relative spot on each screen. While it is on, every
  phone has a checkbox beside its name, ticked to start with; clear it to
  leave that phone out (input on it then stays on it). Useful for testing an app or game on
  several phones at once; an APK dropped on a ticked phone while it is on
  installs on all of them. (2.9 folded the old Broadcast button into this.)
- **Renaming a phone**: double-click its name at the top left of its tile,
  type, and press Enter (Escape cancels; an empty name shows the model).

New in Milestone 5 — app testing on every phone (spec §9, M5), from the
toolbar under the header. The toolbar also holds **Add Device** and
**Nearby** (phones on the network or USB that can be added); empty slots get
no tile, and a welcome page shows while no phone is added.

- **Test runs**: *Start run* saves, per phone, the full system log
  (`logcat.txt`), every crash and ANR with its stack trace (`crashes.txt`) and
  the graphs (`stats.csv`) into one folder under `~/Documents/Test
  Bed/Runs/`. *Stop run* adds a `summary.txt`. The folder button next to
  *Start run* opens the current or last run. Change the folder in
  Preferences › Testing.
- **Crash watch**: when an app crashes, freezes (ANR) or dies natively on a
  phone, its tile gets a red ⚠ count. Click it for the stack traces. On by
  default, also outside runs. Needs ADB.
- **Install, launch, stop, clear data, uninstall** on all connected phones
  at once. Choose an APK (its package fills in) or pick an installed app.
  Each tile shows ✓ or ✗ with the phone's reason.
- **Screenshot** at full resolution (over ADB, apps that block screenshots
  are captured too where Android allows it: up to Android 11 it does), and **Record**
  every phone into MP4 files. Recordings are made on the
  PC from the mirror stream, so there is no time limit and phones without
  ADB record too.
- **Graphs** (monitor button): frame rate of the app on screen, CPU, memory
  (and the test app's), and temperature, on every tile.

New in Milestone 6:

- **Adaptive bitrate** (§3.6): when a phone's video falls behind on a busy
  Wi-Fi, its quality steps down, and back up once the network keeps up. The
  tile says “reduced for Wi-Fi” meanwhile. Preferences › Video › *Adapt to
  the Wi-Fi*.
- **H.265**: each phone's hardware encoders and the PC's VA-API decoder are
  checked once. Focus view uses H.265 when both ends have it, and falls back
  to H.264 by itself if it fails.
- **Helper 0.6** for phones without ADB:
  - multi-touch (pinch, two-finger swipe);
  - the phone's clipboard reaches the PC (Android 10+: tap *Send clipboard to
    PC* in its notification);
  - memory, temperature and CPU graphs;
  - app launch, stop and uninstall, and the app list;
  - H.265 encoding.
- **Helper updates**: the app carries the latest helper. A phone with an older
  one gets an *Update* button on its tile.
- **AUR package**: [`packaging/aur/test-bed-git`](packaging/aur/test-bed-git/PKGBUILD).

New in 1.1 — **automation for Claude** (spec §9, Milestone 7):

- **Control socket**: the app listens on
  `$XDG_RUNTIME_DIR/test-bed/control.sock` (your user only) for
  JSON-line requests: list phones, screenshot, tap/swipe/type/keys, read the
  screen's elements, install/launch/stop apps, crashes, logs, performance,
  test runs, recording and test settings. Preferences › Testing ›
  Automation turns it off. Clearing app data or uninstalling waits for you
  to allow it in the window, and the status bar shows when a client is
  connected.
- **MCP server** `test-bed-mcp` (`crates/ac-mcp`): gives Claude in
  Cursor (or Claude Code) these as tools. Add it to `~/.cursor/mcp.json`:

  ```json
  {"mcpServers": {"test-bed": {"command": "test-bed-mcp"}}}
  ```

  Then ask Claude to test your app on the phones. The app must be running.
- **Helper 0.7** (Wireless Debugging Keeper):
  - the screen's elements in ~0.2 s, instead of 1–3 s with `uiautomator`;
  - tap by text or id, and wait for an element;
  - popup, dialog and toast events;
  - auto-allow for permission prompts;
  - animations on or off.

  Over ADB the app switches its touch control on by itself.
- **Game debug add-on** ([`ACaddon.md`](ACaddon.md), [`game-addon/`](game-addon)):
  a debug-only server inside a game (Unity, Godot and native Android
  versions) that lets Claude read the game's state, run its debug commands
  (load a level, give coins), and read its logs. Its exceptions show as
  crash badges.

Not run yet: the 2-hour, 5-phone soak test from spec §9.

## iPhones (optional add-on)

**Menu › iPhones…** signs iPhone apps (`.ipa`) with your Apple ID (a free
one works) and installs them over USB, and signs them again before their 7
days run out. It needs the `test-bed-ios` add-on: see [`ios/`](ios/README.md).
Mirroring and control of iPhones aren't there yet.

## Run

```sh
sudo pacman -S --needed rust gtk4 libadwaita android-tools scrcpy avahi pipewire-audio opus
sudo systemctl enable --now avahi-daemon.service
cargo build --release -p ac-remote-host   # test-bed-share, for Share this PC
cargo run --release -p test-bed
```

On the phone: **Settings › Developer options › Wireless debugging**, then
**Add Device** (toolbar, or Ctrl+N) in the app.

## Test

```sh
cargo test --workspace     # no phone needed (uses an in-process mock ADB server)
cargo clippy --workspace --all-targets
cargo run -p ac-adb --example probe            # talk to your real adb server
cargo run -p ac-discovery --example browse     # list ADB mDNS services for 10 s
cargo run -p ac-device --example audio_probe -- <serial>   # check a phone's audio capture
cargo run -p ac-scrcpy --example encoders -- <serial>      # a phone's video encoders
cargo run -p ac-device --example testing_probe -- <serial> [pkg]  # perf, screenshot, crash parser
cargo run -p ac-device --example testing_e2e -- <out-dir>  # a test run on every phone, headless
cargo run -p ac-device --example automation_host -- $XDG_RUNTIME_DIR/ac-test/control.sock  # headless control socket
TEST_BED_SOCKET=$XDG_RUNTIME_DIR/ac-test/control.sock test-bed-mcp  # MCP against it
python3 game-addon/tools/fake_game.py   # a fake game add-on (with: adb reverse tcp:27191 tcp:27191)
```

## Layout

| Crate              | Purpose                                                              |
|--------------------|----------------------------------------------------------------------|
| `crates/ac-core`   | Shared types: slot ids, error codes, device stats                    |
| `crates/ac-config` | `config.toml` / `devices.toml` schemas, validation, atomic saves     |
| `crates/ac-adb`    | Native ADB server client: smart sockets, shell v2, SYNC, forward, pair |
| `crates/ac-discovery` | Avahi browser, LAN filter, mDNS serial parsing, ARP lookup        |
| `crates/ac-device` | Device manager actor, the pure slot state machine, transfer jobs     |
| `crates/ac-transfer` | Transfer planning: segments, conflict names, APK check, rate limit |
| `crates/ac-direct` | PC side of the helper's no-ADB connection (pairing, stream, files)  |
| `crates/ac-audio`  | Focus-view audio: raw PCM from scrcpy-server played via PipeWire    |
| `crates/ac-mcp`    | `test-bed-mcp`: MCP server for Claude over the control socket |
| `crates/ac-remote` | PC tab (from RemoteLinux): pairing, QUIC transport, trust, discovery, the viewer's connection |
| `crates/ac-remote-host` | `test-bed-share`: shares this PC (capture, NVENC/x264, uinput, audio) |
| `crates/adb-mock`  | Fake ADB server for integration tests                                |
| `app`              | GTK4/libadwaita UI                                                   |

## Package

```sh
cd packaging/arch && makepkg -si   # builds the last committed revision
```

From the AUR (builds the latest commit on GitHub):

```sh
cd packaging/aur/test-bed-git && makepkg -si   # or: yay -S test-bed-git
```

Both install the phone helper to
`/usr/share/test-bed/wireless-debugging-keeper.apk`, and
`test-bed-mcp` and `test-bed-share`, as well.
