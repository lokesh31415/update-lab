// SPDX-License-Identifier: GPL-3.0-or-later
//! How this copy of the app was installed, which decides how it updates.

use std::path::{Path, PathBuf};

use crate::manifest::PackageKind;

/// How the running copy was installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installation {
    /// A macOS app bundle (from the `.dmg`); `bundle` is the `.app` folder.
    MacApp { bundle: PathBuf },
    /// A portable folder (the `.tar.gz` or Windows `.zip`) holding the
    /// programs beside `LICENSE` and `NOTICE`.
    Portable { dir: PathBuf, exe_name: String },
    /// A Linux AppImage; `file` is the AppImage itself.
    AppImage { file: PathBuf },
    /// A Debian package, owned by the system's package manager.
    Deb,
    /// Installed by the Windows installer package; `exe` is the program.
    WindowsMsi { exe: PathBuf },
    /// A copy that cannot update itself, and why.
    Manual { reason: String },
}

/// What detection looks at besides the program's path.
#[derive(Debug, Clone, Default)]
pub struct DetectEnv {
    /// `std::env::consts::OS`.
    pub os: String,
    /// `$APPIMAGE`, set by the AppImage runtime.
    pub appimage: Option<PathBuf>,
    /// The Windows program folders (`%ProgramFiles%` and the like).
    pub program_dirs: Vec<PathBuf>,
}

impl DetectEnv {
    /// This computer's.
    #[must_use]
    pub fn current() -> Self {
        let program_dirs = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
            .iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .collect();
        Self {
            os: std::env::consts::OS.to_owned(),
            appimage: std::env::var_os("APPIMAGE").map(PathBuf::from),
            program_dirs,
        }
    }
}

impl Installation {
    /// The installation of the running program.
    #[must_use]
    pub fn detect_current() -> Self {
        match std::env::current_exe() {
            Ok(exe) => {
                // On Windows this would give the `\\?\C:\...` form, which no
                // program folder matches; the path is already absolute there.
                let exe = if cfg!(windows) {
                    exe
                } else {
                    exe.canonicalize().unwrap_or(exe)
                };
                Self::detect(&exe, &DetectEnv::current(), |p| p.is_file())
            }
            Err(e) => Self::Manual {
                reason: format!("The program's own location is unknown ({e})."),
            },
        }
    }

    /// The installation of the program at `exe`; `is_file` answers whether a
    /// file exists (a parameter so tests need no files).
    #[must_use]
    pub fn detect(exe: &Path, env: &DetectEnv, is_file: impl Fn(&Path) -> bool) -> Self {
        let Some(dir) = exe.parent() else {
            return not_installed();
        };
        if env.os == "macos"
            && let Some(bundle) = mac_bundle(exe)
        {
            let text = bundle.to_string_lossy();
            if text.starts_with("/Volumes/") {
                return Self::Manual {
                    reason: "FerroSchem is running from its disk image. Drag it to \
                             Applications, open it from there, and update again."
                        .to_owned(),
                };
            }
            if text.contains("/AppTranslocation/") {
                return Self::Manual {
                    reason: "macOS is running FerroSchem from a temporary copy. Move \
                             FerroSchem to Applications, open it from there, and update again."
                        .to_owned(),
                };
            }
            return Self::MacApp { bundle };
        }
        if env.os == "linux"
            && let Some(file) = env.appimage.as_ref().filter(|f| is_file(f))
        {
            return Self::AppImage { file: file.clone() };
        }
        // The portable archives hold the licence files beside the programs;
        // no installer puts them there.
        if is_file(&dir.join("NOTICE")) && is_file(&dir.join("LICENSE")) {
            let exe_name = exe
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            return Self::Portable {
                dir: dir.to_path_buf(),
                exe_name,
            };
        }
        if env.os == "linux" && (dir.starts_with("/usr/bin") || dir.starts_with("/usr/lib")) {
            return Self::Deb;
        }
        if env.os == "windows" && env.program_dirs.iter().any(|p| windows_inside(exe, p)) {
            return Self::WindowsMsi {
                exe: exe.to_path_buf(),
            };
        }
        not_installed()
    }

    /// The installer kind that updates this copy.
    #[must_use]
    pub fn package_kind(&self) -> Option<PackageKind> {
        match self {
            Self::MacApp { .. } => Some(PackageKind::Dmg),
            Self::Portable { exe_name, .. } => Some(if exe_name.ends_with(".exe") {
                PackageKind::Zip
            } else {
                PackageKind::TarGz
            }),
            Self::AppImage { .. } => Some(PackageKind::AppImage),
            Self::Deb => Some(PackageKind::Deb),
            Self::WindowsMsi { .. } => Some(PackageKind::Msi),
            Self::Manual { .. } => None,
        }
    }

    /// What the final step of an update does, for the button that starts it.
    #[must_use]
    pub const fn finish_action(&self) -> FinishAction {
        match self {
            Self::Deb => FinishAction::OpenInstaller,
            Self::WindowsMsi { .. } => FinishAction::RunInstaller,
            Self::Manual { .. } => FinishAction::Manual,
            _ => FinishAction::Restart,
        }
    }
}

/// How an update ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishAction {
    /// The files are replaced and the app starts again.
    Restart,
    /// The app quits and the Windows installer runs, then starts it again.
    RunInstaller,
    /// The system's package installer opens the downloaded package.
    OpenInstaller,
    /// The user installs it from the release page.
    Manual,
}

fn not_installed() -> Installation {
    Installation::Manual {
        reason: "This copy of FerroSchem was not installed from a release, so it cannot \
                 update itself."
            .to_owned(),
    }
}

/// Whether `path` lies in the folder `dir`, Windows style: no `\\?\` prefix,
/// either slash, any case.
fn windows_inside(path: &Path, dir: &Path) -> bool {
    let norm = |p: &Path| {
        let text = p.to_string_lossy().replace('/', "\\").to_lowercase();
        let text = text.strip_prefix("\\\\?\\").unwrap_or(&text).to_owned();
        text.trim_end_matches('\\').to_owned()
    };
    let (path, dir) = (norm(path), norm(dir));
    !dir.is_empty()
        && path.len() > dir.len()
        && path.starts_with(&dir)
        && path.as_bytes().get(dir.len()) == Some(&b'\\')
}

/// The `.app` folder around a program at `X.app/Contents/MacOS/<exe>`.
fn mac_bundle(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let named = |p: &Path, name: &str| p.file_name().is_some_and(|n| n == name);
    let is_app = bundle
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("app"));
    (named(macos, "MacOS") && named(contents, "Contents") && is_app).then(|| bundle.to_path_buf())
}
