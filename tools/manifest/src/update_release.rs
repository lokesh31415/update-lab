// SPDX-License-Identifier: GPL-3.0-or-later
//! Update manifests for releases.
//!
//! `cargo xtask update-keygen --out <dir> [--name <name>]` makes a minisign
//! key pair: `<name>.key` (secret, unencrypted: keep it safe and offline, and
//! give it to the release workflow as the `FERROSCHEM_UPDATE_KEY` secret) and
//! `<name>.pub`. The public key goes into `crates/update/src/keys.rs`.
//!
//! `cargo xtask update-manifest --dir <files> --version <v> --base-url <url>`
//! lists the installers in `<dir>` named `<prefix>_<v>_<platform>.<kind>`,
//! with their size and SHA-256, writes `<dir>/latest.json` and signs it into
//! `<dir>/latest.json.minisig` with the secret key in the
//! `FERROSCHEM_UPDATE_KEY` environment variable (or `--key-file`). Options:
//! `--changelog <file>` (notes from the version's section),
//! `--release-page <url>`, `--product <name>` (default `ferroschem`),
//! `--prefix <name>` (default `FerroSchem`), `--unsigned` (for a look only).

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use minisign::{KeyAlgorithm, KeyPair, PublicKey, SecretKeyBox};
use sha2::{Digest, Sha256};

const KINDS: &[&str] = &["dmg", "msi", "zip", "tar.gz", "AppImage", "deb"];
const PLATFORMS: &[&str] = &[
    "macos-arm64",
    "macos-x64",
    "windows-x64",
    "windows-arm64",
    "linux-x64",
    "linux-arm64",
];
const KEY_ENV: &str = "FERROSCHEM_UPDATE_KEY";

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

pub fn run_keygen(args: &[String]) -> ExitCode {
    match keygen(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("update-keygen: {e}");
            ExitCode::FAILURE
        }
    }
}

fn keygen(args: &[String]) -> Result<(), String> {
    let out = PathBuf::from(flag(args, "--out").ok_or("missing --out <dir>")?);
    let name = flag(args, "--name").unwrap_or("ferroschem-update");
    let secret_path = out.join(format!("{name}.key"));
    let public_path = out.join(format!("{name}.pub"));
    if secret_path.exists() || public_path.exists() {
        return Err(format!(
            "{} or {} exists already; not overwriting a key",
            secret_path.display(),
            public_path.display()
        ));
    }
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let pair =
        KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).map_err(|e| e.to_string())?;
    let secret = pair
        .sk
        .to_box(Some(&format!("{name} secret key")))
        .map_err(|e| e.to_string())?
        .into_string();
    let public = pair.pk.to_box().map_err(|e| e.to_string())?.into_string();
    write_private(&secret_path, &secret)?;
    fs::write(&public_path, &public).map_err(|e| e.to_string())?;
    println!("secret key: {}", secret_path.display());
    println!("public key: {}", public_path.display());
    println!("for crates/update/src/keys.rs: \"{}\"", pair.pk.to_base64());
    Ok(())
}

#[cfg(unix)]
fn write_private(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

#[cfg(not(unix))]
fn write_private(path: &Path, text: &str) -> Result<(), String> {
    fs::write(path, text).map_err(|e| e.to_string())
}

pub fn run_manifest(args: &[String]) -> ExitCode {
    match manifest(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("update-manifest: {e}");
            ExitCode::FAILURE
        }
    }
}

