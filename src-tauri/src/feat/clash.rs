use crate::{
    config::Config,
    core::{CoreManager, handle, tray},
    feat::clean_async,
    utils::{
        self,
        network::{NetworkManager, ProxyType},
    },
};
use clash_verge_logging::{Type, logging};
use smartstring::alias::String;

/// Restart the Clash core
pub async fn restart_clash_core() {
    match CoreManager::global().restart_core().await {
        Ok(_) => {
            handle::Handle::refresh_clash();
            handle::Handle::notice_message("set_config::ok", "ok");
        }
        Err(err) => {
            handle::Handle::notice_message("set_config::error", format!("{err}"));
            logging!(error, Type::Core, "{err}");
        }
    }
}

/// Restart the application
pub async fn restart_app() {
    logging!(debug, Type::System, "启动重启应用流程");
    // 设置退出标志
    handle::Handle::global().set_is_exiting();

    utils::server::shutdown_embedded_server();
    Config::apply_all_and_save_file().await;

    logging!(info, Type::System, "开始异步清理资源");
    let cleanup_result = clean_async().await;

    logging!(
        info,
        Type::System,
        "资源清理完成，退出代码: {}",
        if cleanup_result { 0 } else { 1 }
    );

    let app_handle = handle::Handle::app_handle();
    app_handle.restart();
}

/// Change Clash mode from the window, tray or a hotkey.
pub async fn change_clash_mode(mode: String) -> anyhow::Result<()> {
    {
        let _patch = super::config::CONFIG_PATCH_LOCK.lock().await;
        CoreManager::global().set_proxy_mode(&mode).await?;
    }
    handle::Handle::refresh_clash();
    tray::Tray::global().update_menu_and_icon().await;
    Ok(())
}

/// Test delay to a URL through proxy.
/// Measures the HEAD response time through the local Mihomo mixed proxy.
pub async fn test_delay(url: String) -> anyhow::Result<u32> {
    use std::time::Duration;
    use tokio::time::Instant;

    let parsed = tauri::Url::parse(&url)?;
    NetworkManager::resolve_public_destination_for_request(url.as_str(), true).await?;

    tokio::time::timeout(Duration::from_secs(10), async {
        let start = Instant::now();
        let client = NetworkManager::new()
            .create_request(ProxyType::Localhost, Some(10), None, false)
            .await?;
        let response = client.head(parsed.clone()).send().await?;

        if response.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED {
            client.get(parsed).send().await?;
        }

        // frontend treats 0 as timeout
        Ok((start.elapsed().as_millis() as u32).max(1))
    })
    .await
    .unwrap_or(Ok(10000u32))
}
