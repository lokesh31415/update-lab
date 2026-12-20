// SPDX-License-Identifier: GPL-3.0-or-later
//! Putting a downloaded update in place.
//!
//! [`prepare`] does the slow part while the app keeps running: it unpacks the
//! new version beside the old one, on the same disk, so that [`install`] only
//! renames files. [`install`] then swaps them and starts a small helper that
//! waits for this process to end and opens the new version; the app quits
//! right after. A failed swap puts the old files back.

mod mac;
mod portable;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use semver::Version;

use crate::fetch::Downloaded;
use crate::install::Installation;

/// An update unpacked and ready to swap in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Prepared {
    MacApp {
        bundle: PathBuf,
        staged: PathBuf,
    },
    Portable {
        dir: PathBuf,
        staged: PathBuf,
        exe_name: String,
    },
    AppImage {
        file: PathBuf,
        staged: PathBuf,
    },
    Deb {
        package: PathBuf,
    },
    Msi {
        package: PathBuf,
        exe: PathBuf,
    },
}

/// What [`install`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallOutcome {
    /// The files are replaced; quit now and the new version starts.
    Restarting,
    /// The installer runs once the app has quit; quit now.
    InstallerRunning,
    /// The system's package installer was opened (or could not be, when
    /// `opened` is false); the app keeps running. `command` installs the
    /// package from a terminal.
    InstallerOpened { opened: bool, command: String },
}

/// Unpack `downloaded` for `installation`.
pub fn prepare(installation: &Installation, downloaded: &Downloaded) -> Result<Prepared, String> {
    match installation {
        Installation::MacApp { bundle } => mac::prepare(bundle, &downloaded.path),
        Installation::Portable { dir, exe_name } => {
            portable::prepare(dir, exe_name, &downloaded.path)
        }
        Installation::AppImage { file } => prepare_appimage(file, &downloaded.path),
        Installation::Deb => Ok(Prepared::Deb {
            package: place_package(&downloaded.path, &downloaded.file.name),
        }),
        Installation::WindowsMsi { exe } => Ok(Prepared::Msi {
            package: downloaded.path.clone(),
            exe: exe.clone(),
        }),
        Installation::Manual { reason } => Err(reason.clone()),
    }
}

/// Swap the update in; `pid` is this process, which the helper waits for.
pub fn install(prepared: &Prepared, pid: u32) -> Result<InstallOutcome, String> {
    match prepared {
        Prepared::MacApp { bundle, staged } => {
            let old = mac::swap(bundle, staged, pid)?;
            relaunch_after(pid, &old, &["/usr/bin/open".into(), bundle.clone()])?;
            Ok(InstallOutcome::Restarting)
        }
        Prepared::Portable {
            dir,
            staged,
            exe_name,
        } => {
            let old = portable::swap(dir, staged)?;
            relaunch_after(pid, &old, &[dir.join(exe_name)])?;
            Ok(InstallOutcome::Restarting)
        }
        Prepared::AppImage { file, staged } => {
            fs::rename(staged, file).map_err(|e| format!("cannot replace the AppImage: {e}"))?;
            relaunch_after(pid, Path::new(""), std::slice::from_ref(file))?;
            Ok(InstallOutcome::Restarting)
        }
        Prepared::Deb { package } => {
            let command = format!("sudo apt install {}", shell_quote(package));
            let opened = Command::new("xdg-open")
                .arg(package)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .is_ok();
            Ok(InstallOutcome::InstallerOpened { opened, command })
        }
        Prepared::Msi { package, exe } => {
            run_msi_after(pid, package, exe)?;
            Ok(InstallOutcome::InstallerRunning)
        }
    }
}

