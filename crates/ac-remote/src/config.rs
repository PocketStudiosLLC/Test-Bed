//! User configuration files (`~/.config/test-bed/remote/{host,client}.toml`).

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::paths::config_dir;

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(default)]
pub struct HostConfig {
    /// Address to listen on.
    pub listen: String,
    /// Monitor to stream: "auto" (focused monitor) or a name such as "DP-1".
    pub monitor: String,
    /// "native", or a height like "720p", "900p", "1080p".
    pub resolution: String,
    pub fps: u32,
    pub bitrate_kbps: u32,
    /// "auto", "nvenc", "qsv", "mf" (Windows) or "x264".
    pub encoder: String,
    pub show_cursor_in_stream: bool,
    pub notify_on_connect: bool,
    /// Forward desktop audio (the default output) to the client.
    pub audio: bool,
    /// Device name presented to clients. Empty = hostname.
    pub name: String,
    /// Accept PCs paired over the internet (spec3).
    pub internet: bool,
    /// Relay server for internet connections. Empty = n0's public relays.
    pub relay: String,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            listen: format!("0.0.0.0:{}", crate::DEFAULT_PORT),
            monitor: "auto".into(),
            resolution: "native".into(),
            fps: 60,
            bitrate_kbps: 15_000,
            encoder: "auto".into(),
            show_cursor_in_stream: false,
            notify_on_connect: true,
            audio: true,
            name: String::new(),
            internet: false,
            relay: String::new(),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(default)]
pub struct ClientConfig {
    /// Host to connect to when none is given (name from known_hosts).
    pub default_host: String,
    pub fullscreen: bool,
    /// Key chord that releases the keyboard grab (never forwarded).
    pub release_chord: String,
    /// "auto", "vaapi" or "software".
    pub decoder: String,
    /// Optional overrides of host defaults. Empty / 0 = host default.
    pub resolution: String,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub monitor: String,
    /// Show the stats overlay when the viewer opens.
    pub show_stats: bool,
    /// Device name presented to hosts. Empty = hostname.
    pub name: String,
    /// Relay server for internet connections. Empty = n0's public relays.
    pub relay: String,
    /// Where files received from other PCs go. Empty = Downloads.
    pub receive_dir: String,
    /// Receive files opens where it was last, per PC (by fingerprint).
    pub receive_last: std::collections::BTreeMap<String, String>,
    /// What's starred in Float's picker, per PC (by fingerprint).
    pub float_stars: std::collections::BTreeMap<String, FloatStars>,
}

/// Starred in Float's picker: shown first.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
#[serde(default)]
pub struct FloatStars {
    /// Apps, by [`crate::proto::WindowEntry::app`].
    pub apps: Vec<String>,
    /// Folders, by their path on the PC.
    pub folders: Vec<String>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            default_host: String::new(),
            fullscreen: false,
            release_chord: "Ctrl+Alt+Shift+Q".into(),
            decoder: "auto".into(),
            resolution: String::new(),
            fps: 0,
            bitrate_kbps: 0,
            monitor: String::new(),
            show_stats: false,
            name: String::new(),
            relay: String::new(),
            receive_dir: String::new(),
            receive_last: Default::default(),
            float_stars: Default::default(),
        }
    }
}

fn load<T: Default + for<'de> Deserialize<'de>>(file: &str) -> Result<T> {
    let path = config_dir().join(file);
    match std::fs::read_to_string(&path) {
        Ok(s) => toml::from_str(&s).with_context(|| format!("parsing {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

impl HostConfig {
    pub fn load() -> Result<Self> {
        load("host.toml")
    }
    pub fn save(&self) -> Result<()> {
        crate::paths::write_private(&config_dir().join("host.toml"), toml::to_string_pretty(self)?.as_bytes(), 0o644)
    }
    pub fn device_name(&self) -> String {
        if self.name.is_empty() { crate::hostname() } else { self.name.clone() }
    }
}

impl ClientConfig {
    pub fn load() -> Result<Self> {
        load("client.toml")
    }
    pub fn save(&self) -> Result<()> {
        crate::paths::write_private(&config_dir().join("client.toml"), toml::to_string_pretty(self)?.as_bytes(), 0o644)
    }
    pub fn device_name(&self) -> String {
        if self.name.is_empty() { crate::hostname() } else { self.name.clone() }
    }

    /// The stream asked of hosts: what this file overrides, the host's own
    /// default for the rest. A resolution that doesn't parse is ignored.
    pub fn stream_settings(&self) -> crate::proto::StreamSettings {
        let resolution = parse_resolution(&self.resolution).unwrap_or_else(|e| {
            tracing::warn!("client.toml: {e:#}; using the host's resolution");
            None
        });
        crate::proto::StreamSettings {
            max_height: resolution,
            fps: (self.fps > 0).then_some(self.fps),
            bitrate_kbps: (self.bitrate_kbps > 0).then_some(self.bitrate_kbps),
            monitor: (!self.monitor.trim().is_empty()).then(|| self.monitor.trim().to_string()),
            show_cursor: None,
        }
    }
}

/// Parse "720p" / "1080" / "native" into an optional max height.
pub fn parse_resolution(s: &str) -> Result<Option<u32>> {
    let s = s.trim().to_ascii_lowercase();
    if s.is_empty() || s == "native" {
        return Ok(None);
    }
    let n: u32 = s.trim_end_matches('p').parse().with_context(|| format!("invalid resolution {s:?}"))?;
    anyhow::ensure!((144..=4320).contains(&n), "resolution {n}p out of range");
    Ok(Some(n))
}

#[cfg(test)]
mod tests {
    #[test]
    fn resolution() {
        assert_eq!(super::parse_resolution("720p").unwrap(), Some(720));
        assert_eq!(super::parse_resolution("native").unwrap(), None);
        assert!(super::parse_resolution("abc").is_err());
    }

    #[test]
    fn stream_settings() {
        let s = super::ClientConfig::default().stream_settings();
        assert!(s.max_height.is_none() && s.fps.is_none() && s.bitrate_kbps.is_none() && s.monitor.is_none());
        let c = super::ClientConfig { resolution: "1080p".into(), fps: 30, bitrate_kbps: 20_000, monitor: " DP-1 ".into(), ..Default::default() };
        let s = c.stream_settings();
        assert_eq!((s.max_height, s.fps, s.bitrate_kbps, s.monitor.as_deref()), (Some(1080), Some(30), Some(20_000), Some("DP-1")));
        let bad = super::ClientConfig { resolution: "huge".into(), ..Default::default() };
        assert!(bad.stream_settings().max_height.is_none());
    }

    #[test]
    fn per_pc_settings_round_trip() {
        let mut c = super::ClientConfig::default();
        c.receive_last.insert("ab:cd".into(), "/home/me/Pictures".into());
        c.float_stars.insert("ab:cd".into(), super::FloatStars { apps: vec!["firefox".into()], folders: vec![r"C:\Users\me".into()] });
        let text = toml::to_string_pretty(&c).unwrap();
        let back: super::ClientConfig = toml::from_str(&text).unwrap();
        assert_eq!(back.receive_last, c.receive_last);
        assert_eq!(back.float_stars, c.float_stars);
        // Files from before these settings still load.
        let old: super::ClientConfig = toml::from_str("receive_dir = \"/tmp\"").unwrap();
        assert!(old.receive_last.is_empty() && old.float_stars.is_empty());
    }
}
