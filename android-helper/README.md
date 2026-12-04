# Test Bed for Android

Test Bed's phone app (Android 6+; it used to be called Wireless Debugging
Keeper). It **controls your PCs from the phone**, on the same network or
from anywhere, keeps **Wireless debugging** on (Android 11+) so Test Bed can
reconnect by itself, and lets phones **without** wireless debugging connect
without ADB at all:

- **Remote PCs** (0.11, Android 7+): see and use a PC that shares with Test
  Bed (**PC › Share this PC** there), the same connection Test Bed uses
  between PCs. See below.

- Android turns wireless debugging off whenever Wi-Fi drops and after a
  reboot. The keeper turns it back on as soon as Wi-Fi is connected, and
  whenever anything else switches it off. The PC app finds the new port
  over mDNS.
- **Wi-Fi watchdog:** when a router drops a phone (for example "AP busy"),
  Android can avoid that network for many minutes even though Wi-Fi is on.
  If Wi-Fi stays on but disconnected for 45 s, the keeper switches it off
  and on (then waits 1, 2, 4, 8, up to 15 minutes between further tries).
  It never touches Wi-Fi you switched off yourself.
- A silent notification shows what it is doing, with a **Pause** button.
- **PC monitor** (0.8): *Use as PC monitor* here or in the notification makes this
  phone a monitor for Test Bed's PC. The bar along the top has **Exit** (top
  left), **Tap: Left/Right click**, **Keyboard**, **Paste** (types the phone's
  clipboard on the PC), **Send file** (to the PC's Downloads) and **Receive
  files** (0.11.2; files need Test Bed 2.5.4 or newer on the PC). The Wi-Fi
  watchdog reacts after 20 s while this is on. It works only
  through wireless debugging or `adb tcpip`, over a socket only adb's shell may open.
- **Finding this phone** (0.8, can be switched off): answers Test Bed's
  Reconnect search on TCP port 27193 with a random id, its version and its wireless
  debugging port, so the PC can find it after its address changed.
- **PC connection without ADB** (off by default): for Android 10 and older
  when no USB data cable is at hand. See below.

## Remote PCs

Under **Remote PCs** on the app's main screen:

- **Add nearby PC** finds PCs sharing on this Wi-Fi. Pick one, then on that
  PC open **Test Bed › PC › Pair a computer** and type the 6-digit PIN it
  shows. A PC that isn't found can be added by its address.
- **Add with invite code** is for a PC on another network: on it, turn on
  **Allow access from other networks**, then **Invite a computer on another
  network**, and send the code to yourself. Connections go directly where
  the networks allow, otherwise through a relay; they are encrypted end to
  end either way.
- The list is laid out like Test Bed's PC tab: **Computers** (this network,
  including PCs sharing here that aren't paired yet, each with **Pair**) and
  **Computers on other networks**. Each group has a ↻ button to check again.
  Every PC shows whether it is online and its latency, with **Connect** and
  **Forget**.

On the PC's screen:

| Do this | To |
|---|---|
| Tap | Click (left, or right while **Tap: Right click** is on) |
| Hold | Right-click |
| Drag | Drag (hold the left button) |
| Two fingers up or down | Scroll |
| Two-finger tap | Right-click |
| Back twice | Disconnect |

The bar along the top works like the one in Test Bed on a PC. It shows the PC's
name, a numbered button for each monitor when there are several (the one shown
is blue; tap another to switch), and the latency, frame rate and size of the
picture. **✕ Exit** at the top left disconnects. Then come these buttons
(swipe the row sideways if they don't all fit):

- **Tap: Left click / Right click** chooses what a tap does.
- **Keyboard** opens the phone's keyboard (tap again to close it); what you
  type goes to the PC.
- **Paste** pastes the phone's clipboard on the PC (Ctrl+V).
- **Send file** sends files from the phone to the PC's Downloads folder.
- **Receive files** browses the PC's folders: tick files and **Receive** copies
  them to the phone's Downloads.
- **Screenshot** saves the PC's screen to Pictures/Screenshots.
- **Task Manager** (Windows PCs only) presses Ctrl+Shift+Esc.
- **Sound: On / Off** mutes the PC's sound, and the phone remembers the choice.
- **Reconnect** helps when the keyboard or mouse stops working.
- **Hide bar** makes the picture bigger; tap ☰ at the top right to show the bar
  again.
- **✕** disconnects.

Hold a button to see what it does.

Above the keyboard is a row of PC keys: Esc, Tab, arrows, Home/End, Page
Up/Down, Delete, and Ctrl, Alt, Shift and Win, which stay down for the next
key (tap Ctrl then C for Ctrl+C). Keys are sent as a US keyboard's, so
letters outside it can't be typed. The PC's sound plays on the phone. If
someone uses the PC's own keyboard or mouse, they come first: the phone's
input pauses until they stop.

The clipboard is shared while connected: text copied on the PC lands on the
phone's clipboard, and text copied on the phone goes to the PC's. The
**Copy** and **Paste** keys in the row press Ctrl+C and Ctrl+V on the PC
(Paste sends the phone's clipboard first). On Linux the PC needs
wl-clipboard.

## Install on a new phone (download link)

1. On the phone, open this link and install the app (allow your browser to
   "install unknown apps" when Android asks):
   **https://github.com/PocketStudiosLLC/Test-Bed/raw/main/android-helper/dist/test-bed.apk**
   One APK works on 32-bit and 64-bit ARM phones.
   If Android says "There was a problem parsing the package", the phone is
   older than Android 6, or the download is incomplete: delete it from
   Downloads and download it again.
2. Turn on **Developer options › Wireless debugging** and pair the phone in
   Test Bed (**Add Device**). Tick **Always allow on this network**.
3. That's it: when the phone connects, Test Bed grants the
   helper its permission and starts it, and shows a toast. Until then the
   helper's notification says it needs setup from the PC.

## Phones without wireless debugging: PC connection without ADB

Android 10 and older have no wireless debugging, and without a USB cable
`adb tcpip` can't be switched on either. The helper can then be the
connection itself:

1. Install the app from the link above and open it.
2. Under **Without ADB**, switch on **Allow PC connection** and allow storing files.
3. Tap **Turn on touch control** and enable *Test Bed touch
   control* under Accessibility (without it the PC can only watch).
4. Tap **Pair with PC**. In Test Bed open **Add Device › No ADB**,
   pick the phone (or type the IP shown on the phone) and enter the 6-digit
   code.
5. The first time the PC mirrors, Android asks to start capturing: tap
   **Start now** (on Android 9 and older tick **Don't show again**, and it
   won't ask after a reboot either).

What works compared with ADB phones:

| | ADB (wireless debugging / tcpip) | Without ADB |
|---|---|---|
| Mirroring | scrcpy | Android screen capture, H.264, slightly more delay |
| Taps, swipes, long press, scrolling | yes | yes (accessibility gestures, Android 7+) |
| Multi-touch / pinch | yes | no |
| Typing | key events | text put into the focused field; Enter, Backspace, arrows |
| Back / Home / Recents / volume / power | yes | yes |
| Files to Download | yes | yes (resumable, checksummed) |
| APK install | silent | Android's installer asks on the phone |
| Clipboard from the phone | yes | no (PC → phone works) |
| Keep screen on (tile toggle) | changes the screen timeout | held by touch control while the PC is connected (needs touch control on) |

Security: only PCs paired with the on-screen code are accepted (P-256 key
exchange confirmed by the code, then an HMAC challenge on every
connection). The video and input are not encrypted on the network, like
`adb tcpip`. Pairing is open only while the pairing screen shows, for two
minutes. **Forget paired PCs** in the app revokes them.

The helper listens on TCP port 27190 and announces `_acdirect._tcp` over
mDNS. Keys on the PC are in `~/.config/test-bed/direct-keys.toml`.

## Install from the PC

With each phone reachable by adb (USB, or wireless debugging already on):

```sh
android-helper/setup.sh                # every phone adb sees
android-helper/setup.sh SERIAL ...     # or just these
```

This builds the APK if needed, installs it, grants
`WRITE_SECURE_SETTINGS` (the one permission that lets an app change the
wireless debugging switch; it can only be granted over adb and survives
reboots), lifts battery restrictions, and starts it.

Wireless debugging must have been turned on by hand once on each Wi-Fi
network with **Always allow on this network** ticked; Android asks again
for networks it has not seen.

## Build

`android-helper/build.sh` uses the SDK tools directly (no Gradle): a JDK
17+ and `sdkmanager "build-tools;35.0.0" "platforms;android-35"`. It signs
with `~/.android/debug.keystore` (created if missing).

Remote PCs run Test Bed's own connection code (`crates/ac-remote-android`,
Rust over JNI). `android-helper/native.sh` builds it for arm64-v8a and
armeabi-v7a (`ABIS="x86_64"` for the emulator); `build.sh` runs it first
if it hasn't been. It needs rustup's `aarch64-linux-android` and
`armv7-linux-androideabi` targets and `sdkmanager "ndk;29.0.14206865"`.
After a change, copy `build/test-bed.apk` to `dist/`: the PC app ships that
file and offers it to phones.

The launcher icon is the adaptive vector in `res/drawable` and, for Android
6 and 7, `res/mipmap-*/ic_launcher.png`, made by `data/icons/build.sh` from
the same drawing as the PC app's icon.

`android-helper/shot.sh` builds `dist/test-bed-shot.jar` from
`shot/Shot.java`: the PC app pushes it and runs it with `app_process` for
the Screenshot button, so apps that block screenshots (FLAG_SECURE) are
captured too, at the phone's full resolution: up to Android 11 it reads one
frame of a secure virtual display, as scrcpy's mirror does. Where Android
refuses that (12 and newer), Test Bed falls back to `screencap`.

The app targets SDK 28 on purpose: since Android 10 only apps targeting 28
or lower may switch Wi-Fi off and on, which the watchdog needs. (It also
keeps screen capture and file access simple on the older phones that use
the connection without ADB.)

## Remove

```sh
adb shell pm uninstall org.androidcontroller.keeper
```
