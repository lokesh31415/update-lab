// SPDX-License-Identifier: GPL-3.0-or-later
//! Updates for the installed desktop app (ADR 0036).
//!
//! A release carries `latest.json`, a list of its installers with their size
//! and SHA-256, and `latest.json.minisig`, a minisign signature over those
//! exact bytes. The app reads both from the newest published release, checks
//! the signature against the keys built into it ([`keys`]), and offers the
//! version if it is newer than its own. An installer is used only when its
//! size and SHA-256 match the signed list, so neither the download site nor
//! the network can change what is installed.
//!
//! How an update is put in place depends on how this copy was installed
//! ([`Installation`]): a macOS app bundle is swapped for the one in the new
//! disk image, an AppImage or a portable folder is replaced in place, a
//! Windows installer package is run after the app quits, and a Debian
//! package is handed to the system's installer.
//!
//! This crate has no UI and keeps no state: the app's host calls [`check`],
//! [`download`], [`prepare`] and [`install`] on a worker thread and reports
//! through the engine's `app.update.*` commands.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::todo,
    clippy::unreachable
)]

mod apply;
mod fetch;
mod install;
pub mod keys;
mod manifest;
mod verify;

pub use apply::{InstallOutcome, Prepared, cleanup_leftovers, install, prepare};
pub use fetch::{Downloaded, check, download};
pub use install::{DetectEnv, FinishAction, Installation};
pub use manifest::{Manifest, ManifestFile, PackageKind, platform_name};
pub use verify::verify_manifest;

use semver::Version;

/// The manifest of the newest published release. GitHub sends `latest` to
/// the newest release that is neither a draft nor a pre-release.
pub const DEFAULT_ENDPOINT: &str =
    "https://github.com/ferro-eda/ferroschem/releases/latest/download/latest.json";

/// The product named in the manifests this app accepts.
pub const PRODUCT: &str = "ferroschem";

/// Where to look and what to trust.
#[derive(Debug, Clone)]
pub struct UpdateConfig {
    /// The manifest's address; the signature is at the same address plus
    /// `.minisig`.
    pub endpoint: String,
    /// Minisign public keys (base64) a manifest may be signed with.
    pub keys: Vec<String>,
    /// The product the manifest must name.
    pub product: String,
    /// This program's version.
    pub current: Version,
    /// This computer's platform name (`macos-arm64` and so on), or `None`
    /// when releases are not built for it.
    pub platform: Option<&'static str>,
    /// How this copy was installed.
    pub installation: Installation,
    /// Sent with every request.
    pub user_agent: String,
}

impl UpdateConfig {
    /// The configuration of the running FerroSchem: its version, platform,
    /// installation and the built-in keys. `FERROSCHEM_UPDATE_URL` points the
    /// check at another manifest (a local server while testing); the keys
    /// stay the built-in ones, so only signed manifests are ever accepted.
    #[must_use]
    pub fn for_this_app(version: &str) -> Self {
        let endpoint = std::env::var("FERROSCHEM_UPDATE_URL")
            .ok()
            .filter(|url| !url.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_ENDPOINT.to_owned());
        Self {
            endpoint,
            keys: keys::TRUSTED.iter().map(|k| (*k).to_owned()).collect(),
            product: PRODUCT.to_owned(),
            current: Version::parse(version).unwrap_or_else(|_| Version::new(0, 0, 0)),
            platform: platform_name(),
            installation: Installation::detect_current(),
            user_agent: format!("FerroSchem/{version} update check"),
        }
    }
}

/// What a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    /// This program is the newest release (or newer).
    UpToDate { latest: Version },
    /// A newer release exists.
    Available(Box<Offer>),
}

/// A newer release and the installer for this copy, if there is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub version: Version,
    pub manifest: Manifest,
    /// The installer of the kind this copy was installed from; `None` when
    /// the release has none for this platform or this copy cannot update
    /// itself (see [`Offer::manual_reason`]).
    pub file: Option<ManifestFile>,
    /// Why the update has to be installed by hand, if it does.
    pub manual_reason: Option<String>,
}

/// Decide what a verified manifest means for this program.
#[must_use]
pub fn evaluate(manifest: Manifest, config: &UpdateConfig) -> CheckOutcome {
    let Ok(version) = Version::parse(&manifest.version) else {
        return CheckOutcome::UpToDate {
            latest: config.current.clone(),
        };
    };
    if version <= config.current {
        return CheckOutcome::UpToDate { latest: version };
    }
    let kind = config.installation.package_kind();
    let file = match (config.platform, kind) {
        (Some(platform), Some(kind)) => manifest.file_for(platform, kind).cloned(),
        _ => None,
    };
    let manual_reason = match (&config.installation, config.platform, &file) {
        (Installation::Manual { reason }, _, _) => Some(reason.clone()),
        (_, None, _) => Some("Releases are not built for this computer.".to_owned()),
        (_, Some(_), None) => Some(format!(
            "This release has no {} for this computer.",
            kind.map_or("installer", PackageKind::describe)
        )),
        _ => None,
    };
    CheckOutcome::Available(Box::new(Offer {
        version,
        manifest,
        file,
        manual_reason,
    }))
}

#[cfg(test)]
mod tests;
