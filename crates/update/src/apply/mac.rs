// SPDX-License-Identifier: GPL-3.0-or-later
//! macOS: the app bundle from the new disk image replaces the running one.
//!
//! The image is attached read-only without showing it in the Finder, its
//! `.app` is copied with `ditto` (which keeps links, modes and extended
//! attributes) to a hidden folder beside the installed bundle, and the image
//! is detached. The copy is made by this app, not a browser, so macOS does
//! not mark it as downloaded and opens it without asking.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::Prepared;

fn stem(bundle: &Path) -> String {
    bundle
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "FerroSchem".to_owned())
}

fn staged_path(bundle: &Path) -> PathBuf {
    bundle.with_file_name(format!(".{}-update.app", stem(bundle)))
}

fn old_path(bundle: &Path, pid: u32) -> PathBuf {
    bundle.with_file_name(format!(".{}-old-{pid}.app", stem(bundle)))
}

pub(super) fn prepare(bundle: &Path, dmg: &Path) -> Result<Prepared, String> {
    let staged = staged_path(bundle);
    if staged.exists() {
        fs::remove_dir_all(&staged).map_err(|e| format!("cannot clear an earlier update: {e}"))?;
    }
    let mount = dmg.with_extension("mount");
    let _ = fs::remove_dir(&mount);
    fs::create_dir_all(&mount).map_err(|e| format!("cannot open the disk image: {e}"))?;
    run(
        Command::new("/usr/bin/hdiutil")
            .args(["attach", "-nobrowse", "-noautoopen", "-readonly", "-quiet"])
            .arg("-mountpoint")
            .arg(&mount)
            .arg(dmg),
        "open the disk image",
    )?;
    let copied = copy_app(&mount, &staged);
    if run(
        Command::new("/usr/bin/hdiutil")
            .args(["detach", "-quiet"])
            .arg(&mount),
        "close the disk image",
    )
    .is_err()
    {
        let _ = Command::new("/usr/bin/hdiutil")
            .args(["detach", "-force", "-quiet"])
            .arg(&mount)
            .status();
    }
    let _ = fs::remove_dir(&mount);
    if let Err(e) = copied {
        let _ = fs::remove_dir_all(&staged);
        return Err(e);
    }
    Ok(Prepared::MacApp {
        bundle: bundle.to_path_buf(),
        staged,
    })
}

fn copy_app(mount: &Path, staged: &Path) -> Result<(), String> {
    let app = fs::read_dir(mount)
        .map_err(|e| format!("cannot read the disk image: {e}"))?
        .flatten()
        .map(|entry| entry.path())
        .find(|p| {
            p.extension().is_some_and(|e| e == "app") && p.join("Contents/Info.plist").is_file()
        })
        .ok_or_else(|| "the disk image holds no app".to_owned())?;
    run(
        Command::new("/usr/bin/ditto").arg(&app).arg(staged),
        "copy the new app",
    )
    .map_err(|e| {
        format!(
            "{e}; FerroSchem may not be allowed to write to {}",
            staged.parent().unwrap_or(staged).display()
        )
    })?;
    // The new bundle must hold the program that is running now.
    let exe_name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(ToOwned::to_owned));
    let has_exe = exe_name.is_none_or(|name| staged.join("Contents/MacOS").join(name).is_file());
    if !has_exe {
        return Err("the new app does not hold this program".to_owned());
    }
    Ok(())
}

/// Move the running bundle aside and the new one in its place. Returns the
/// old bundle's new path, removed after the restart.
pub(super) fn swap(bundle: &Path, staged: &Path, pid: u32) -> Result<PathBuf, String> {
    let old = old_path(bundle, pid);
    fs::rename(bundle, &old).map_err(|e| format!("cannot move the running app aside: {e}"))?;
    if let Err(e) = fs::rename(staged, bundle) {
        let _ = fs::rename(&old, bundle);
        return Err(format!("cannot put the new app in place: {e}"));
    }
    Ok(old)
}

pub(super) fn cleanup(bundle: &Path) {
    let _ = fs::remove_dir_all(staged_path(bundle));
    let Some(parent) = bundle.parent() else {
        return;
    };
    let prefix = format!(".{}-old-", stem(bundle));
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&prefix) && name.ends_with(".app") {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn run(command: &mut Command, what: &str) -> Result<(), String> {
    let out = command
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot {what}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let detail = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(format!("cannot {what}: {detail}"))
    }
}
