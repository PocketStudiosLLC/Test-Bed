//! Control-channel messages (reliable QUIC stream, postcard + u32 length
//! prefix) and small input datagrams.

use anyhow::{bail, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};

/// Requested stream parameters. `None` means "use the host's default".
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct StreamSettings {
    /// Maximum encoded height (e.g. 720). `None` = native resolution.
    pub max_height: Option<u32>,
    pub fps: Option<u32>,
    pub bitrate_kbps: Option<u32>,
    /// Monitor name (e.g. "DP-1"). `None` = host default.
    pub monitor: Option<String>,
    /// Draw the host cursor into the video (needed in relative-mouse mode).
    pub show_cursor: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct MonitorInfo {
    pub name: String,
    pub description: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: f32,
    pub focused: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum ClientMsg {
    Hello { version: u32, client_name: String, settings: StreamSettings },
    /// Linux evdev key code (`KEY_*`).
    Key { code: u16, pressed: bool },
    /// Linux evdev button code (`BTN_LEFT` = 0x110 …).
    Button { code: u16, pressed: bool },
    /// Scroll in 1/120ths of a wheel notch (positive y = down, positive x = right).
    Scroll { v120_x: i32, v120_y: i32 },
    /// Release every pressed key/button (client lost focus or released grab).
    ReleaseAll,
    RequestKeyframe,
    UpdateSettings(StreamSettings),
    Ping { t_client_us: u64 },
    Bye,
    /// Test Bed only (RemoteLinux hosts don't know it): swap sides, so the
    /// host controls this computer. The host trusts this computer's own
    /// sharing identity and answers with `SwitchReady` or `SwitchRefused`.
    SwitchSides { host_name: String, host_fingerprint: String, port: u16 },
    /// This computer now accepts the host's viewer: open it.
    SwitchNow,
    /// Test Bed 2.6+, to hosts whose [`HostFeatures`] say `float_window`:
    /// stream one window by itself beside the monitor, in video datagrams
    /// tagged [`DG_VIDEO_FLOAT`]. `None` is the window in front now; `Some`
    /// names one the host floated before (after a reconnect). Answered with
    /// `Floating`, or `FloatEnded` when it can't. A second `Float` replaces
    /// the window floated.
    Float { window: Option<u64> },
    /// Stop streaming the floated window.
    Unfloat,
    /// Keys and clicks from now on are for the floated window (`true`): the
    /// host brings it to the front. `false` puts back the window that was in
    /// front before, for the monitor's viewer.
    FocusFloat { on: bool },
    /// Test Bed 2.6+, to hosts whose [`HostFeatures`] say `sharp_text`:
    /// encode for legible text over speed (30 fps at most, a slower preset,
    /// a larger rate buffer), for the monitor and the floated window. Off
    /// until sent; sent again on every new session.
    SharpText { on: bool },
    /// Test Bed 2.10+, to hosts whose [`HostMore`] says `float_picker`: what
    /// Float could show. Answered with [`HostMsg::Windows`].
    ListWindows,
    /// Like `Float`, for folder `path` on the host: it opens there in the
    /// host's file manager, and that window is floated. Answered like `Float`.
    FloatFolder { path: String },
}

/// A window Float can show ([`HostMsg::Windows`]).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WindowEntry {
    pub id: u64,
    pub title: String,
    /// The app it belongs to: Hyprland's window class, or the program's
    /// file name on Windows. What a star remembers.
    pub app: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum HostMsg {
    Welcome { version: u32, host_name: String, monitors: Vec<MonitorInfo> },
    /// Sent whenever the stream starts or its geometry/monitor changes.
    StreamInfo { monitor: String, width: u32, height: u32, fps: u32 },
    Pong { t_client_us: u64, t_host_us: u64 },
    Notice { text: String },
    Error { text: String },
    /// The identity the host's viewer will connect back with.
    SwitchReady { client_name: String, client_fingerprint: String },
    SwitchRefused { text: String },
    /// The floated window's stream (re)started at this size.
    Floating { window: u64, title: String, width: u32, height: u32 },
    /// The floated window can't be streamed (any more): closed, or never
    /// could. `window` is 0 when no window was found to float.
    FloatEnded { window: u64, text: String },
    /// For [`ClientMsg::ListWindows`]: the open windows (front first) and
    /// the folders used lately, newest first.
    Windows { windows: Vec<WindowEntry>, folders: Vec<String> },
}

/// Written after `Welcome` in the same frame (Test Bed 2.4+). Older viewers
/// decode `Welcome` and ignore the bytes after it; a host that doesn't send
/// it (older Test Bed, RemoteLinux) reads as `None`. New fields go at the end.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct HostExtras {
    /// `std::env::consts::OS` on the host: "linux", "windows", …
    pub os: String,
}

/// Written after [`HostExtras`] in the same frame (Test Bed 2.6+): what the
/// host can do beyond the first protocol. Older viewers decode `HostExtras`
/// alone and ignore what follows; read with [`decode_welcome`].
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct HostFeatures {
    /// It streams a single window on request ([`ClientMsg::Float`]).
    pub float_window: bool,
    /// It takes [`ClientMsg::SharpText`].
    pub sharp_text: bool,
}

/// Written after [`HostFeatures`] (Test Bed 2.10+), for the same reason:
/// a struct that grew would no longer decode from an older host's bytes.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct HostMore {
    /// It takes [`ClientMsg::ListWindows`] and [`ClientMsg::FloatFolder`].
    pub float_picker: bool,
}

