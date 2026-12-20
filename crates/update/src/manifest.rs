// SPDX-License-Identifier: GPL-3.0-or-later
//! `latest.json`: the signed list of a release's installers.
//!
//! ```json
//! { "format": 1, "product": "ferroschem", "version": "0.1.1",
//!   "date": "2026-12-29", "notes": "...", "release_page": "https://...",
//!   "files": [ { "name": "FerroSchem_0.1.1_macos-arm64.dmg",
//!                "platform": "macos-arm64", "kind": "dmg",
//!                "url": "https://...", "size": 61234567, "sha256": "..." } ] }
//! ```
//!
//! The file is read only after its signature has been checked, but it is
//! still treated as hostile: sizes, names, addresses and counts are limited.

use serde::Deserialize;

/// The manifest format this app reads.
pub const FORMAT: u32 = 1;
/// The most bytes read for a manifest.
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
/// The most files listed.
const MAX_FILES: usize = 64;
/// The largest installer accepted.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024 * 1024;
/// The longest release notes kept, in characters.
const MAX_NOTES_CHARS: usize = 20_000;

/// The kind of installer, which is also how a copy was installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PackageKind {
    /// macOS disk image holding the app bundle.
    Dmg,
    /// Windows installer package.
    Msi,
    /// Windows portable folder.
    Zip,
    /// macOS or Linux portable folder.
    TarGz,
    /// Linux AppImage.
    AppImage,
    /// Debian package.
    Deb,
}

impl PackageKind {
    /// The name in the manifest, and the end of the installer's file name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dmg => "dmg",
            Self::Msi => "msi",
            Self::Zip => "zip",
            Self::TarGz => "tar.gz",
            Self::AppImage => "AppImage",
            Self::Deb => "deb",
        }
    }

    /// Read a manifest name (case is ignored).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let all = [
            Self::Dmg,
            Self::Msi,
            Self::Zip,
            Self::TarGz,
            Self::AppImage,
            Self::Deb,
        ];
        all.into_iter()
            .find(|kind| kind.as_str().eq_ignore_ascii_case(text))
    }

    /// Words for messages.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Dmg => "disk image",
            Self::Msi => "Windows installer",
            Self::Zip => "zip archive",
            Self::TarGz => "tar.gz archive",
            Self::AppImage => "AppImage",
            Self::Deb => "Debian package",
        }
    }
}

/// The release platform name of this computer, as used in installer names.
///
/// An Intel build running on Apple silicon through Rosetta updates to the
/// Apple silicon build: Rosetta is going away, and macOS warns that the Intel
/// copy will stop opening.
#[must_use]
pub fn platform_name() -> Option<&'static str> {
    let arch = if cfg!(all(target_os = "macos", target_arch = "x86_64")) && under_rosetta() {
        "aarch64"
    } else {
        std::env::consts::ARCH
    };
    platform_for(std::env::consts::OS, arch)
}

/// Whether this process is an Intel program translated by Rosetta.
fn under_rosetta() -> bool {
    std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "sysctl.proc_translated"])
        .output()
        .is_ok_and(|out| out.stdout.trim_ascii() == b"1")
}

pub(crate) fn platform_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("macos-arm64"),
        ("macos", "x86_64") => Some("macos-x64"),
        ("windows", "x86_64") => Some("windows-x64"),
        ("windows", "aarch64") => Some("windows-arm64"),
        ("linux", "x86_64") => Some("linux-x64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        _ => None,
    }
}

/// One installer of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestFile {
    /// A plain file name, no folders.
    pub name: String,
    pub platform: String,
    pub kind: PackageKind,
    pub url: String,
    pub size: u64,
    /// Lowercase hexadecimal SHA-256.
    pub sha256: String,
}

/// A checked manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub product: String,
    pub version: String,
    pub date: Option<String>,
    /// Markdown, at most [`MAX_NOTES_CHARS`] characters.
    pub notes: String,
    pub release_page: Option<String>,
    pub files: Vec<ManifestFile>,
}

impl Manifest {
    /// The installer for `platform` of `kind`.
    #[must_use]
    pub fn file_for(&self, platform: &str, kind: PackageKind) -> Option<&ManifestFile> {
        self.files
            .iter()
            .find(|f| f.platform == platform && f.kind == kind)
    }

    /// Read and check a manifest for `product`.
    pub fn parse(bytes: &[u8], product: &str) -> Result<Self, String> {
        if bytes.len() as u64 > MAX_MANIFEST_BYTES {
            return Err("the update list is too large".to_owned());
        }
        let raw: RawManifest = serde_json::from_slice(bytes)
            .map_err(|e| format!("the update list is damaged: {e}"))?;
        if raw.format != FORMAT {
            return Err(format!(
                "the update list is in format {}, which this version cannot read; \
                 download the new version from the release page",
                raw.format
            ));
        }
        if raw.product != product {
            return Err(format!(
                "the update list is for `{}`, not `{product}`",
                raw.product
            ));
        }
        semver::Version::parse(&raw.version)
            .map_err(|e| format!("the update list has a bad version `{}`: {e}", raw.version))?;
        if raw.files.len() > MAX_FILES {
            return Err("the update list names too many files".to_owned());
        }
        let release_page = match raw.release_page {
            Some(page) => Some(check_url(&page)?),
            None => None,
        };
        let mut files = Vec::with_capacity(raw.files.len());
        for file in raw.files {
            // A kind this version does not know is for a newer app; skip it.
            let Some(kind) = PackageKind::parse(&file.kind) else {
                continue;
            };
            files.push(ManifestFile {
                name: check_file_name(&file.name)?,
                platform: file.platform,
                kind,
                url: check_url(&file.url)?,
                size: check_size(file.size)?,
                sha256: check_sha256(&file.sha256)?,
            });
        }
        Ok(Self {
            product: raw.product,
            version: raw.version,
            date: raw.date,
            notes: raw.notes.chars().take(MAX_NOTES_CHARS).collect(),
            release_page,
            files,
        })
    }
}

#[derive(Deserialize)]
struct RawManifest {
    format: u32,
    product: String,
    version: String,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    release_page: Option<String>,
    #[serde(default)]
    files: Vec<RawFile>,
}

#[derive(Deserialize)]
struct RawFile {
    name: String,
    platform: String,
    kind: String,
    url: String,
    size: u64,
    sha256: String,
}

/// `https` anywhere; plain `http` only to this computer, for testing.
pub(crate) fn check_url(url: &str) -> Result<String, String> {
    let lower = url.to_ascii_lowercase();
    let ok = lower.starts_with("https://")
        || ["http://127.0.0.1", "http://localhost", "http://[::1]"]
            .iter()
            .any(|local| {
                lower
                    .strip_prefix(local)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with([':', '/']))
            });
    if !ok || url.len() > 2048 || url.chars().any(char::is_whitespace) {
        return Err(format!("the update list has a bad address `{url}`"));
    }
    Ok(url.to_owned())
}

fn check_file_name(name: &str) -> Result<String, String> {
    let ok = !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'));
    if ok {
        Ok(name.to_owned())
    } else {
        Err(format!("the update list has a bad file name `{name}`"))
    }
}

fn check_size(size: u64) -> Result<u64, String> {
    if size == 0 || size > MAX_FILE_BYTES {
        return Err(format!("the update list has a bad file size {size}"));
    }
    Ok(size)
}

fn check_sha256(hex: &str) -> Result<String, String> {
    let ok = hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit());
    if ok {
        Ok(hex.to_ascii_lowercase())
    } else {
        Err("the update list has a bad SHA-256".to_owned())
    }
}
