// SPDX-License-Identifier: GPL-3.0-or-later
//! Reading the manifest and downloading an installer, over `ureq`.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::manifest::{MAX_MANIFEST_BYTES, Manifest, ManifestFile};
use crate::verify::{Hasher, MAX_SIGNATURE_BYTES, sha256_file, verify_manifest};
use crate::{CheckOutcome, UpdateConfig, evaluate};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const CHECK_TIMEOUT: Duration = Duration::from_secs(45);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60 * 60);
/// Release files are served from another host after a redirect or two.
const MAX_REDIRECTS: u32 = 8;

fn agent(config: &UpdateConfig, total: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_global(Some(total))
        .max_redirects(MAX_REDIRECTS)
        .user_agent(config.user_agent.as_str())
        .build()
        .into()
}

fn get_small(agent: &ureq::Agent, url: &str, limit: u64, what: &str) -> Result<Vec<u8>, String> {
    let response = agent
        .get(url)
        .call()
        .map_err(|e| format!("the update server could not be reached: {e}"))?;
    let status = response.status().as_u16();
    if status == 404 {
        return Err(format!("no {what} was found at {url}"));
    }
    if status != 200 {
        return Err(format!(
            "the update server answered {status} for the {what}"
        ));
    }
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("the {what} broke off: {e}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("the {what} is too large"));
    }
    Ok(bytes)
}

/// Read the manifest and its signature, check them, and say whether a newer
/// release exists.
pub fn check(config: &UpdateConfig) -> Result<CheckOutcome, String> {
    let agent = agent(config, CHECK_TIMEOUT);
    let manifest = get_small(&agent, &config.endpoint, MAX_MANIFEST_BYTES, "update list")?;
    let signature_url = format!("{}.minisig", config.endpoint);
    let signature = get_small(
        &agent,
        &signature_url,
        MAX_SIGNATURE_BYTES,
        "update signature",
    )?;
    let signature =
        String::from_utf8(signature).map_err(|_| "the update signature is not text".to_owned())?;
    verify_manifest(&manifest, &signature, &config.keys)?;
    let manifest = Manifest::parse(&manifest, &config.product)?;
    Ok(evaluate(manifest, config))
}

/// A downloaded installer whose size and SHA-256 match the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Downloaded {
    pub path: PathBuf,
    pub file: ManifestFile,
}

/// Download `file` into `dir`, calling `progress(received, total)` as bytes
/// arrive. Stops when `cancel` is set. A file already in `dir` with the right
/// SHA-256 is used again.
pub fn download(
    config: &UpdateConfig,
    file: &ManifestFile,
    dir: &Path,
    progress: &dyn Fn(u64, u64),
    cancel: &AtomicBool,
) -> Result<Downloaded, String> {
    fs::create_dir_all(dir).map_err(|e| format!("cannot make the download folder: {e}"))?;
    let target = dir.join(&file.name);
    if target.is_file() && sha256_file(&target).is_ok_and(|sum| sum == file.sha256) {
        progress(file.size, file.size);
        return Ok(Downloaded {
            path: target,
            file: file.clone(),
        });
    }
    let part = dir.join(format!("{}.part", file.name));
    let result = download_to(config, file, &part, progress, cancel);
    if let Err(e) = result {
        let _ = fs::remove_file(&part);
        return Err(e);
    }
    fs::rename(&part, &target).map_err(|e| format!("cannot keep the download: {e}"))?;
    Ok(Downloaded {
        path: target,
        file: file.clone(),
    })
}

fn download_to(
    config: &UpdateConfig,
    file: &ManifestFile,
    part: &Path,
    progress: &dyn Fn(u64, u64),
    cancel: &AtomicBool,
) -> Result<(), String> {
    let response = agent(config, DOWNLOAD_TIMEOUT)
        .get(&file.url)
        .call()
        .map_err(|e| format!("the download could not start: {e}"))?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(format!("the download server answered {status}"));
    }
    let mut out = File::create(part).map_err(|e| format!("cannot write the download: {e}"))?;
    let mut reader = response.into_body().into_reader();
    let mut hasher = Hasher::new();
    let mut received = 0_u64;
    let mut buf = vec![0_u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("the download was cancelled".to_owned());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("the download broke off: {e}"))?;
        if n == 0 {
            break;
        }
        let chunk = buf.get(..n).unwrap_or_default();
        received = received.saturating_add(n as u64);
        if received > file.size {
            return Err("the download is larger than the update list says".to_owned());
        }
        hasher.update(chunk);
        out.write_all(chunk)
            .map_err(|e| format!("cannot write the download: {e}"))?;
        progress(received, file.size);
    }
    out.sync_all()
        .map_err(|e| format!("cannot write the download: {e}"))?;
    if received != file.size {
        return Err(format!(
            "the download stopped at {received} of {} bytes",
            file.size
        ));
    }
    if hasher.finish() != file.sha256 {
        return Err(
            "the download does not match the signed update list; nothing was installed".to_owned(),
        );
    }
    Ok(())
}
