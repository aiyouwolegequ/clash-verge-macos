use super::{CoreManager, RunningMode};
use crate::{
    config::{Config, ConfigType, runtime::IRuntime},
    constants::timing,
    core::{
        handle,
        service::{self, StageRequest},
        validate::{CoreConfigValidator, ValidationOutcome, ValidationSkipReason},
    },
    utils::{dirs, help, resolve::dns::sync_public_dns},
};
use anyhow::{Result, anyhow};
use clash_verge_logging::{Type, logging};
use clash_verge_service_ipc::StageRuntimeOutcome;
use smartstring::alias::String;
use std::{collections::HashSet, time::Instant};
use tauri_plugin_mihomo::Error as MihomoError;

impl CoreManager {
    pub async fn set_proxy_mode(&self, mode: &str) -> Result<()> {
        anyhow::ensure!(
            matches!(mode, "rule" | "global" | "direct" | "script"),
            "Invalid proxy mode: {mode}"
        );
        let _operation = self.operation_lock.lock().await;
        let clash = Config::clash().await;
        let previous = clash.data_arc();
        let mut config = (*previous).clone();
        let mut patch = serde_yaml_ng::Mapping::new();
        patch.insert("mode".into(), mode.into());
        config.patch_config(&patch);
        config.save_config().await?;

        let result = handle::Handle::mihomo()
            .await
            .patch_base_config(&serde_json::json!({ "mode": mode }))
            .await;
        if let Err(error) = result {
            if let Err(restore_error) = previous.save_config().await {
                logging!(
                    error,
                    Type::Config,
                    "Failed to restore proxy mode on disk: {restore_error:#}"
                );
            }
            return Err(error.into());
        }
        clash.edit_draft(|draft| draft.patch_config(&patch));
        clash.apply();
        Config::runtime().await.edit_draft(|runtime| {
            if let Some(config) = runtime.config.as_mut() {
                config.extend(patch);
            }
        });
        Config::runtime().await.apply();

        if Config::verge().await.data_arc().auto_close_connection.unwrap_or(false)
            && let Err(error) = handle::Handle::mihomo().await.close_all_connections().await
        {
            logging!(
                warn,
                Type::Core,
                "Failed to close connections after changing proxy mode: {error}"
            );
        }
        Ok(())
    }

    pub async fn update_geo_data(&self) -> Result<()> {
        let _operation = self.operation_lock.lock().await;
        if matches!(*self.get_running_mode(), RunningMode::Service) {
            service::require_runtime_geo_read()?;
        }
        handle::Handle::mihomo().await.update_geo().await?;
        service::sync_runtime_geo_by_service().await
    }

    pub async fn use_default_config(&self, error_key: &str, error_msg: &str) -> Result<()> {
        use crate::constants::files::RUNTIME_CONFIG;

        let runtime_path = dirs::app_home_dir()?.join(RUNTIME_CONFIG);
        let clash_config = &Config::clash().await.latest_arc().0;

        Config::runtime().await.edit_draft(|d| {
            *d = IRuntime {
                config: Some(clash_config.to_owned()),
                exists_keys: HashSet::new(),
                chain_logs: Default::default(),
            }
        });

        help::save_yaml(&runtime_path, &clash_config, Some("# Clash Verge Runtime")).await?;
        handle::Handle::notice_message(error_key, error_msg);
        Ok(())
    }

    pub async fn update_config_forced(&self) -> Result<ValidationOutcome> {
        self.update_config_with_force(true).await
    }

    pub async fn update_config_with_force(&self, force: bool) -> Result<ValidationOutcome> {
        let _operation = self.operation_lock.lock().await;
        self.update_config_with_force_unlocked(force).await
    }

    async fn update_config_with_force_unlocked(&self, force: bool) -> Result<ValidationOutcome> {
        if handle::Handle::global().is_exiting() {
            return Ok(ValidationOutcome::Skipped {
                reason: ValidationSkipReason::Exiting,
            });
        }

        if !force && !self.should_update_config() {
            logging!(debug, Type::Core, "Skipping config update due to debounce");
            return Ok(ValidationOutcome::Skipped {
                reason: ValidationSkipReason::Debounced,
            });
        }

        if force {
            self.set_last_update(Instant::now());
        }

        self.perform_config_update().await
    }

