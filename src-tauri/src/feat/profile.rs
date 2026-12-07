use crate::{
    cmd,
    config::{Config, PrfItem, PrfOption, profiles::profiles_draft_update_item_safe},
    core::{CoreManager, handle, tray, validate::ValidationOutcome},
    utils::help::{mask_err, mask_url},
};
use anyhow::{Result, bail};
use clash_verge_logging::{Type, logging, logging_error};
use futures::future::join_all;
use smartstring::alias::String;
use tauri::Emitter as _;

/// Toggle proxy profile
pub async fn toggle_proxy_profile(profile_index: String) {
    logging_error!(
        Type::Config,
        cmd::patch_profiles_config_by_profile_index(profile_index).await
    );
}

pub async fn switch_proxy_node(group_name: &str, proxy_name: &str) {
    match handle::Handle::mihomo()
        .await
        .select_node_for_group(group_name, proxy_name)
        .await
    {
        Ok(_) => {
            logging!(info, Type::Tray, "切换代理成功: {} -> {}", group_name, proxy_name);
            let _ = handle::Handle::app_handle().emit("verge://refresh-proxy-config", ());
            let _ = tray::Tray::global().update_menu().await;
            return;
        }
        Err(err) => {
            logging!(
                error,
                Type::Tray,
                "切换代理失败: {} -> {}, 错误: {:?}",
                group_name,
                proxy_name,
                err
            );
        }
    }

    match handle::Handle::mihomo()
        .await
        .select_node_for_group(group_name, proxy_name)
        .await
    {
        Ok(_) => {
            logging!(info, Type::Tray, "代理切换回退成功: {} -> {}", group_name, proxy_name);
            let _ = tray::Tray::global().update_menu().await;
        }
        Err(err) => {
            logging!(
                error,
                Type::Tray,
                "代理切换最终失败: {} -> {}, 错误: {:?}",
                group_name,
                proxy_name,
                err
            );
        }
    }
}

async fn should_update_profile(uid: &String, ignore_auto_update: bool) -> Result<Option<(String, Option<PrfOption>)>> {
    let profiles = Config::profiles().await;
    let profiles = profiles.latest_arc();
    let item = profiles.get_item(uid)?;
    let is_remote = item.itype.as_ref().is_some_and(|s| s == "remote");

    if !is_remote {
        logging!(info, Type::Config, "[订阅更新] {uid} 不是远程订阅，跳过更新");
        Ok(None)
    } else if item.url.is_none() {
        logging!(warn, Type::Config, "Warning: [订阅更新] {uid} 缺少URL，无法更新");
        bail!("failed to get the profile item url");
    } else if !ignore_auto_update && !item.option.as_ref().and_then(|o| o.allow_auto_update).unwrap_or(true) {
        logging!(info, Type::Config, "[订阅更新] {} 禁止自动更新，跳过更新", uid);
        Ok(None)
    } else {
        logging!(
            info,
            Type::Config,
            "[订阅更新] {} 是远程订阅，URL: {}",
            uid,
            mask_url(
                item.url
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("Profile URL is None"))?
            )
        );
        Ok(Some((
            item.url.clone().ok_or_else(|| anyhow::anyhow!("Profile URL is None"))?,
            item.option.clone(),
        )))
    }
}

