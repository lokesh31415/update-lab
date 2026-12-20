// SPDX-License-Identifier: GPL-3.0-or-later
//! Portable folders: the new archive's files replace the old ones in place.
//!
//! The archive is unpacked into `.update-staged` inside the folder with the
//! system's `tar` (Windows 10 and later ship one that also reads zip files).
//! Its one top folder holds the programs and licence files; each of those
//! replaces the file or folder of the same name, and the replaced ones wait
//! in `.update-old` until the restart. Files the user added are left alone.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{Prepared, make_executable};

const STAGED: &str = ".update-staged";
const OLD: &str = ".update-old";

pub(super) fn prepare(dir: &Path, exe_name: &str, archive: &Path) -> Result<Prepared, String> {
    let staging = dir.join(STAGED);
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|e| format!("cannot clear an earlier update: {e}"))?;
    }
    fs::create_dir_all(&staging)
        .map_err(|e| format!("FerroSchem cannot write to {}: {e}", dir.display()))?;
    let flags = if cfg!(windows) { "-xf" } else { "-xzf" };
    let out = Command::new("tar")
        .arg(flags)
        .arg(archive)
        .arg("-C")
        .arg(&staging)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot unpack the update: {e}"))?;
    if !out.status.success() {
        let _ = fs::remove_dir_all(&staging);
        let detail = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(format!("cannot unpack the update: {detail}"));
    }
    let top = match single_folder(&staging) {
        Some(top) if top.join(exe_name).is_file() => top,
        _ => {
            let _ = fs::remove_dir_all(&staging);
            return Err("the update archive does not hold this program".to_owned());
        }
    };
    make_executable(&top.join(exe_name))?;
    Ok(Prepared::Portable {
        dir: dir.to_path_buf(),
        staged: top,
        exe_name: exe_name.to_owned(),
    })
}

fn single_folder(staging: &Path) -> Option<PathBuf> {
    let mut entries = fs::read_dir(staging).ok()?.flatten();
    let first = entries.next()?.path();
    (entries.next().is_none() && first.is_dir()).then_some(first)
}

/// Replace each top-level entry of `staged` in `dir`. Returns the folder
/// holding what was replaced, removed after the restart.
pub(super) fn swap(dir: &Path, staged: &Path) -> Result<PathBuf, String> {
    let old = dir.join(OLD);
    if old.exists() {
        fs::remove_dir_all(&old).map_err(|e| format!("cannot clear an earlier update: {e}"))?;
    }
    fs::create_dir_all(&old).map_err(|e| format!("cannot make room for the update: {e}"))?;
    let names: Vec<_> = fs::read_dir(staged)
        .map_err(|e| format!("cannot read the update: {e}"))?
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    // (replaced: moved aside, so it goes back on failure; added: new name).
    let mut done: Vec<(std::ffi::OsString, bool)> = Vec::new();
    for name in names {
        let target = dir.join(&name);
        let existed = target.exists();
        let step = (|| {
            if existed {
                fs::rename(&target, old.join(&name))?;
            }
            fs::rename(staged.join(&name), &target)
        })();
        if let Err(e) = step {
            roll_back(dir, &old, staged, &done);
            if existed && !target.exists() {
                let _ = fs::rename(old.join(&name), &target);
            }
            return Err(format!(
                "cannot replace {}: {e}; the old files were put back",
                name.to_string_lossy()
            ));
        }
        done.push((name, existed));
    }
    let _ = fs::remove_dir_all(dir.join(STAGED));
    Ok(old)
}

fn roll_back(dir: &Path, old: &Path, staged: &Path, done: &[(std::ffi::OsString, bool)]) {
    for (name, existed) in done.iter().rev() {
        let target = dir.join(name);
        let _ = fs::rename(&target, staged.join(name));
        if *existed {
            let _ = fs::rename(old.join(name), &target);
        }
    }
}

pub(super) fn cleanup(dir: &Path) {
    let _ = fs::remove_dir_all(dir.join(STAGED));
    let _ = fs::remove_dir_all(dir.join(OLD));
}
