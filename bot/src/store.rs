//! The bot's records, one JSON file each, in a directory only it can read (they hold keys).
//! A write goes to a temporary file that is synced and then renamed over the old one, so a
//! power cut leaves either the old record or the new one, never half of either.

use serde::{de::DeserializeOwned, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub struct Store {
    dir: PathBuf,
}

fn safe(key: &str) -> bool {
    !key.is_empty() && key.len() <= 80 && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Store {
    pub fn open(dir: &Path) -> std::io::Result<Store> {
        fs::create_dir_all(dir)?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        Ok(Store { dir: dir.to_path_buf() })
    }

    fn path(&self, key: &str) -> std::io::Result<PathBuf> {
        if !safe(key) {
            return Err(std::io::Error::other(format!("not a record name: {key}")));
        }
        Ok(self.dir.join(format!("{key}.json")))
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> std::io::Result<Option<T>> {
        match fs::read(self.path(key)?) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(std::io::Error::other),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn put<T: Serialize>(&self, key: &str, value: &T) -> std::io::Result<()> {
        let path = self.path(key)?;
        let tmp = self.dir.join(format!(".{key}.tmp"));
        let mut f = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(value).map_err(std::io::Error::other)?)?;
        f.sync_all()?;
        fs::rename(&tmp, &path)?;
        File::open(&self.dir)?.sync_all()
    }

    /// Removes a record; a missing one is not an error.
    pub fn delete(&self, key: &str) -> std::io::Result<()> {
        match fs::remove_file(self.path(key)?) {
            Ok(()) => File::open(&self.dir)?.sync_all(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Names of the records starting with `prefix`.
    pub fn keys(&self, prefix: &str) -> std::io::Result<Vec<String>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if let Some(key) = name.strip_suffix(".json") {
                if key.starts_with(prefix) && safe(key) {
                    out.push(key.to_string());
                }
            }
        }
        out.sort();
        Ok(out)
    }
}