    pub async fn update_config_checked(&self) -> Result<()> {
        let outcome = self.update_config_forced().await?;
        if outcome.is_valid() {
            Ok(())
        } else {
            Err(anyhow!("{outcome}"))
        }
    }

    fn should_update_config(&self) -> bool {
        let now = Instant::now();
        let last = self.get_last_update();

        if let Some(last_time) = last
            && now.duration_since(*last_time) < timing::CONFIG_UPDATE_DEBOUNCE
        {
            return false;
        }

        self.set_last_update(now);
        true
    }

    async fn perform_config_update(&self) -> Result<ValidationOutcome> {
        if let Err(err) = Config::generate().await {
            let message: String = err.to_string().into();
            Config::runtime().await.discard();
            return Ok(ValidationOutcome::invalid_from_message(message));
        }

        self.apply_generate_config_unlocked().await
    }

    #[allow(clippy::cognitive_complexity)]
    pub async fn apply_generate_config(&self) -> Result<ValidationOutcome> {
        let _operation = self.operation_lock.lock().await;
        self.apply_generate_config_unlocked().await
    }

    #[allow(clippy::cognitive_complexity)]
    async fn apply_generate_config_unlocked(&self) -> Result<ValidationOutcome> {
        use crate::constants::files::RUNTIME_CONFIG;

        let run_path = dirs::app_home_dir()?.join(RUNTIME_CONFIG);
        let backup_path = run_path.with_extension("yaml.bak");

        // 1. Back up current config file if it exists
        let has_backup = if run_path.exists() {
            if let Err(err) = tokio::fs::copy(&run_path, &backup_path).await {
                logging!(warn, Type::Core, "Failed to back up runtime config: {err}");
                false
            } else {
                true
            }
        } else {
            false
        };

        // 2. Generate the new config file
        let run_path = match Config::generate_file(ConfigType::Run).await {
            Ok(p) => p,
            Err(e) => {
                if has_backup {
                    let _ = tokio::fs::remove_file(&backup_path).await;
                }
                Config::runtime().await.discard();
                return Err(e);
            }
        };

        let path_str = dirs::path_to_str(&run_path)?;

        let service_running = matches!(*self.get_running_mode(), RunningMode::Service);
        // TUN changes require startup readiness checks, even when hot reload is available.
        let runtime = Config::runtime().await;
        let previous = runtime.data_arc();
        let next = runtime.latest_arc();
        let previous_tun = previous.config.as_ref().and_then(|config| config.get("tun"));
        let next_tun = next.config.as_ref().and_then(|config| config.get("tun"));
        let tun_changed = previous_tun != next_tun;

        if !service_running && !tun_changed {
            // Try to hot-reload config directly via REST API first (fast path).
            match self.reload_config(path_str).await {
                Ok(_) => {
                    Config::runtime().await.apply();
                    sync_public_dns().await;
                    logging!(info, Type::Core, "Configuration hot-reloaded successfully");
                    if has_backup {
                        let _ = tokio::fs::remove_file(&backup_path).await;
                    }
                    return Ok(ValidationOutcome::Valid);
                }
                Err(reload_err) => logging!(
                    warn,
                    Type::Core,
                    "Failed to reload config via API: {reload_err}. Running sidecar validator to check configuration correctness..."
                ),
            }
        }

        // 4. Run sidecar validator before applying the generated config with a restart.
        match CoreConfigValidator::global().validate_config_outcome().await {
            Ok(outcome) if outcome.is_valid() => {
                // A compatible Service stages into its private runtime so Mihomo can reload in place.
                if service_running && !tun_changed && service::active_service_supports_runtime_staging() {
                    match service::stage_runtime_by_service(&run_path).await {
                        Ok(StageRequest::Answered(StageRuntimeOutcome::Staged { config_path })) => {
                            match self.reload_config(&config_path).await {
                                Ok(()) => {
                                    Config::runtime().await.apply();
                                    sync_public_dns().await;
                                    logging!(info, Type::Core, "Configuration staged and hot-reloaded by service");
                                    if has_backup {
                                        let _ = tokio::fs::remove_file(&backup_path).await;
                                    }
                                    return Ok(ValidationOutcome::Valid);
                                }
                                Err(error) => logging!(
                                    warn,
                                    Type::Core,
                                    "Staged configuration reload failed: {error}; falling back to restart"
                                ),
                            }
                        }
                        Ok(StageRequest::Refused { code, message }) if StageRequest::is_about_the_bundle(code) => {
                            if has_backup {
                                let _ = tokio::fs::copy(&backup_path, &run_path).await;
                                let _ = tokio::fs::remove_file(&backup_path).await;
                            }
                            Config::runtime().await.discard();
                            return Err(anyhow!("Service refused the runtime bundle: {message}"));
                        }
                        Ok(StageRequest::Answered(StageRuntimeOutcome::RestartRequired { reason })) => logging!(
                            info,
                            Type::Core,
                            "Service requested a core restart after staging: {reason:?}"
                        ),
                        Ok(StageRequest::Refused { code, message }) => logging!(
                            warn,
                            Type::Core,
                            "Service refused runtime staging ({code}): {message}; falling back to restart"
                        ),
                        Err(error) => logging!(
                            warn,
                            Type::Core,
                            "Runtime staging did not complete: {error:#}; falling back to restart"
                        ),
                    }
                }

                logging!(
                    info,
                    Type::Core,
                    "Configuration is valid. Attempting core restart to apply configuration..."
                );
                match self.restart_core_unlocked().await {
                    Ok(_) => {
                        Config::runtime().await.apply();
                        sync_public_dns().await;
                        logging!(info, Type::Core, "Configuration applied after core restart");
                        if has_backup {
                            let _ = tokio::fs::remove_file(&backup_path).await;
                        }
                        Ok(ValidationOutcome::Valid)
                    }
                    Err(restart_err) => {
                        logging!(error, Type::Core, "Failed to restart core: {restart_err}");
                        if has_backup {
                            if let Err(restore_err) = tokio::fs::copy(&backup_path, &run_path).await {
                                logging!(error, Type::Core, "Failed to restore backup config: {restore_err}");
                            }
                            let _ = tokio::fs::remove_file(&backup_path).await;
                        }
                        Config::runtime().await.discard();
                        if has_backup
                            && !service::has_active_service_session()
                            && matches!(*self.get_running_mode(), RunningMode::NotRunning)
                            && let Err(error) = self.start_core_unlocked().await
                        {
                            logging!(
                                error,
                                Type::Core,
                                "Could not recover the previous configuration: {error:#}"
                            );
                        }
                        sync_public_dns().await;
                        Err(anyhow!("Failed to apply config: {restart_err}"))
                    }
                }
            }
            Ok(outcome) => {
                logging!(
                    warn,
                    Type::Core,
                    "Configuration is invalid: {outcome}. Restoring backup..."
                );
                if has_backup {
                    if let Err(restore_err) = tokio::fs::copy(&backup_path, &run_path).await {
                        logging!(error, Type::Core, "Failed to restore backup config: {restore_err}");
                    }
                    let _ = tokio::fs::remove_file(&backup_path).await;
                }
                Config::runtime().await.discard();
                Ok(outcome)
            }
            Err(validate_err) => {
                logging!(
                    error,
                    Type::Core,
                    "Validation process failed: {validate_err}. Restoring backup..."
                );
                if has_backup {
                    if let Err(restore_err) = tokio::fs::copy(&backup_path, &run_path).await {
                        logging!(error, Type::Core, "Failed to restore backup config: {restore_err}");
                    }
                    let _ = tokio::fs::remove_file(&backup_path).await;
                }
                Config::runtime().await.discard();
                Err(validate_err)
            }
        }
    }

    async fn reload_config(&self, path: &str) -> Result<(), MihomoError> {
        handle::Handle::mihomo().await.reload_config(true, path).await
    }
}
