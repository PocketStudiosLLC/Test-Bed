//! What Test Bed installed on which iPhone, and the original packages kept to
//! sign them again: `~/.local/share/test-bed/ios/`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledApp {
    pub udid: String,
    pub device_name: String,
    pub name: String,
    /// As installed: the original id with the team id appended.
    pub bundle_id: String,
    /// The kept original package, for `refresh`.
    pub source: Option<PathBuf>,
    pub team: String,
    pub account: String,
    pub installed: DateTime<Utc>,
    /// When the provisioning profile runs out (7 days for a free Apple ID).
    pub expires: DateTime<Utc>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Installs {
    pub apps: Vec<InstalledApp>,
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")
    });
    base.join("test-bed/ios")
}

fn db_path() -> PathBuf {
    data_dir().join("installed.json")
}

impl Installs {
    pub fn load() -> Result<Self> {
        match std::fs::read(db_path()) {
            Ok(b) => serde_json::from_slice(&b).context("installed.json is damaged"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self) -> Result<()> {
        let p = db_path();
        std::fs::create_dir_all(p.parent().unwrap())?;
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, p)?;
        Ok(())
    }

    pub fn find(&self, udid: &str, bundle_id: &str) -> Option<&InstalledApp> {
        self.apps.iter().find(|a| a.udid == udid && a.bundle_id == bundle_id)
    }

    pub fn upsert(&mut self, app: InstalledApp) {
        self.remove(&app.udid, &app.bundle_id);
        self.apps.push(app);
    }

    pub fn remove(&mut self, udid: &str, bundle_id: &str) {
        self.apps.retain(|a| !(a.udid == udid && a.bundle_id == bundle_id));
    }
}

/// Copies the package into Test Bed's store (once) and returns the copy's path.
pub fn keep_copy(udid: &str, src: &Path) -> Result<PathBuf> {
    let dir = data_dir().join("apps").join(udid);
    if src.starts_with(&dir) {
        return Ok(src.to_path_buf());
    }
    std::fs::create_dir_all(&dir)?;
    let dst = dir.join(src.file_name().context("package has no file name")?);
    if src.is_dir() {
        if dst.exists() {
            std::fs::remove_dir_all(&dst)?;
        }
        copy_dir(src, &dst)?;
    } else {
        std::fs::copy(src, &dst).with_context(|| format!("couldn't copy {}", src.display()))?;
    }
    Ok(dst)
}

fn copy_dir(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let to = dst.join(e.file_name());
        let ft = e.file_type()?;
        if ft.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(e.path())?, to)?;
        } else if ft.is_dir() {
            copy_dir(&e.path(), &to)?;
        } else {
            std::fs::copy(e.path(), to)?;
        }
    }
    Ok(())
}

/// A fresh working directory for signing an .app copy.
pub fn scratch_dir() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache")
    });
    let dir = base.join("test-bed/ios").join(format!("sign-{}", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}