fn manifest(args: &[String]) -> Result<(), String> {
    let dir = PathBuf::from(flag(args, "--dir").ok_or("missing --dir <files>")?);
    let version = flag(args, "--version").ok_or("missing --version <v>")?;
    let base = flag(args, "--base-url")
        .ok_or("missing --base-url <url>")?
        .trim_end_matches('/');
    let product = flag(args, "--product").unwrap_or("ferroschem");
    let prefix = flag(args, "--prefix").unwrap_or("FerroSchem");
    let unsigned = args.iter().any(|a| a == "--unsigned");

    let mut files = Vec::new();
    let mut names: Vec<_> = fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    for name in names {
        let Some((platform, kind)) = classify(&name, prefix, version) else {
            continue;
        };
        let bytes = fs::read(dir.join(&name)).map_err(|e| format!("{name}: {e}"))?;
        let sha: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        files.push(serde_json::json!({
            "name": name,
            "platform": platform,
            "kind": kind,
            "url": format!("{base}/{name}"),
            "size": bytes.len(),
            "sha256": sha,
        }));
    }
    if files.is_empty() {
        return Err(format!(
            "no installers named {prefix}_{version}_<platform>.<kind> in {}",
            dir.display()
        ));
    }
    let notes = match flag(args, "--changelog") {
        Some(path) => changelog_section(
            &fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?,
            version,
        ),
        None => String::new(),
    };
    let mut doc = serde_json::json!({
        "format": 1,
        "product": product,
        "version": version,
        "notes": notes,
        "files": files,
    });
    if let Some(page) = flag(args, "--release-page") {
        doc["release_page"] = page.into();
    }
    if let Some(date) = flag(args, "--date") {
        doc["date"] = date.into();
    }
    let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())? + "\n";
    let manifest_path = dir.join("latest.json");
    fs::write(&manifest_path, &text).map_err(|e| e.to_string())?;
    println!(
        "wrote {} ({} files)",
        manifest_path.display(),
        doc["files"].as_array().map_or(0, Vec::len)
    );
    if unsigned {
        println!("not signed (--unsigned)");
        return Ok(());
    }
    let secret = match flag(args, "--key-file") {
        Some(path) => fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?,
        None => std::env::var(KEY_ENV)
            .map_err(|_| format!("set {KEY_ENV} to the secret key, or pass --key-file"))?,
    };
    let signature = sign(&text, &secret, product, version)?;
    let sig_path = dir.join("latest.json.minisig");
    fs::write(&sig_path, signature).map_err(|e| e.to_string())?;
    println!("wrote {}", sig_path.display());
    Ok(())
}

fn sign(text: &str, secret: &str, product: &str, version: &str) -> Result<String, String> {
    let sk = SecretKeyBox::from_string(secret.trim())
        .and_then(SecretKeyBox::into_unencrypted_secret_key)
        .map_err(|e| format!("the secret key cannot be read: {e}"))?;
    let pk = PublicKey::from_secret_key(&sk).map_err(|e| e.to_string())?;
    let trusted = format!("{product} {version} latest.json");
    let sig = minisign::sign(
        Some(&pk),
        &sk,
        Cursor::new(text.as_bytes()),
        Some(&trusted),
        Some("FerroSchem update list"),
    )
    .map_err(|e| e.to_string())?;
    Ok(sig.into_string())
}

/// `(platform, kind)` of `<prefix>_<version>_<platform>.<kind>`.
fn classify(name: &str, prefix: &str, version: &str) -> Option<(&'static str, &'static str)> {
    let rest = name.strip_prefix(&format!("{prefix}_{version}_"))?;
    PLATFORMS.iter().find_map(|platform| {
        let kind = rest.strip_prefix(platform)?.strip_prefix('.')?;
        KINDS.iter().find(|k| **k == kind).map(|k| (*platform, *k))
    })
}

/// The text under `## [<version>]` (or `## <version>`) up to the next `## `.
fn changelog_section(text: &str, version: &str) -> String {
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if let Some(head) = line.strip_prefix("## ") {
            if inside {
                break;
            }
            let head = head.trim_start_matches('[');
            inside = head.starts_with(version)
                && head
                    .get(version.len()..)
                    .is_some_and(|r| r.is_empty() || r.starts_with([']', ' ']));
            continue;
        }
        if inside {
            out.push(line);
        }
    }
    out.join("\n").trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_changelog_sections_are_read() {
        assert_eq!(
            classify("FerroSchem_0.2.0_linux-x64.tar.gz", "FerroSchem", "0.2.0"),
            Some(("linux-x64", "tar.gz"))
        );
        assert_eq!(
            classify("FerroSchem_0.2.0_macos-arm64.dmg", "FerroSchem", "0.2.0"),
            Some(("macos-arm64", "dmg"))
        );
        assert_eq!(
            classify("FerroSchem_web.tar.gz", "FerroSchem", "0.2.0"),
            None
        );
        assert_eq!(classify("SHA256SUMS", "FerroSchem", "0.2.0"), None);
        let log =
            "# Changelog\n\n## [0.2.0] - 2027-01-10\n\n### Fixed\n- a\n\n## [0.1.0] - x\n- b\n";
        assert_eq!(changelog_section(log, "0.2.0"), "### Fixed\n- a");
        assert_eq!(changelog_section(log, "0.1.0"), "- b");
    }
}