async fn perform_profile_update(
    uid: &String,
    url: &String,
    opt: Option<&PrfOption>,
    option: Option<&PrfOption>,
    is_mannual_trigger: bool,
) -> Result<()> {
    logging!(info, Type::Config, "[订阅更新] 开始下载新的订阅内容");
    let merged_opt = PrfOption::merge(opt, option);
    let profiles = Config::profiles().await;
    let profiles_arc = profiles.latest_arc();
    let profile_name = profiles_arc
        .get_name_by_uid(uid)
        .cloned()
        .unwrap_or_else(|| String::from("UnKnown Profile"));

    let selected_route = merged_opt.as_ref().map_or((false, false), |option| {
        let local = option.self_proxy.unwrap_or(false);
        (local, !local && option.with_proxy.unwrap_or(false))
    });
    let mut last_err = None;
    for (self_proxy, with_proxy) in [selected_route, (true, false), (false, true), (false, false)]
        .into_iter()
        .enumerate()
        .filter_map(|(index, route)| (index == 0 || route != selected_route).then_some(route))
    {
        let mut transport = merged_opt.clone().unwrap_or_default();
        transport.self_proxy = Some(self_proxy);
        transport.with_proxy = Some(with_proxy);
        let deadline = std::time::Duration::from_secs(transport.timeout_seconds.unwrap_or(20).saturating_add(1));
        let download = tokio::time::timeout(deadline, PrfItem::from_url(url, None, None, Some(&transport)))
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Subscription download timed out")));
        match download {
            Ok(mut item) => {
                if let Some(downloaded_options) = item.option.as_mut() {
                    downloaded_options.self_proxy = merged_opt.as_ref().and_then(|option| option.self_proxy);
                    downloaded_options.with_proxy = merged_opt.as_ref().and_then(|option| option.with_proxy);
                }
                profiles_draft_update_item_safe(uid, &mut item).await?;
                if (self_proxy, with_proxy) != selected_route && (self_proxy || with_proxy) {
                    handle::Handle::notice_message("update_with_clash_proxy", profile_name);
                }
                return Ok(());
            }
            Err(error) => {
                logging!(
                    warn,
                    Type::Config,
                    "[订阅更新] 下载失败: {}",
                    mask_err(&error.to_string())
                );
                last_err = Some(error);
            }
        }
    }
    let last_err = last_err.unwrap_or_else(|| anyhow::anyhow!("No subscription download route available"));

    if is_mannual_trigger {
        handle::Handle::notice_message(
            "update_failed_even_with_clash",
            format!("{profile_name} - {}", mask_err(&last_err.to_string())),
        );
    }
    Err(last_err)
}

pub async fn update_profile(
    uid: &String,
    option: Option<&PrfOption>,
    auto_refresh: bool,
    ignore_auto_update: bool,
    is_mannual_trigger: bool,
) -> Result<bool> {
    logging!(info, Type::Config, "[订阅更新] 开始更新订阅 {}", uid);
    let Some((url, opt)) = should_update_profile(uid, ignore_auto_update).await? else {
        return Ok(false);
    };
    perform_profile_update(uid, &url, opt.as_ref(), option, is_mannual_trigger).await?;
    if auto_refresh && Config::profiles().await.latest_arc().is_current_profile_index(uid) {
        refresh_core_config(is_mannual_trigger).await?;
    }
    Ok(true)
}

async fn refresh_core_config(is_mannual_trigger: bool) -> Result<()> {
    logging!(info, Type::Config, "[订阅更新] 更新内核配置");
    match CoreManager::global().update_config_forced().await {
        Ok(outcome) if outcome.is_valid() => {
            logging!(info, Type::Config, "[订阅更新] 更新成功");
            handle::Handle::refresh_clash();
        }
        Ok(outcome @ (ValidationOutcome::Skipped { .. } | ValidationOutcome::Busy)) if !is_mannual_trigger => {
            logging!(info, Type::Config, "[订阅更新] 本次配置刷新已跳过: {}", outcome);
        }
        Ok(outcome) => {
            let message = outcome.to_string();
            logging!(error, Type::Config, "[订阅更新] 更新失败: {}", message);
            handle::Handle::notice_message("update_failed", message.clone());
            bail!(message);
        }
        Err(err) => {
            logging!(error, Type::Config, "[订阅更新] 更新失败: {}", err);
            handle::Handle::notice_message("update_failed", format!("{err}"));
            return Err(err);
        }
    }

    Ok(())
}

pub async fn update_profiles(indices: &[String]) -> Result<()> {
    logging!(info, Type::Config, "[订阅更新] 批量更新 {} 个订阅", indices.len());

    let mut results = Vec::with_capacity(indices.len());
    for batch in indices.chunks(4) {
        results.extend(join_all(batch.iter().map(|uid| update_profile(uid, None, false, true, true))).await);
    }

    let errors = results
        .iter()
        .enumerate()
        .filter_map(|(index, result)| result.as_ref().err().map(|err| format!("{}: {err}", indices[index])))
        .collect::<Vec<_>>();

    let current_profile = Config::profiles().await.latest_arc().current.clone();
    let current_profile_updated = indices
        .iter()
        .zip(&results)
        .any(|(uid, result)| current_profile.as_ref() == Some(uid) && matches!(result, Ok(true)));

    if current_profile_updated {
        logging!(info, Type::Config, "[订阅更新] 下载已完成，统一更新内核配置");
        refresh_core_config(true).await?;
    }

    if errors.is_empty() {
        Ok(())
    } else {
        bail!("{} 个订阅更新失败: {}", errors.len(), errors.join("; "))
    }
}

/// 增强配置
pub async fn enhance_profiles() -> Result<ValidationOutcome> {
    CoreManager::global().update_config_forced().await
}