/// The extras a `Welcome` frame carries after the message: each part is
/// `None`/default when an older host left it out.
pub fn decode_welcome_extras(rest: &[u8]) -> (Option<HostExtras>, HostFeatures) {
    let (extras, features, _) = decode_welcome_all(rest);
    (extras, features)
}

/// [`decode_welcome_extras`] and the [`HostMore`] after them.
pub fn decode_welcome_all(rest: &[u8]) -> (Option<HostExtras>, HostFeatures, HostMore) {
    let Ok((extras, rest)) = postcard::take_from_bytes::<HostExtras>(rest) else { return (None, HostFeatures::default(), HostMore::default()) };
    let Ok((features, rest)) = postcard::take_from_bytes::<HostFeatures>(rest) else { return (Some(extras), HostFeatures::default(), HostMore::default()) };
    (Some(extras), features, postcard::from_bytes(rest).unwrap_or_default())
}

/// Maximum control message size; anything larger is a protocol error.
const MAX_MSG: usize = 1 << 20;

pub async fn write_msg<T: Serialize>(w: &mut crate::net::SendStream, msg: &T) -> Result<()> {
    let body = postcard::to_stdvec(msg)?;
    let mut buf = Vec::with_capacity(body.len() + 4);
    buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
    buf.extend_from_slice(&body);
    w.write_all(&buf).await?;
    Ok(())
}

/// `msg` followed by `extra` in one frame: see [`HostExtras`].
pub async fn write_msg_extra<T: Serialize, E: Serialize>(w: &mut crate::net::SendStream, msg: &T, extra: &E) -> Result<()> {
    let mut body = postcard::to_stdvec(msg)?;
    body.extend_from_slice(&postcard::to_stdvec(extra)?);
    let mut buf = Vec::with_capacity(body.len() + 4);
    buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
    buf.extend_from_slice(&body);
    w.write_all(&buf).await?;
    Ok(())
}

/// Read one message; `Ok(None)` on clean end of stream.
pub async fn read_msg<T: DeserializeOwned>(r: &mut crate::net::RecvStream) -> Result<Option<T>> {
    Ok(read_msg_extra::<T, ()>(r).await?.map(|(m, _)| m))
}

/// Read one message and the raw bytes written after it in the same frame.
pub async fn read_msg_rest<T: DeserializeOwned>(r: &mut crate::net::RecvStream) -> Result<Option<(T, Vec<u8>)>> {
    match read_frame(r).await? {
        Some(body) => {
            let (msg, rest) = postcard::take_from_bytes(&body)?;
            Ok(Some((msg, rest.to_vec())))
        }
        None => Ok(None),
    }
}

