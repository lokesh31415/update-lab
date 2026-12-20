// SPDX-License-Identifier: GPL-3.0-or-later
//! The manifest's minisign signature, and installers' SHA-256.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};

/// The largest signature file read.
pub(crate) const MAX_SIGNATURE_BYTES: u64 = 16 * 1024;

/// Check that `signature` (the text of a `.minisig` file) signs `manifest`
/// with one of `keys` (base64 minisign public keys).
pub fn verify_manifest(manifest: &[u8], signature: &str, keys: &[String]) -> Result<(), String> {
    if signature.len() as u64 > MAX_SIGNATURE_BYTES {
        return Err("the update signature is too large".to_owned());
    }
    let signature = Signature::decode(signature)
        .map_err(|e| format!("the update signature is damaged: {e}"))?;
    let mut last = "no key to check it with".to_owned();
    for key in keys {
        let Ok(key) = PublicKey::from_base64(key.trim()) else {
            continue;
        };
        match key.verify(manifest, &signature, false) {
            Ok(()) => return Ok(()),
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!(
        "the update list is not signed by FerroSchem's key ({last}); nothing was installed"
    ))
}

/// Lowercase hexadecimal SHA-256 of the file at `path`.
pub(crate) fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("cannot read the download: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("cannot read the download: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(buf.get(..n).unwrap_or_default());
    }
    Ok(hex(&hasher.finalize()))
}

/// A running SHA-256 over a download as it arrives.
pub(crate) struct Hasher(Sha256);

impl Hasher {
    pub(crate) fn new() -> Self {
        Self(Sha256::new())
    }

    pub(crate) fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    pub(crate) fn finish(self) -> String {
        hex(&self.0.finalize())
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(64), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}
