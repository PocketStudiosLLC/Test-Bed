# Test Bed for iPhone (add-on)

`test-bed-ios` signs iPhone apps (`.ipa` or `.app`) with an Apple ID and
installs them from Linux over USB. A **free** Apple ID is enough. Test Bed's
**menu › iPhones…** runs it; it works on its own from a terminal too.

It's optional add-on content (12 MB installed, ~4 MB compressed), built and
packaged separately so the main Test Bed package stays the same size. The
signing and installing come from [Plume Impactor](https://github.com/claration/impactor),
copied into [`third_party/`](third_party/README.md).

## Limits of a free Apple ID

- Signed apps run for **7 days**. Test Bed keeps a copy of each app it
  installs and signs it again (`refresh`, or the timer below).
- At most **3** of your apps on the phone at once, and **10 new app ids a
  week**. An app's id gets your team id appended (`com.you.game.ABCDE12345`).
- **Developer Mode** must be on (iOS 16 and newer).
- Paid-only capabilities (push notifications, iCloud and the like) aren't
  available to the apps you sign.

## Install

```sh
sudo pacman -S --needed usbmuxd
cd packaging/arch-ios && makepkg -si       # /usr/bin/test-bed-ios + refresh timer
systemctl --user enable --now test-bed-ios-refresh.timer   # optional: sign again by itself
```

Or without a package: `cd ios && cargo build --release`, then copy
`ios/target/release/test-bed-ios` to `~/.local/share/test-bed/ios/bin/`
(Test Bed looks there, next to itself, on PATH, and at `$TEST_BED_IOS`).

## Commands

| Command | Does |
|---|---|
| `test-bed-ios devices` | iPhones on USB (and Wi-Fi when usbmuxd sees them), iOS version, paired or not |
| `test-bed-ios pair` | Pairs this PC with the phone (tap **Trust** on it) |
| `test-bed-ios login` | Signs in to an Apple ID (asks for the two-factor code) |
| `test-bed-ios install APP.ipa` | Signs and installs; remembers it for `refresh` |
| `test-bed-ios status` | Apps Test Bed installed and how long their signing lasts |
| `test-bed-ios refresh` | Signs again the apps with under 2 days left (`--all` for every one) |
| `test-bed-ios apps` | Your apps on the phone |
| `test-bed-ios uninstall BUNDLE_ID` | Removes one |
| `test-bed-ios logout` / `account` | Forgets / shows the Apple ID |

`--udid UDID` picks a phone when several are connected. `--json` prints one
JSON line (Test Bed uses it).

## Where things are kept

- `~/.config/test-bed/ios/` (mode 700): the Apple session token (not the
  password), the signing key and certificate, anisette state.
- `~/.local/share/test-bed/ios/`: `installed.json` and the kept copies of
  installed apps under `apps/<udid>/`.

## Anisette

Apple's sign-in wants "anisette" data, which a Mac produces itself. Like
Impactor, `test-bed-ios` asks a public anisette-v3 server for it
(`mac-ani.jkcoxson.com`); your Apple ID and password don't go there. To use
your own server (e.g. Dadoum's `anisette-v3-server` in Docker), set
`TEST_BED_ANISETTE_URL=http://localhost:6969`.

## Not yet

From the plan, still to build: logs and crash reports, launch/stop, screenshots,
graphs, taps through WebDriverAgent, mirroring, and the Test Bed iPhone app
(Remote PCs, monitor mode).
