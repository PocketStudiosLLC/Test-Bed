//! Folders used lately on the shared PC, for Float's picker: the PC's own
//! recent-files history (GTK's `recently-used.xbel` on Linux, the Recent
//! folder's shortcuts on Windows) and the folders a viewer browsed or floated
//! here (kept in `recent_folders.txt`, newest last).

use std::path::{Path, PathBuf};

/// Test Bed's own history keeps this many folders.
const KEEP: usize = 50;

fn own_file() -> PathBuf {
    crate::paths::data_dir().join("recent_folders.txt")
}

/// `(unix time, path)` lines.
fn read_own(file: &Path) -> Vec<(u64, String)> {
    let Ok(text) = std::fs::read_to_string(file) else { return Vec::new() };
    text.lines()
        .filter_map(|l| {
            let (t, p) = l.split_once('\t')?;
            Some((t.parse().ok()?, p.to_string()))
        })
        .collect()
}

/// Remembers that folder `path` was used just now.
pub fn note(path: &str) {
    note_in(&own_file(), path, crate::unix_now());
}

fn note_in(file: &Path, path: &str, now: u64) {
    if path.is_empty() || path.contains(['\n', '\t']) {
        return;
    }
    let mut all = read_own(file);
    all.retain(|(_, p)| p != path);
    all.push((now, path.to_string()));
    let skip = all.len().saturating_sub(KEEP);
    let text: String = all[skip..].iter().map(|(t, p)| format!("{t}\t{p}\n")).collect();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(file, text) {
        tracing::debug!("recording a recent folder: {e}");
    }
}

/// Up to `limit` folders that still exist, newest first.
pub fn folders(limit: usize) -> Vec<String> {
    let mut all = read_own(&own_file());
    all.extend(os_history());
    merge(all, limit, |p| Path::new(p).is_dir())
}

/// Newest first, each path once, only those `keep` accepts.
fn merge(mut all: Vec<(u64, String)>, limit: usize, keep: impl Fn(&str) -> bool) -> Vec<String> {
    all.sort_by_key(|a| std::cmp::Reverse(a.0));
    let mut out: Vec<String> = Vec::new();
    for (_, p) in all {
        let p = p.trim_end_matches(['/', '\\']).to_string();
        let p = if p.is_empty() || p.ends_with(':') { format!("{p}{}", std::path::MAIN_SEPARATOR) } else { p };
        if out.len() >= limit {
            break;
        }
        if !out.contains(&p) && keep(&p) {
            out.push(p);
        }
    }
    out
}

/// The folder a recent item is in (or is).
fn folder_of(path: &str) -> Option<String> {
    let p = Path::new(path);
    if p.is_dir() {
        return Some(path.to_string());
    }
    p.parent().map(|d| d.display().to_string()).filter(|d| !d.is_empty())
}

#[cfg(unix)]
fn os_history() -> Vec<(u64, String)> {
    let Some(home) = std::env::var_os("HOME") else { return Vec::new() };
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(home).join(".local/share"));
    let Ok(xml) = std::fs::read_to_string(data.join("recently-used.xbel")) else { return Vec::new() };
    xbel_items(&xml).into_iter().filter_map(|(t, p)| Some((t, folder_of(&p)?))).collect()
}

#[cfg(windows)]
fn os_history() -> Vec<(u64, String)> {
    let Some(appdata) = std::env::var_os("APPDATA") else { return Vec::new() };
    let dir = PathBuf::from(appdata).join(r"Microsoft\Windows\Recent");
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    read.filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .filter_map(|e| {
            let t = e.metadata().ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
            let bytes = std::fs::read(e.path()).ok()?;
            Some((t, folder_of(&lnk_target(&bytes)?)?))
        })
        .collect()
}

#[cfg(not(any(unix, windows)))]
fn os_history() -> Vec<(u64, String)> {
    Vec::new()
}

/// `(modified, path)` of each local file in a `recently-used.xbel`.
#[cfg_attr(not(unix), allow(dead_code))]
fn xbel_items(xml: &str) -> Vec<(u64, String)> {
    let attr = |tag: &str, name: &str| -> Option<String> {
        let start = tag.find(&format!(" {name}=\""))? + name.len() + 3;
        let len = tag[start..].find('"')?;
        Some(tag[start..start + len].to_string())
    };
    xml.split("<bookmark ")
        .skip(1)
        .filter_map(|b| {
            let tag = &b[..b.find('>')?];
            let tag = format!(" {tag}");
            let href = attr(&tag, "href")?;
            let path = percent_decode(href.strip_prefix("file://")?)?;
            let when = attr(&tag, "visited").or_else(|| attr(&tag, "modified")).and_then(|t| iso_to_unix(&t)).unwrap_or(0);
            Some((when, unescape_xml(&path)))
        })
        .collect()
}

