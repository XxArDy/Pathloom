//! Screenshots on a task (`task_info.<ID>.shots`, m11 §10): proof that can be looked at.

use crate::error::{Error, Result};
use crate::fsutil::{format_secs, now_rfc3339, now_secs};
use crate::project::{Project, check_artifact};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Most screenshots one task keeps.
pub const MAX_SHOTS: usize = 20;
/// Largest screenshot file.
pub const MAX_SHOT_BYTES: u64 = 10 * 1024 * 1024;
const EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "webp", "gif"];

/// One screenshot attached to a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Shot {
    /// Project-relative path of the image.
    pub path: String,
    /// `before` | `after`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// `dark` | `light`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub caption: String,
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub by: String,
}

fn bad(msg: impl Into<String>) -> Error {
    Error::InvalidSpec(msg.into())
}

fn choice(name: &str, v: Option<&str>, allowed: [&str; 2]) -> Result<Option<String>> {
    match v.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(x) if allowed.contains(&x) => Ok(Some(x.into())),
        Some(x) => Err(bad(format!("shot {name} `{x}` must be {} or {}", allowed[0], allowed[1]))),
    }
}

impl Project {
    /// Attach an image to a task. `path` is project-relative or absolute; a file outside the project is copied to
    /// `.pathloom/artifacts/<TASK>/<UTC yyyymmdd-hhmmss>[-label][-theme].<ext>` (git-ignored). Only png, jpg, jpeg,
    /// webp, gif up to 10 MiB. Returns the stage and the stored shot.
    pub fn add_shot(
        &self,
        task_id: &str,
        path: &str,
        label: Option<&str>,
        theme: Option<&str>,
        caption: Option<&str>,
        by: &str,
    ) -> Result<(crate::Stage, Shot)> {
        let (label, theme) = (choice("label", label, ["before", "after"])?, choice("theme", theme, ["dark", "light"])?);
        let caption = caption.map(|c| c.replace(['\r', '\n'], " ").trim().to_string()).unwrap_or_default();
        if caption.chars().count() > 300 {
            return Err(bad("shot caption must be at most 300 characters"));
        }
        if task_id.is_empty() || !task_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(Error::InvalidKey(task_id.into()));
        }
        let stage = self.load_stage(crate::stage_key_of(task_id))?;
        if !stage.task_ids().contains(task_id) {
            return Err(Error::NotFound(format!("task {task_id}")));
        }
        if stage.task_info.get(task_id).is_some_and(|i| i.shots.len() >= MAX_SHOTS) {
            return Err(bad(format!("task {task_id} has {MAX_SHOTS} screenshots already")));
        }
        // No network shares or device paths (reading them can leak credentials or hang), on every OS.
        let given = Path::new(path.trim());
        let net = ["\\\\", "//"].iter().any(|p| path.trim().starts_with(p))
            || matches!(given.components().next(), Some(std::path::Component::Prefix(p)) if !matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)));
        if net {
            return Err(bad("a screenshot cannot be a network share or device path"));
        }
        let src: PathBuf = if given.is_absolute() { given.into() } else { self.root.join(check_artifact(path)?) };
        let ext = src.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
        if !EXTENSIONS.contains(&ext.as_str()) {
            return Err(bad(format!("a screenshot must be an image ({})", EXTENSIONS.join(", "))));
        }
        let missing = || Error::NotFound(format!("file {}", src.display()));
        // A link would let a `.png` name stand for any file the user can read.
        let meta = std::fs::symlink_metadata(&src).map_err(|_| missing())?;
        if meta.file_type().is_symlink() {
            return Err(bad("a screenshot cannot be a symbolic link"));
        }
        if !meta.is_file() {
            return Err(missing());
        }
        if meta.len() > MAX_SHOT_BYTES {
            return Err(bad("a screenshot must be at most 10 MiB"));
        }
        let mut file = std::fs::File::open(&src).map_err(|_| missing())?;
        let mut head = [0u8; 12];
        let n = std::io::Read::read(&mut file, &mut head).unwrap_or(0);
        if !is_image(&head[..n]) {
            return Err(bad("the file is not a png, jpg, gif or webp image"));
        }
        let inside = std::fs::canonicalize(&src)
            .ok()
            .and_then(|c| Some(c.strip_prefix(std::fs::canonicalize(&self.root).ok()?).ok()?.to_path_buf()));
        let (rel, copied) = match inside {
            Some(r) => (r.to_string_lossy().replace('\\', "/"), false),
            None => (self.copy_shot(file, task_id, label.as_deref(), theme.as_deref(), &ext)?, true),
        };
        let shot = Shot { path: rel, label, theme, caption, at: now_rfc3339(), by: by.into() };
        // Limit and duplicates are checked again under the plan lock: another call may have run since the check above.
        let edited = self.edit_task_info(task_id, |i| {
            if i.shots.iter().any(|s| s.path == shot.path) {
                return Ok(());
            }
            if i.shots.len() >= MAX_SHOTS {
                return Err(bad(format!("task {task_id} has {MAX_SHOTS} screenshots already")));
            }
            i.shots.push(shot.clone());
            Ok(())
        });
        match edited {
            Ok(s) => Ok((s, shot)),
            Err(e) => {
                if copied {
                    let _ = std::fs::remove_file(self.root.join(&shot.path));
                }
                Err(e)
            }
        }
    }

    /// Copy the already opened image to `.pathloom/artifacts/<TASK>/...`. At most [`MAX_SHOT_BYTES`] are read, so a
    /// file that grew after the size check is refused instead of copied whole.
    fn copy_shot(&self, file: std::fs::File, task_id: &str, label: Option<&str>, theme: Option<&str>, ext: &str) -> Result<String> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = file;
        file.seek(SeekFrom::Start(0))?;
        let stamp: String = format_secs(now_secs()).chars().filter(char::is_ascii_digit).collect(); // yyyymmddhhmmss
        let mut name = format!("{}-{}", &stamp[..8], &stamp[8..]);
        for part in [label, theme].into_iter().flatten() {
            name.push('-');
            name.push_str(part);
        }
        let dir = format!(".pathloom/artifacts/{task_id}");
        std::fs::create_dir_all(self.root.join(&dir))?;
        let artifacts = std::fs::canonicalize(self.root.join(".pathloom/artifacts"))?;
        if !std::fs::canonicalize(self.root.join(&dir))?.starts_with(&artifacts) {
            return Err(Error::OutsideProject(dir));
        }
        let mut rel = format!("{dir}/{name}.{ext}");
        let mut n = 1;
        while self.root.join(&rel).exists() {
            n += 1;
            rel = format!("{dir}/{name}-{n}.{ext}");
        }
        let dest = self.root.join(&rel);
        let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(&dest)?;
        let copied = std::io::copy(&mut file.take(MAX_SHOT_BYTES + 1), &mut out);
        drop(out);
        if !copied.as_ref().is_ok_and(|n| *n <= MAX_SHOT_BYTES) {
            let _ = std::fs::remove_file(&dest);
            return Err(copied.err().map_or_else(|| bad("a screenshot must be at most 10 MiB"), Error::from));
        }
        self.ensure_gitignore();
        Ok(rel)
    }
}

/// Magic bytes of png, jpeg, gif and webp.
fn is_image(h: &[u8]) -> bool {
    h.starts_with(b"\x89PNG\r\n\x1a\n")
        || h.starts_with(&[0xFF, 0xD8, 0xFF])
        || h.starts_with(b"GIF87a")
        || h.starts_with(b"GIF89a")
        || (h.len() >= 12 && &h[..4] == b"RIFF" && &h[8..12] == b"WEBP")
}