/// Read one message and whatever [`write_msg_extra`] put after it, if
/// anything (`None` when the sender wrote a plain message).
pub async fn read_msg_extra<T: DeserializeOwned, E: DeserializeOwned>(r: &mut crate::net::RecvStream) -> Result<Option<(T, Option<E>)>> {
    match read_frame(r).await? {
        Some(body) => Ok(Some(decode_extra(&body)?)),
        None => Ok(None),
    }
}

/// One length-prefixed frame's body; `Ok(None)` on clean end of stream.
async fn read_frame(r: &mut crate::net::RecvStream) -> Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    if !r.read_exact_or_end(&mut len).await? {
        return Ok(None);
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_MSG {
        bail!("control message too large ({len} bytes)");
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await?;
    Ok(Some(body))
}

fn decode_extra<T: DeserializeOwned, E: DeserializeOwned>(body: &[u8]) -> Result<(T, Option<E>)> {
    let (msg, rest) = postcard::take_from_bytes(body)?;
    let extra = if rest.is_empty() { None } else { postcard::from_bytes(rest).ok() };
    Ok((msg, extra))
}

// ---- Files -------------------------------------------------------------------

/// A file sent to the shared PC, on its own stream of the session: the
/// viewer opens a stream and writes a `FileOffer`; the host answers `Ready`
/// (or `Refused`), the viewer writes the file's bytes and finishes the
/// stream, and the host answers `Saved` once the file is complete.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct FileOffer {
    pub name: String,
    pub size: u64,
    /// Where it was dropped on the streamed monitor (0..1), if it was: the
    /// host saves it to the folder open there when it can tell.
    pub drop_at: Option<(f32, f32)>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum FileReply {
    /// Send the bytes; `folder` is where they'll go.
    Ready { folder: String },
    Saved { path: String },
    Refused { text: String },
}

/// Taking files from the shared PC (Test Bed 2.5.1+), on a file stream like
/// a [`FileOffer`]: the viewer opens a stream and writes one [`FetchRequest`]
/// with [`write_fetch`]; the host answers with one [`FetchReply`] and, for
/// `Get`, the file's bytes, then finishes the stream.
///
/// The frame starts with [`FETCH_MAGIC`]: an older host reads it as a
/// `FileOffer` whose name isn't UTF-8 and drops the stream before saving
/// anything.
pub const FETCH_MAGIC: [u8; 2] = [0x01, 0xFF];

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum FetchRequest {
    /// List folder `dir` (or, with `name`, its subfolder `name`). An empty
    /// `dir` is the host user's home folder.
    List { dir: String, name: Option<String> },
    /// Send file `name` in folder `dir`.
    Get { dir: String, name: String },
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct DirEntry {
    pub name: String,
    pub dir: bool,
    /// Hidden on the host (a dot file, or Windows' hidden attribute).
    pub hidden: bool,
    pub size: u64,
    /// Seconds since 1970, if known.
    pub modified: Option<u64>,
}

/// A folder to start from: home, Downloads, a drive …
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Place {
    pub name: String,
    pub path: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Listing {
    /// The folder listed, as a path on the host.
    pub path: String,
    pub parent: Option<String>,
    /// Folders first, then by name.
    pub entries: Vec<DirEntry>,
    /// Entries left out to keep the reply small.
    pub omitted: u32,
    pub places: Vec<Place>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum FetchReply {
    Listing(Listing),
    /// `size` bytes of the file follow.
    Sending { name: String, size: u64 },
    Refused { text: String },
}

/// Over a LAN session (Test Bed 2.5.1+), on a stream like a file's: the
/// viewer asks to be let in over the internet too, so it can reach the host
/// away from this network. The frame starts with [`LINK_MAGIC`] (an older
/// host drops it, as with [`FETCH_MAGIC`]); the host answers [`LinkReply`].
pub const LINK_MAGIC: [u8; 2] = [0x01, 0xFE];

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct LinkRequest {
    /// The viewer's iroh endpoint id.
    pub client_id: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum LinkReply {
    /// `host_id` is the host's iroh endpoint id; `relay` its home relay.
    Linked { host_id: String, relay: Option<String> },
    Refused { text: String },
}

/// What a file stream starts with.
#[derive(Debug)]
pub enum FileHead {
    Offer(FileOffer),
    Fetch(FetchRequest),
    Link(LinkRequest),
}

pub async fn write_link(w: &mut crate::net::SendStream, req: &LinkRequest) -> Result<()> {
    let mut body = LINK_MAGIC.to_vec();
    body.extend_from_slice(&postcard::to_stdvec(req)?);
    let mut buf = Vec::with_capacity(body.len() + 4);
    buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
    buf.extend_from_slice(&body);
    w.write_all(&buf).await?;
    Ok(())
}

pub async fn write_fetch(w: &mut crate::net::SendStream, req: &FetchRequest) -> Result<()> {
    let mut body = FETCH_MAGIC.to_vec();
    body.extend_from_slice(&postcard::to_stdvec(req)?);
    let mut buf = Vec::with_capacity(body.len() + 4);
    buf.extend_from_slice(&(body.len() as u32).to_le_bytes());
    buf.extend_from_slice(&body);
    w.write_all(&buf).await?;
    Ok(())
}

/// The first message on a file stream; `Ok(None)` if there was none.
pub async fn read_file_head(r: &mut crate::net::RecvStream) -> Result<Option<FileHead>> {
    let Some(body) = read_frame(r).await? else { return Ok(None) };
    Ok(Some(decode_file_head(&body)?))
}

fn decode_file_head(body: &[u8]) -> Result<FileHead> {
    if let Some(rest) = body.strip_prefix(&FETCH_MAGIC[..]) {
        return Ok(FileHead::Fetch(postcard::from_bytes(rest)?));
    }
    if let Some(rest) = body.strip_prefix(&LINK_MAGIC[..]) {
        return Ok(FileHead::Link(postcard::from_bytes(rest)?));
    }
    Ok(FileHead::Offer(postcard::take_from_bytes(body)?.0))
}

/// Clipboard text, each message on a one-way stream of its own (Test Bed
/// 2.3+). A peer that doesn't know them never accepts those streams, so
/// nothing breaks; the host only sends once the viewer has subscribed.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub enum ClipMsg {
    /// Viewer → host: send me the clipboard now and whenever it changes.
    Subscribe,
    /// The other side's clipboard changed to this text.
    Text { text: String },
}

/// Clipboard text beyond this many bytes is cut (at a character boundary).
pub const CLIP_MAX: usize = 256 * 1024;

/// `text` cut to [`CLIP_MAX`] bytes.
pub fn clip_text(text: &str) -> String {
    let mut end = text.len().min(CLIP_MAX);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// Sends one clipboard message on a new stream.
pub async fn send_clip(conn: &crate::net::Conn, msg: &ClipMsg) -> Result<()> {
    let mut s = conn.open_uni().await?;
    write_msg(&mut s, msg).await?;
    s.finish();
    Ok(())
}

/// Reads the message from a stream the peer opened.
pub async fn read_clip(mut r: crate::net::RecvStream) -> Result<Option<ClipMsg>> {
    match tokio::time::timeout(std::time::Duration::from_secs(5), read_msg::<ClipMsg>(&mut r)).await {
        Ok(m) => m,
        Err(_) => bail!("clipboard message timed out"),
    }
}

// ---- Datagrams --------------------------------------------------------------

pub const DG_VIDEO: u8 = 0;
pub const DG_MOTION_ABS: u8 = 1;
pub const DG_MOTION_REL: u8 = 2;
pub const DG_AUDIO: u8 = 3;
/// The floated window's video ([`ClientMsg::Float`]), fragmented like
/// [`DG_VIDEO`]'s.
pub const DG_VIDEO_FLOAT: u8 = 4;
/// Absolute pointer motion within the floated window.
pub const DG_MOTION_FLOAT: u8 = 5;

/// Desktop audio: 48 kHz stereo Opus, one 10 ms frame per datagram.
pub const AUDIO_RATE: u32 = 48_000;
pub const AUDIO_CHANNELS: usize = 2;
pub const AUDIO_FRAME: usize = 480;

/// `tag u8 | seq u32 | opus packet`
pub fn encode_audio(seq: u32, packet: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(5 + packet.len());
    v.push(DG_AUDIO);
    v.extend_from_slice(&seq.to_le_bytes());
    v.extend_from_slice(packet);
    v
}

pub fn decode_audio(d: &[u8]) -> Option<(u32, &[u8])> {
    if d.len() < 5 || d[0] != DG_AUDIO {
        return None;
    }
    Some((u32::from_le_bytes(d[1..5].try_into().ok()?), &d[5..]))
}

/// Pointer motion, sent as an unreliable datagram (latest wins).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Motion {
    /// Normalised position in the streamed monitor, 0..1.
    Abs { seq: u32, x: f32, y: f32 },
    /// Relative motion in host pixels.
    Rel { seq: u32, dx: f32, dy: f32 },
    /// Normalised position in the floated window, 0..1. Shares `seq` with
    /// the others: one pointer.
    Float { seq: u32, x: f32, y: f32 },
}

impl Motion {
    pub fn encode(&self) -> Vec<u8> {
        let (tag, seq, a, b) = match *self {
            Motion::Abs { seq, x, y } => (DG_MOTION_ABS, seq, x, y),
            Motion::Rel { seq, dx, dy } => (DG_MOTION_REL, seq, dx, dy),
            Motion::Float { seq, x, y } => (DG_MOTION_FLOAT, seq, x, y),
        };
        let mut v = Vec::with_capacity(13);
        v.push(tag);
        v.extend_from_slice(&seq.to_le_bytes());
        v.extend_from_slice(&a.to_le_bytes());
        v.extend_from_slice(&b.to_le_bytes());
        v
    }

    pub fn decode(d: &[u8]) -> Option<Self> {
        if d.len() != 13 {
            return None;
        }
        let seq = u32::from_le_bytes(d[1..5].try_into().ok()?);
        let a = f32::from_le_bytes(d[5..9].try_into().ok()?);
        let b = f32::from_le_bytes(d[9..13].try_into().ok()?);
        if !a.is_finite() || !b.is_finite() {
            return None;
        }
        match d[0] {
            DG_MOTION_ABS => Some(Motion::Abs { seq, x: a, y: b }),
            DG_MOTION_REL => Some(Motion::Rel { seq, dx: a, dy: b }),
            DG_MOTION_FLOAT => Some(Motion::Float { seq, x: a, y: b }),
            _ => None,
        }
    }

    pub fn seq(&self) -> u32 {
        match *self {
            Motion::Abs { seq, .. } | Motion::Rel { seq, .. } | Motion::Float { seq, .. } => seq,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_clipboards_are_cut_at_a_character() {
        assert_eq!(clip_text("hi"), "hi");
        let long = "é".repeat(CLIP_MAX);
        let cut = clip_text(&long);
        assert!(cut.len() <= CLIP_MAX && cut.len() >= CLIP_MAX - 1);
        assert!(cut.chars().all(|c| c == 'é'));
    }

    #[test]
    fn fetch_requests_are_not_offers() {
        let req = FetchRequest::Get { dir: "/home/me".into(), name: "a.txt".into() };
        let mut body = FETCH_MAGIC.to_vec();
        body.extend_from_slice(&postcard::to_stdvec(&req).unwrap());
        // An older host decodes a FileOffer and gives up.
        assert!(postcard::take_from_bytes::<FileOffer>(&body).is_err());
        assert!(matches!(decode_file_head(&body).unwrap(), FileHead::Fetch(FetchRequest::Get { name, .. }) if name == "a.txt"));
        let link = LinkRequest { client_id: "abc".into() };
        let mut body = LINK_MAGIC.to_vec();
        body.extend_from_slice(&postcard::to_stdvec(&link).unwrap());
        assert!(postcard::take_from_bytes::<FileOffer>(&body).is_err());
        assert!(matches!(decode_file_head(&body).unwrap(), FileHead::Link(l) if l.client_id == "abc"));
        let offer = FileOffer { name: "b.txt".into(), size: 3, drop_at: None };
        let body = postcard::to_stdvec(&offer).unwrap();
        assert!(matches!(decode_file_head(&body).unwrap(), FileHead::Offer(o) if o.name == "b.txt"));
    }

    #[test]
    fn motion_roundtrip() {
        for m in [Motion::Abs { seq: 7, x: 0.25, y: 0.75 }, Motion::Rel { seq: u32::MAX, dx: -3.5, dy: 12.0 }, Motion::Float { seq: 3, x: 0.5, y: 0.1 }] {
            assert_eq!(Motion::decode(&m.encode()), Some(m));
        }
        assert_eq!(Motion::decode(&[1, 2, 3]), None);
    }

    #[test]
    fn audio_roundtrip() {
        let d = encode_audio(42, &[9, 8, 7]);
        assert_eq!(decode_audio(&d), Some((42, &[9u8, 8, 7][..])));
        assert_eq!(Motion::decode(&d), None);
    }

    #[test]
    fn msg_roundtrip() {
        let m = ClientMsg::Key { code: 30, pressed: true };
        let b = postcard::to_stdvec(&m).unwrap();
        match postcard::from_bytes::<ClientMsg>(&b).unwrap() {
            ClientMsg::Key { code: 30, pressed: true } => {}
            other => panic!("{other:?}"),
        }
    }
}

#[cfg(test)]
mod extras_tests {
    use super::*;

    fn welcome() -> HostMsg {
        HostMsg::Welcome { version: 1, host_name: "pc".into(), monitors: vec![] }
    }

    #[test]
    fn welcome_with_and_without_extras() {
        let plain = postcard::to_stdvec(&welcome()).unwrap();
        let mut extended = plain.clone();
        extended.extend(postcard::to_stdvec(&HostExtras { os: "windows".into() }).unwrap());

        // A new viewer reads the host's OS, or none from an older host.
        let (_, e) = decode_extra::<HostMsg, HostExtras>(&extended).unwrap();
        assert_eq!(e.unwrap().os, "windows");
        let (_, e) = decode_extra::<HostMsg, HostExtras>(&plain).unwrap();
        assert!(e.is_none());
        // An older viewer decodes Welcome alone and ignores the rest.
        assert!(matches!(postcard::from_bytes::<HostMsg>(&extended).unwrap(), HostMsg::Welcome { .. }));
    }

    #[test]
    fn features_follow_extras() {
        let extras = HostExtras { os: "linux".into() };
        let features = HostFeatures { float_window: true, sharp_text: true };
        let mut both = postcard::to_stdvec(&extras).unwrap();
        both.extend(postcard::to_stdvec(&features).unwrap());
        // An older viewer still reads the OS.
        let (_, e) = decode_extra::<HostMsg, HostExtras>(&[postcard::to_stdvec(&welcome()).unwrap(), both.clone()].concat()).unwrap();
        assert_eq!(e.unwrap().os, "linux");
        let (e, f) = decode_welcome_extras(&both);
        assert_eq!(e.unwrap().os, "linux");
        assert_eq!(f, features);
        // An older host: the OS alone, or nothing.
        let (e, f) = decode_welcome_extras(&postcard::to_stdvec(&extras).unwrap());
        assert_eq!((e.unwrap().os.as_str(), f), ("linux", HostFeatures::default()));
        assert!(decode_welcome_extras(&[]).0.is_none());
        // More after the features: older viewers stop before it.
        let more = HostMore { float_picker: true };
        let mut all = both.clone();
        all.extend(postcard::to_stdvec(&more).unwrap());
        assert_eq!(decode_welcome_extras(&all).1, features);
        assert_eq!(decode_welcome_all(&all).2, more);
        assert_eq!(decode_welcome_all(&both).2, HostMore::default());
    }

    #[test]
    fn new_messages_keep_old_numbers() {
        // Appended variants leave the ones before them where they were.
        let b = postcard::to_stdvec(&ClientMsg::SharpText { on: true }).unwrap();
        assert_eq!(b[0], 14);
        let b = postcard::to_stdvec(&HostMsg::FloatEnded { window: 1, text: String::new() }).unwrap();
        assert_eq!(b[0], 8);
    }
}
