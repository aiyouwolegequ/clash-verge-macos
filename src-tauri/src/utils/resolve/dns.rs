use crate::{
    config::Config,
    core::{CoreManager, handle::Handle, manager::RunningMode},
    utils::dirs,
};
use anyhow::{Context as _, Result, ensure};
use clash_verge_logging::{Type, logging};
use serde_yaml_ng::{Mapping, Value};
use std::{process::Stdio, time::Duration};
use tauri_plugin_clash_verge_sysinfo::libc;
use tokio::{process::Command, sync::Mutex, time::timeout};

const PLACEHOLDER_DNS: &str = "114.114.114.114";
static DNS_LOCK: Mutex<()> = Mutex::const_new(());

fn needs_public_dns(config: &Mapping) -> bool {
    let Some(dns) = config.get("dns").and_then(Value::as_mapping) else {
        return false;
    };
    config
        .get("tun")
        .and_then(Value::as_mapping)
        .and_then(|tun| tun.get("enable"))
        .and_then(Value::as_bool)
        == Some(true)
        && dns.get("enable").and_then(Value::as_bool) == Some(true)
        && dns.get("enhanced-mode").and_then(Value::as_str) == Some("fake-ip")
}

pub async fn sync_public_dns() {
    let _guard = DNS_LOCK.lock().await;
    if Handle::global().is_exiting() {
        return;
    }

    let runtime = Config::runtime().await.latest_arc();
    let running = !matches!(*CoreManager::global().get_running_mode(), RunningMode::NotRunning);
    let script = if running && runtime.config.as_ref().is_some_and(needs_public_dns) {
        "set_dns.sh"
    } else {
        "unset_dns.sh"
    };
    if let Err(error) = run_dns_script(script).await {
        logging!(warn, Type::Config, "Failed to synchronize system DNS: {error:#}");
    }
}

pub async fn restore_public_dns() -> Result<()> {
    let _guard = DNS_LOCK.lock().await;
    run_dns_script("unset_dns.sh").await
}

async fn run_dns_script(name: &str) -> Result<()> {
    let resources = dirs::app_resources_dir()?;
    let state_dir = dirs::app_home_dir()?;
    tokio::fs::create_dir_all(&state_dir).await?;
    let child = Command::new("/bin/bash")
        .arg(resources.join(name))
        .arg(PLACEHOLDER_DNS)
        .arg(resources.join(".original_dns.txt"))
        .current_dir(state_dir)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .process_group(0)
        .spawn()
        .with_context(|| format!("could not start {name}"))?;
    let group = libc::pid_t::try_from(child.id().context("DNS script has no process ID")?)?;
    // Kill networksetup along with the script on timeout so it cannot write after the lock is released.
    let group = scopeguard::guard(group, |group| {
        // The child was spawned in its own process group.
        unsafe { libc::killpg(group, libc::SIGKILL) };
    });
    let output = timeout(Duration::from_secs(5), child.wait_with_output())
        .await
        .with_context(|| format!("{name} timed out"))??;
    scopeguard::ScopeGuard::into_inner(group);

    ensure!(
        output.status.success(),
        "{name} failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::needs_public_dns;

    #[test]
    #[allow(clippy::expect_used)]
    fn public_dns_requires_an_enabled_tun_and_fake_ip_resolver() {
        for (tun, dns, mode, expected) in [
            (true, true, "fake-ip", true),
            (false, true, "fake-ip", false),
            (true, false, "fake-ip", false),
            (true, true, "redir-host", false),
        ] {
            let config = serde_yaml_ng::from_str(&format!(
                "tun: {{ enable: {tun} }}\ndns: {{ enable: {dns}, enhanced-mode: {mode} }}"
            ))
            .expect("parse runtime configuration");
            assert_eq!(needs_public_dns(&config), expected);
        }
    }
}
