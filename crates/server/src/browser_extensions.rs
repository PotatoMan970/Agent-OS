//! Browser extension provisioning for the browser tools.
//!
//! Current Chromium releases only run Manifest V3 extensions, so the classic
//! uBlock Origin build (Manifest V2) cannot load. We install uBlock Origin Lite,
//! the Manifest V3 ad blocker from the same author, into the server data folder
//! on first use. The download is pinned and checksum-verified.

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::Mutex as AsyncMutex;

use crate::util::new_id;

const UBOL_VERSION: &str = "2026.1218.1630";
const UBOL_URL: &str = "https://github.com/uBlockOrigin/uBOL-home/releases/download/2026.1218.1630/uBOLite_2026.1218.1630.chromium.zip";
const UBOL_SHA256: &str = "2d2e82a714af645f79a7701dc145f4a0bbf75f966df007bc3830b123f62b14c7";
const MAX_EXTENSION_BYTES: usize = 64 * 1024 * 1024;
const ENV_OVERRIDE: &str = "AGENT_OS_UBLOCK_EXTENSION";

fn provision_lock() -> &'static AsyncMutex<()> {
    static LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| AsyncMutex::new(()))
}

fn validate_extension_dir(dir: &Path) -> Result<(), String> {
    let manifest_path = dir.join("manifest.json");
    let text = std::fs::read_to_string(&manifest_path).map_err(|error| {
        format!(
            "The browser extension manifest is missing at {}: {error}",
            manifest_path.display()
        )
    })?;
    let manifest: Value = serde_json::from_str(&text)
        .map_err(|error| format!("The browser extension manifest is invalid: {error}"))?;
    match manifest.get("manifest_version").and_then(Value::as_u64) {
        Some(3) => Ok(()),
        Some(other) => Err(format!(
            "The extension at {} uses manifest version {other}. Current Chromium only runs Manifest V3 extensions. Classic uBlock Origin is Manifest V2 and cannot run; use uBlock Origin Lite or another Manifest V3 build.",
            dir.display()
        )),
        None => Err(format!(
            "The extension at {} has no manifest_version field.",
            dir.display()
        )),
    }
}

fn find_end_of_central_directory(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 22 {
        return None;
    }
    let start = bytes.len().saturating_sub(65_535 + 22);
    for index in (start..=bytes.len() - 22).rev() {
        if bytes.get(index..index + 4) == Some(b"PK\x05\x06") {
            return Some(index);
        }
    }
    None
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<usize> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]) as usize)
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<usize> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]) as usize)
}

/// Extract a zip archive with stored or deflated entries into `target`.
/// Directory traversal entries are rejected.
fn extract_zip(bytes: &[u8], target: &Path) -> Result<(), String> {
    let eocd = find_end_of_central_directory(bytes)
        .ok_or_else(|| "The extension archive is not a valid zip file.".to_owned())?;
    let entry_count = read_u16(bytes, eocd + 10)
        .ok_or_else(|| "The extension archive header is truncated.".to_owned())?;
    let directory_offset = read_u32(bytes, eocd + 16)
        .ok_or_else(|| "The extension archive header is truncated.".to_owned())?;
    std::fs::create_dir_all(target)
        .map_err(|error| format!("Could not create the extension folder: {error}"))?;

    let mut cursor = directory_offset;
    for _ in 0..entry_count {
        if bytes.get(cursor..cursor + 4) != Some(b"PK\x01\x02") {
            return Err("The extension archive central directory is invalid.".to_owned());
        }
        let method = read_u16(bytes, cursor + 10)
            .ok_or_else(|| "The extension archive entry is truncated.".to_owned())?;
        let compressed_size = read_u32(bytes, cursor + 20)
            .ok_or_else(|| "The extension archive entry is truncated.".to_owned())?;
        let name_len = read_u16(bytes, cursor + 28)
            .ok_or_else(|| "The extension archive entry is truncated.".to_owned())?;
        let extra_len = read_u16(bytes, cursor + 30)
            .ok_or_else(|| "The extension archive entry is truncated.".to_owned())?;
        let comment_len = read_u16(bytes, cursor + 32)
            .ok_or_else(|| "The extension archive entry is truncated.".to_owned())?;
        let local_offset = read_u32(bytes, cursor + 42)
            .ok_or_else(|| "The extension archive entry is truncated.".to_owned())?;
        let name_bytes = bytes
            .get(cursor + 46..cursor + 46 + name_len)
            .ok_or_else(|| "The extension archive entry name is truncated.".to_owned())?;
        let name = String::from_utf8_lossy(name_bytes).into_owned();
        cursor += 46 + name_len + extra_len + comment_len;

        if name.ends_with('/') {
            continue;
        }
        let relative = Path::new(&name);
        if relative.is_absolute()
            || name.contains('\\')
            || relative.components().any(|component| {
                matches!(
                    component,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err("The extension archive contains an unsafe path.".to_owned());
        }
        if bytes.get(local_offset..local_offset + 4) != Some(b"PK\x03\x04") {
            return Err("The extension archive local header is invalid.".to_owned());
        }
        let local_name_len = read_u16(bytes, local_offset + 26)
            .ok_or_else(|| "The extension archive local header is truncated.".to_owned())?;
        let local_extra_len = read_u16(bytes, local_offset + 28)
            .ok_or_else(|| "The extension archive local header is truncated.".to_owned())?;
        let data_start = local_offset + 30 + local_name_len + local_extra_len;
        let compressed = bytes
            .get(data_start..data_start + compressed_size)
            .ok_or_else(|| "The extension archive entry data is truncated.".to_owned())?;
        let data = match method {
            0 => compressed.to_vec(),
            8 => {
                let mut decoded = Vec::new();
                flate2::read::DeflateDecoder::new(compressed)
                    .read_to_end(&mut decoded)
                    .map_err(|error| format!("Could not unpack the extension archive: {error}"))?;
                decoded
            }
            other => {
                return Err(format!(
                    "The extension archive uses unsupported compression method {other}."
                ));
            }
        };
        let output_path = target.join(relative);
        if let Some(parent) = output_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("Could not create extension folders: {error}"))?;
        }
        std::fs::write(&output_path, data)
            .map_err(|error| format!("Could not write extension file: {error}"))?;
    }
    Ok(())
}