#[cfg_attr(not(unix), allow(dead_code))]
fn unescape_xml(s: &str) -> String {
    s.replace("&amp;", "&").replace("&apos;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">")
}

#[cfg_attr(not(unix), allow(dead_code))]
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).ok()?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg_attr(not(unix), allow(dead_code))]
/// `2026-12-01T10:20:30.123Z` → seconds since 1970 (UTC; the offset, if
/// any, ignored).
fn iso_to_unix(s: &str) -> Option<u64> {
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    // Days from civil (Howard Hinnant).
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + h * 3600 + mi * 60 + se).ok()
}

/// Where a Windows shortcut (`.lnk`) points: its LinkInfo's local path.
#[cfg_attr(not(windows), allow(dead_code))]
fn lnk_target(b: &[u8]) -> Option<String> {
    let u16_at = |o: usize| Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?) as usize);
    let u32_at = |o: usize| Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?) as usize);
    if u32_at(0)? != 0x4C {
        return None;
    }
    let flags = u32_at(0x14)?;
    let mut at = 0x4C;
    if flags & 0x1 != 0 {
        at += 2 + u16_at(at)?; // HasLinkTargetIDList
    }
    if flags & 0x2 == 0 {
        return None; // no LinkInfo
    }
    let info = at;
    let header = u32_at(info + 4)?;
    let info_flags = u32_at(info + 8)?;
    if info_flags & 0x1 == 0 {
        return None; // not on a local volume
    }
    let suffix_at = info + u32_at(info + 0x18)?;
    let ansi = |o: usize| -> Option<String> {
        let s = b.get(o..)?;
        let end = s.iter().position(|&c| c == 0)?;
        Some(String::from_utf8_lossy(&s[..end]).into_owned())
    };
    let base = if header >= 0x24 {
        let o = info + u32_at(info + 0x1C)?;
        let s = b.get(o..)?;
        let units: Vec<u16> = s.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
        String::from_utf16(&units).ok()?
    } else {
        ansi(info + u32_at(info + 0x10)?)?
    };
    let suffix = ansi(suffix_at).unwrap_or_default();
    let path = format!("{base}{suffix}");
    (!path.is_empty()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_gtk_history() {
        let xml = r#"<?xml version="1.0"?>
<xbel version="1.0">
  <bookmark href="file:///home/me/Documents/My%20Report.pdf" added="2026-01-01T00:00:00Z" modified="2026-12-01T10:20:30.5Z" visited="2026-12-02T00:00:00Z">
  </bookmark>
  <bookmark href="https://example.com/x" modified="2026-12-03T00:00:00Z"></bookmark>
  <bookmark href="file:///tmp/a&amp;b" modified="2026-12-03T00:00:00Z"/>
</xbel>"#;
        let items = xbel_items(xml);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].1, "/home/me/Documents/My Report.pdf");
        assert_eq!(items[0].0, iso_to_unix("2026-12-02T00:00:00Z").unwrap());
        assert_eq!(items[1].1, "/tmp/a&b");
    }

    #[test]
    fn iso_dates() {
        assert_eq!(iso_to_unix("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(iso_to_unix("2000-03-01T12:00:00Z"), Some(951_912_000));
        assert_eq!(iso_to_unix("nope"), None);
    }

    #[test]
    fn newest_first_once_each() {
        let all = vec![(5, "/a".to_string()), (9, "/b/".to_string()), (7, "/a".to_string()), (1, "/gone".to_string())];
        assert_eq!(merge(all, 10, |p| p != "/gone"), ["/b", "/a"]);
        assert_eq!(merge(vec![(1, r"C:\".to_string())], 10, |_| true), [format!("C:{}", std::path::MAIN_SEPARATOR)]);
    }

    #[test]
    fn own_history_moves_to_the_end_and_is_capped() {
        let file = std::env::temp_dir().join(format!("tb-recent-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&file);
        for i in 0..(KEEP as u64 + 5) {
            note_in(&file, &format!("/d{i}"), i);
        }
        note_in(&file, "/d10", 1000);
        let own = read_own(&file);
        assert_eq!(own.len(), KEEP);
        assert_eq!(own.last().unwrap(), &(1000, "/d10".to_string()));
        assert_eq!(own.iter().filter(|(_, p)| p == "/d10").count(), 1);
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn reads_shortcut_targets() {
        // Header, no ID list, a LinkInfo with an ANSI local path.
        let mut b = vec![0u8; 0x4C];
        b[0] = 0x4C;
        b[0x14] = 0x2; // HasLinkInfo
        let base = b"C:\\Users\\me\\Documents\0";
        let suffix = b"\0";
        let header = 0x1Cu32;
        let base_off = header;
        let suffix_off = base_off + base.len() as u32;
        let size = suffix_off + suffix.len() as u32;
        let mut info = Vec::new();
        for v in [size, header, 1, 0, base_off, 0, suffix_off] {
            info.extend_from_slice(&v.to_le_bytes());
        }
        info.extend_from_slice(base);
        info.extend_from_slice(suffix);
        b.extend(info);
        assert_eq!(lnk_target(&b).as_deref(), Some(r"C:\Users\me\Documents"));
        assert_eq!(lnk_target(&[0; 10]), None);
    }
}
