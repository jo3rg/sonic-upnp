//! Playlists created by apps. They live as `.m3u8` files in the data directory, so the music share
//! is never written to; the user's own playlist files stay read-only.

use crate::index::LibraryIndex;
use crate::model::Playlist;
use crate::scanner::stable_track_id;
use anyhow::{Context, Result};
use chrono::Utc;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub struct ManagedPlaylist {
    file: PathBuf,
    pub name: String,
    pub comment: String,
    pub created: i64,
    /// Track paths, including those that are currently missing from the library.
    pub paths: Vec<String>,
}

impl ManagedPlaylist {
    pub fn new(dir: &Path, name: &str) -> Self {
        Self {
            file: dir.join(format!("{}.m3u8", Uuid::new_v4())),
            name: name.to_string(),
            comment: String::new(),
            created: Utc::now().timestamp(),
            paths: Vec::new(),
        }
    }

    pub fn read(file: &Path) -> Result<Self> {
        let text = fs::read_to_string(file)
            .with_context(|| format!("could not read playlist {}", file.display()))?;
        let mut out = Self {
            file: file.to_path_buf(),
            name: "Playlist".to_string(),
            comment: String::new(),
            created: 0,
            paths: Vec::new(),
        };
        for line in text.lines() {
            if let Some(v) = line.strip_prefix("#PLAYLIST:") {
                out.name = v.to_string();
            } else if let Some(v) = line.strip_prefix("#SONIC-COMMENT:") {
                out.comment = v.to_string();
            } else if let Some(v) = line.strip_prefix("#SONIC-CREATED:") {
                out.created = v.parse().unwrap_or(0);
            } else if !line.is_empty() && !line.starts_with('#') {
                out.paths.push(line.to_string());
            }
        }
        Ok(out)
    }

    pub fn write(&self) -> Result<()> {
        let one_line = |s: &str| s.replace(['\r', '\n'], " ");
        let mut text = format!(
            "#EXTM3U\n#PLAYLIST:{}\n#SONIC-COMMENT:{}\n#SONIC-CREATED:{}\n",
            one_line(&self.name),
            one_line(&self.comment),
            self.created
        );
        for p in &self.paths {
            text.push_str(p);
            text.push('\n');
        }
        let tmp = self.file.with_extension("tmp");
        fs::write(&tmp, text)?;
        fs::rename(&tmp, &self.file)?;
        Ok(())
    }

    pub fn path(&self) -> String {
        self.file.to_string_lossy().to_string()
    }

    /// Remove entries by their position among the tracks apps can see.
    pub fn remove_visible(&mut self, positions: &[usize], index: &LibraryIndex) {
        let mut visible = 0;
        self.paths.retain(|p| {
            if index.get_track(stable_track_id(p)).is_none() {
                return true;
            }
            visible += 1;
            !positions.contains(&(visible - 1))
        });
    }

    fn resolve(&self, index: &LibraryIndex) -> Playlist {
        Playlist {
            name: self.name.clone(),
            path: self.path(),
            track_ids: self
                .paths
                .iter()
                .map(|p| stable_track_id(p))
                .filter(|id| index.get_track(*id).is_some())
                .collect(),
        }
    }
}

/// The user's playlist files plus the managed ones in `dir`, sorted by name.
pub fn merge_managed(dir: &Path, scanned: &[Playlist], index: &LibraryIndex) -> Vec<Playlist> {
    let files = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    let mut out: Vec<Playlist> = files
        .filter(|p| p.extension().is_some_and(|e| e == "m3u8"))
        .filter_map(|p| ManagedPlaylist::read(&p).ok())
        .map(|p| p.resolve(index))
        .chain(scanned.iter().cloned())
        .collect();
    out.sort_by_cached_key(|p| (p.name.to_lowercase(), p.path.clone()));
    out
}
