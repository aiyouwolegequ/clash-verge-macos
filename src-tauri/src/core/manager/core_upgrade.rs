use super::{CoreManager, RunningMode};
use crate::{
    config::Config,
    core::{handle::Handle, service},
    utils::{
        network::{NetworkManager, ProxyType},
        resolve::dns::sync_public_dns,
    },
};
use anyhow::{Context as _, Result, bail, ensure};
use reqwest::{Client, Url, header::LOCATION};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use std::{io::Read as _, os::unix::fs::PermissionsExt as _, path::Path, time::Duration};

const RELEASES: &str = "https://api.github.com/repos/MetaCubeX/mihomo/releases";
const DOWNLOADS: &str = "https://github.com/MetaCubeX/mihomo/releases/download";
const MAX_PACKAGE: usize = 64 * 1024 * 1024;
const MAX_EXECUTABLE: u64 = 128 * 1024 * 1024;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
}

impl CoreManager {
    pub async fn upgrade_mihomo(&self) -> Result<bool> {
        let core = Config::verge().await.data_arc().get_valid_clash_core();
        let alpha = core.ends_with("-alpha");
        let target = std::env::current_exe()?.with_file_name(core.as_str());
        let endpoint = if alpha { "tags/Prerelease-Alpha" } else { "latest" };
        let metadata = download(&format!("{RELEASES}/{endpoint}"), 20, 2 * 1024 * 1024).await?;
        let release: Release = serde_json::from_slice(&metadata)?;
        let (asset, version) = select_asset(&release, alpha)?;
        let version = version.to_owned();
        let installed = read_core_version(&target).await.ok();

        let service_running = matches!(*self.get_running_mode(), RunningMode::Service);
        if installed.as_ref().is_some_and(|installed| installed == &version)
            && (!service_running || running_version_is(&version).await)
        {
            return Ok(false);
        }

        let digest = asset
            .digest
            .as_deref()
            .and_then(|digest| digest.strip_prefix("sha256:"))
            .context("Mihomo release asset has no SHA-256 digest")?;
        let package = download(
            &format!("{DOWNLOADS}/{}/{}", release.tag_name, asset.name),
            180,
            MAX_PACKAGE,
        )
        .await?;
        ensure!(
            hex::encode(Sha256::digest(&package)) == digest,
            "Mihomo package SHA-256 mismatch"
        );

        let directory = target.parent().context("Mihomo executable has no parent directory")?;
        let stage_directory = directory.to_path_buf();
        let staged = tokio::task::spawn_blocking(move || stage_core(&stage_directory, &package)).await??;
        ensure!(
            read_core_version(&staged).await? == version,
            "Downloaded Mihomo reported an unexpected version"
        );

        let _operation = self.operation_lock.lock().await;
        ensure!(
            Config::verge().await.data_arc().get_valid_clash_core() == core,
            "The selected core changed during download. Retry the upgrade."
        );
        ensure!(!Handle::global().is_exiting(), "Clash Verge is exiting");
        if read_core_version(&target).await.ok().as_deref() == Some(&version) && running_version_is(&version).await {
            return Ok(false);
        }

        let service_running = matches!(*self.get_running_mode(), RunningMode::Service);
        let backup = tempfile::Builder::new()
            .prefix(".mihomo-rollback-")
            .tempdir_in(directory)?;
        let rollback = backup.path().join("core");
        let has_backup = match std::fs::hard_link(&target, &rollback) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(anyhow::Error::new(error).context("Could not back up the installed core")),
        };
        staged
            .persist(&target)
            .context("Could not replace the installed core")?;

        let mut staged_for_service = false;
        let outcome: Result<()> = async {
            if service_running {
                service::stage_approved_core(&target).await?;
                staged_for_service = true;
            }
            self.restart_core_unlocked().await?;
            ensure!(
                !service_running || matches!(*self.get_running_mode(), RunningMode::Service),
                "Service mode did not restart"
            );
            ensure!(
                running_version_is(&version).await,
                "Running Mihomo did not report {version}"
            );
            Ok(())
        }
        .await;

        if let Err(error) = outcome {
            if has_backup {
                if let Err(restore_error) = std::fs::rename(&rollback, &target) {
                    return Err(error.context(format!(
                        "Core rollback failed: {restore_error}. Previous core saved in {}",
                        backup.keep().display()
                    )));
                }
                if staged_for_service && let Err(restore_error) = service::stage_approved_core(&target).await {
                    return Err(error.context(format!("Failed to restore old core in Service: {restore_error:#}")));
                }
                // A refused approval leaves the old process running. Otherwise restore the old
                // process, including the case where the new binary started but failed readiness.
                if (!service_running || staged_for_service)
                    && let Err(restart_error) = self.restart_core_unlocked().await
                {
                    sync_public_dns().await;
                    return Err(error.context(format!("Failed to restart the old core: {restart_error:#}")));
                }
            }
            sync_public_dns().await;
            return Err(error);
        }

        sync_public_dns().await;
        Ok(true)
    }
}