/// Return the unpacked uBlock Origin Lite extension folder, downloading and
/// extracting the pinned release into `<data_dir>/extensions` when needed.
pub async fn ensure_ublock_extension(data_dir: &Path) -> Result<PathBuf, String> {
    let _guard = provision_lock().lock().await;
    if let Some(override_dir) = std::env::var_os(ENV_OVERRIDE)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
    {
        validate_extension_dir(&override_dir)?;
        return Ok(override_dir);
    }

    let extensions_dir = data_dir.join("extensions");
    let target = extensions_dir.join("ublock-origin-lite");
    if target.join("manifest.json").is_file() && validate_extension_dir(&target).is_ok() {
        return Ok(target);
    }
    tokio::fs::create_dir_all(&extensions_dir)
        .await
        .map_err(|error| format!("Could not create the extensions folder: {error}"))?;

    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::limited(5))
        .timeout(Duration::from_secs(120))
        .user_agent(concat!("AgentOS/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| format!("Could not create the extension download client: {error}"))?;
    let response = client.get(UBOL_URL).send().await.map_err(|error| {
        format!("Could not download uBlock Origin Lite {UBOL_VERSION}: {error}")
    })?;
    if !response.status().is_success() {
        return Err(format!(
            "Could not download uBlock Origin Lite {UBOL_VERSION} (HTTP {}).",
            response.status()
        ));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| format!("Could not read the uBlock Origin Lite download: {error}"))?;
    if bytes.len() > MAX_EXTENSION_BYTES {
        return Err("The uBlock Origin Lite download is larger than expected.".to_owned());
    }
    let digest = hex::encode(Sha256::digest(&bytes));
    if digest != UBOL_SHA256 {
        return Err(format!(
            "The uBlock Origin Lite download failed its checksum check (got {digest})."
        ));
    }

    let staging = extensions_dir.join(format!("ublock-origin-lite-{}", new_id()));
    let payload = bytes.to_vec();
    let staging_path = staging.clone();
    let extracted = tokio::task::spawn_blocking(move || extract_zip(&payload, &staging_path))
        .await
        .map_err(|error| format!("Could not unpack the extension archive: {error}"))?;
    if let Err(error) = extracted {
        let _ = tokio::fs::remove_dir_all(&staging).await;
        return Err(error);
    }
    if target.exists() {
        tokio::fs::remove_dir_all(&target)
            .await
            .map_err(|error| format!("Could not replace the old extension folder: {error}"))?;
    }
    tokio::fs::rename(&staging, &target)
        .await
        .map_err(|error| format!("Could not install the extension folder: {error}"))?;
    validate_extension_dir(&target)?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Downloads and unpacks the pinned uBlock Origin Lite release.
    /// Run with: `cargo test -p agent-os-server browser_extensions -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "needs network access to GitHub"]
    async fn downloads_and_extracts_ublock_origin_lite() {
        let dir = tempfile::tempdir().unwrap();
        let extension = ensure_ublock_extension(dir.path())
            .await
            .expect("provision");
        assert!(extension.join("manifest.json").is_file());
        let manifest: Value = serde_json::from_str(
            &std::fs::read_to_string(extension.join("manifest.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["manifest_version"], 3);
        let second = ensure_ublock_extension(dir.path()).await.expect("reuse");
        assert_eq!(second, extension);
    }
}