/// Remove what an earlier update left: the old app kept until the restart,
/// unpacked copies of a cancelled update, and downloads of versions up to
/// `current` in `downloads` (one folder per version).
pub fn cleanup_leftovers(installation: &Installation, downloads: &Path, current: &Version) {
    match installation {
        Installation::MacApp { bundle } => mac::cleanup(bundle),
        Installation::Portable { dir, .. } => portable::cleanup(dir),
        Installation::AppImage { file } => {
            let _ = fs::remove_file(appimage_staged(file));
        }
        _ => {}
    }
    let Ok(entries) = fs::read_dir(downloads) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let old = Version::parse(&name.to_string_lossy()).is_ok_and(|v| v <= *current);
        if old {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

fn appimage_staged(file: &Path) -> PathBuf {
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    file.with_file_name(format!(".{name}.update"))
}

fn prepare_appimage(file: &Path, download: &Path) -> Result<Prepared, String> {
    let staged = appimage_staged(file);
    fs::copy(download, &staged).map_err(|e| {
        format!(
            "cannot write beside the AppImage in {}: {e}",
            file.parent().unwrap_or(file).display()
        )
    })?;
    make_executable(&staged)?;
    Ok(Prepared::AppImage {
        file: file.to_path_buf(),
        staged,
    })
}

/// Put a package where people look for downloads, if that folder exists.
fn place_package(download: &Path, name: &str) -> PathBuf {
    let Some(home) = std::env::var_os("HOME") else {
        return download.to_path_buf();
    };
    let folder = PathBuf::from(home).join("Downloads");
    let target = folder.join(name);
    if folder.is_dir() && fs::copy(download, &target).is_ok() {
        target
    } else {
        download.to_path_buf()
    }
}

#[cfg(unix)]
pub(crate) fn make_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("cannot make {} runnable: {e}", path.display()))
}

#[cfg(not(unix))]
pub(crate) fn make_executable(_path: &Path) -> Result<(), String> {
    Ok(())
}

fn shell_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
}

/// Start a helper that waits (at most ten minutes) for `pid` to end, removes
/// `old` (when not empty) and runs `launch` (a program and its arguments).
#[cfg(unix)]
fn relaunch_after(pid: u32, old: &Path, launch: &[PathBuf]) -> Result<(), String> {
    let script = r#"pid="$1"; old="$2"; shift 2
i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 3000 ]; do sleep 0.2; i=$((i+1)); done
if [ -n "$old" ]; then rm -rf "$old"; fi
"$@" >/dev/null 2>&1 &
"#;
    Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .arg("ferroschem-update")
        .arg(pid.to_string())
        .arg(old)
        .args(launch)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("the update is in place, but it could not restart: {e}"))
}

#[cfg(windows)]
fn relaunch_after(pid: u32, old: &Path, launch: &[PathBuf]) -> Result<(), String> {
    let Some((program, args)) = launch.split_first() else {
        return Err("nothing to start after the update".to_owned());
    };
    let mut script = format!(
        "$ErrorActionPreference = 'SilentlyContinue'; Wait-Process -Id {pid} -Timeout 600; "
    );
    if !old.as_os_str().is_empty() {
        script.push_str(&format!(
            "Remove-Item -LiteralPath {} -Recurse -Force; ",
            ps_quote(old)
        ));
    }
    script.push_str(&format!("Start-Process -FilePath {}", ps_quote(program)));
    if !args.is_empty() {
        let list: Vec<String> = args.iter().map(|a| ps_quote(a)).collect();
        script.push_str(&format!(" -ArgumentList @({})", list.join(", ")));
    }
    powershell(&script)
        .map_err(|e| format!("the update is in place, but it could not restart: {e}"))
}

#[cfg(not(any(unix, windows)))]
fn relaunch_after(_pid: u32, _old: &Path, _launch: &[PathBuf]) -> Result<(), String> {
    Err("not supported yet: restarting after an update on this system".to_owned())
}

#[cfg(windows)]
fn run_msi_after(pid: u32, package: &Path, exe: &Path) -> Result<(), String> {
    let msi = package.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference = 'SilentlyContinue'; Wait-Process -Id {pid} -Timeout 600; \
         $p = Start-Process -FilePath \"$env:SystemRoot\\System32\\msiexec.exe\" \
         -ArgumentList @('/i', '\"{msi}\"', '/passive', '/norestart') -Wait -PassThru; \
         if ($p.ExitCode -eq 0 -or $p.ExitCode -eq 3010) {{ Start-Process -FilePath {} }}",
        ps_quote(exe)
    );
    powershell(&script).map_err(|e| format!("the installer could not be started: {e}"))
}

#[cfg(not(windows))]
fn run_msi_after(_pid: u32, _package: &Path, _exe: &Path) -> Result<(), String> {
    Err("a Windows installer can only run on Windows".to_owned())
}

#[cfg(windows)]
fn ps_quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "''"))
}

#[cfg(windows)]
fn powershell(script: &str) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt as _;
    /// No console window for the helper.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
}

/// The portable swap without the restart, for tests.
#[cfg(test)]
pub(crate) fn swap_portable_for_test(dir: &Path, staged: &Path) -> Result<PathBuf, String> {
    portable::swap(dir, staged)
}