fn select_asset(release: &Release, alpha: bool) -> Result<(&Asset, &str)> {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64-v1",
        _ => bail!("Unsupported macOS architecture"),
    };
    for variant in [format!("mihomo-darwin-{arch}-go122-"), format!("mihomo-darwin-{arch}-")] {
        for asset in &release.assets {
            let Some(version) = asset
                .name
                .strip_prefix(&variant)
                .and_then(|name| name.strip_suffix(".gz"))
            else {
                continue;
            };
            let matches_release = if alpha {
                release.tag_name == "Prerelease-Alpha"
                    && version.strip_prefix("alpha-").is_some_and(|hash| {
                        (7..=40).contains(&hash.len()) && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
            } else {
                release.tag_name == version
                    && version.strip_prefix('v').is_some_and(|number| {
                        number.split('.').count() == 3
                            && number
                                .split('.')
                                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
                    })
            };
            if matches_release {
                return Ok((asset, version));
            }
        }
    }
    bail!("No compatible Mihomo asset was found in {}", release.tag_name);
}

async fn download(url: &str, timeout: u64, max_bytes: usize) -> Result<Vec<u8>> {
    let mut last_error = anyhow::anyhow!("No download route available");
    for proxy in [ProxyType::Localhost, ProxyType::System, ProxyType::None] {
        let attempt = async {
            let client = NetworkManager::new()
                .create_request(proxy, Some(timeout), Some("Clash-Verge-macOS".into()), false)
                .await?;
            download_github(&client, Url::parse(url)?, max_bytes).await
        };
        match tokio::time::timeout(Duration::from_secs(timeout), attempt).await {
            Ok(Ok(bytes)) => return Ok(bytes),
            Ok(Err(error)) => last_error = error,
            Err(error) => last_error = error.into(),
        }
    }
    Err(last_error.context(format!("Could not download {url}")))
}

async fn download_github(client: &Client, mut url: Url, max_bytes: usize) -> Result<Vec<u8>> {
    for _ in 0..5 {
        ensure!(
            url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.port_or_known_default() == Some(443)
                && matches!(
                    url.host_str(),
                    Some("api.github.com" | "github.com" | "release-assets.githubusercontent.com")
                ),
            "Unrecognized Mihomo download host"
        );
        let mut response = client
            .get(url.clone())
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get(LOCATION)
                .context("Download redirect has no location")?;
            url = url.join(location.to_str()?)?;
            continue;
        }
        ensure!(response.status().is_success(), "GitHub returned {}", response.status());
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(reqwest::Error::without_url)? {
            ensure!(
                chunk.len() <= max_bytes - bytes.len(),
                "Mihomo download exceeds the size limit"
            );
            bytes.extend_from_slice(&chunk);
        }
        return Ok(bytes);
    }
    bail!("Too many redirects while downloading Mihomo");
}

fn stage_core(directory: &Path, package: &[u8]) -> Result<tempfile::TempPath> {
    let mut staged = tempfile::Builder::new()
        .prefix(".mihomo-upgrade-")
        .tempfile_in(directory)?;
    let mut decompressed = flate2::read::GzDecoder::new(package).take(MAX_EXECUTABLE + 1);
    let size = std::io::copy(&mut decompressed, &mut staged)?;
    ensure!(
        size > 0 && size <= MAX_EXECUTABLE,
        "Invalid Mihomo executable size: {size}"
    );
    staged
        .as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o755))?;
    staged.as_file().sync_all()?;
    Ok(staged.into_temp_path())
}

async fn read_core_version(path: &Path) -> Result<String> {
    let output = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::process::Command::new(path).kill_on_drop(true).arg("-v").output(),
    )
    .await??;
    ensure!(
        output.status.success(),
        "Mihomo version check exited with {}",
        output.status
    );
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .find(|part| part.starts_with("alpha-") || part.starts_with("v1."))
        .map(str::to_owned)
        .context("Could not read the Mihomo version")
}

async fn running_version_is(version: &str) -> bool {
    Handle::mihomo()
        .await
        .get_version()
        .await
        .is_ok_and(|running| running.version == version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_only_an_asset_for_the_release_and_host() -> Result<()> {
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else {
            "amd64-v1"
        };
        let package = |name: String| Asset { name, digest: None };
        let mut release = Release {
            tag_name: "v1.19.34".to_owned(),
            assets: vec![
                package(format!("mihomo-darwin-{arch}-go122-v1.19.33.gz")),
                package(format!("mihomo-darwin-{arch}-v1.19.34.gz")),
                package(format!("mihomo-darwin-{arch}-go122-v1.19.34.gz")),
            ],
        };
        let (asset, version) = select_asset(&release, false)?;
        assert_eq!(version, "v1.19.34");
        assert!(asset.name.contains("-go122-"));
        release.tag_name = "v1.19.35".to_owned();
        assert!(select_asset(&release, false).is_err());
        Ok(())
    }

    #[test]
    fn rejects_an_invalid_package_without_replacing_a_core() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let installed = directory.path().join("verge-mihomo");
        std::fs::write(&installed, "previous core")?;

        assert!(stage_core(directory.path(), b"not a gzip").is_err());
        assert_eq!(std::fs::read_to_string(installed)?, "previous core");
        assert_eq!(std::fs::read_dir(directory.path())?.count(), 1);
        Ok(())
    }
}
