//! Plugin management settings panel: master toggle, local `.zip` install, installed plugin
//! cards (enable/disable/uninstall), and online registry index browsing & installation.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gpui::prelude::*;
use gpui::*;

use super::SettingsWindow;
use super::persistence::update_config;
use crate::config::AppConfig;
use crate::i18n::{ActiveLocale, TextKey};
use crate::plugins::{
    InstalledPluginSummary, PluginManager, PluginRuntimeKind, RegistryPluginEntry, installer,
    registry,
};
use crate::theme::ThemeManager;
use crate::ui::{
    ControlHeight, FontSize, Icon, IconName, IconSize, LineHeight, Radius, SettingRow, Spacing,
    Switch,
};

#[derive(Clone, Debug, Default)]
pub(crate) enum PluginRegistryUiState {
    #[default]
    Idle,
    Loading,
    Loaded(Vec<RegistryPluginEntry>),
    Failed(String),
}

fn action_button(
    id: impl Into<ElementId>,
    label: String,
    primary: bool,
    disabled: bool,
    theme: &crate::theme::Theme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if primary {
        theme.btn_primary_bg
    } else {
        theme.btn_bg
    };
    let hover = if primary {
        theme.btn_primary_hover
    } else {
        theme.btn_hover
    };
    let active = if primary {
        theme.btn_primary_active
    } else {
        theme.btn_active
    };
    let fg = if primary {
        theme.btn_primary_text
    } else {
        theme.btn_text
    };

    let id = id.into();
    let debug_id = id.to_string();
    div()
        .id(id)
        .debug_selector(move || debug_id)
        .h(ControlHeight::MD)
        .px(Spacing::MD)
        .rounded(Radius::MD)
        .bg(bg)
        .text_color(fg)
        .text_size(FontSize::SM)
        .font_weight(FontWeight::MEDIUM)
        .flex()
        .items_center()
        .justify_center()
        .when(disabled, |this| this.opacity(0.5))
        .when(!disabled, |this| {
            this.cursor_pointer()
                .hover(move |s| s.bg(hover))
                .active(move |s| s.bg(active))
                .on_click(on_click)
        })
        .child(label)
}

fn permission_badges(p: &crate::plugins::PluginPermissions) -> Vec<String> {
    let mut badges = Vec::new();
    if p.doc_dir_read {
        badges.push("doc_dir_read".to_string());
    }
    if p.plugin_dir_read {
        badges.push("plugin_dir_read".to_string());
    }
    for host in &p.http_hosts {
        badges.push(format!("http:{host}"));
    }
    badges
}

impl SettingsWindow {
    pub(crate) fn render_plugins_panel(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.global::<ThemeManager>().theme().clone();
        let enabled_master = cx.global::<AppConfig>().plugins.enabled;

        let mut panel = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(Spacing::LG)
            .child(
                SettingRow::new(
                    cx.t(TextKey::SettingsPluginsEnabled).to_string(),
                    div()
                        .debug_selector(|| "toggle_plugins_enabled".to_string())
                        .child(
                            Switch::new("toggle_plugins_enabled", enabled_master).on_click(
                                cx.listener(|this, _, _, cx| {
                                    update_config(cx, |cfg| {
                                        cfg.plugins.enabled = !cfg.plugins.enabled
                                    });
                                    this.reload_plugins_silent(cx);
                                }),
                            ),
                        ),
                )
                .description(cx.t(TextKey::SettingsPluginsEnabledDesc).to_string()),
            );

        if !enabled_master {
            return panel;
        }

        let (installed, load_errors) = cx
            .try_global::<PluginManager>()
            .map(|pm| (pm.installed_plugins(), pm.load_errors()))
            .unwrap_or_default();

        let reload_label = cx.t(TextKey::MenuReloadPlugins).to_string();
        let install_zip_label = cx.t(TextKey::SettingsPluginsInstallZip).to_string();
        let open_folder_label = cx.t(TextKey::SettingsPluginsOpenFolder).to_string();

        let quick_actions = div()
            .w_full()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(Spacing::SM)
            .child(action_button(
                "plugins_reload_btn",
                reload_label,
                false,
                false,
                &theme,
                cx.listener(|this, _, _, cx| {
                    crate::app::commands::reload_plugins(cx);
                    cx.notify();
                    let _ = this;
                }),
            ))
            .child(action_button(
                "plugins_install_zip_btn",
                install_zip_label,
                true,
                self.installing_plugin_id.is_some(),
                &theme,
                cx.listener(|this, _, _, cx| {
                    this.install_plugin_zip_prompt(cx);
                }),
            ))
            .child(action_button(
                "plugins_open_folder_btn",
                open_folder_label,
                false,
                false,
                &theme,
                cx.listener(|_, _, _, _| {
                    if let Some(dir) = AppConfig::plugins_dir() {
                        let _ = std::fs::create_dir_all(&dir);
                        crate::platform::reveal_in_file_manager(&dir);
                    }
                }),
            ));

        let installed_heading = div()
            .text_size(FontSize::BODY)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.text_primary)
            .child(cx.t(TextKey::SettingsPluginsInstalledHeading).to_string());

        let installed_section = if installed.is_empty() && load_errors.is_empty() {
            div()
                .w_full()
                .p(Spacing::MD)
                .rounded(Radius::MD)
                .bg(theme.bg_surface)
                .text_size(FontSize::SM)
                .text_color(theme.text_muted)
                .child(cx.t(TextKey::SettingsPluginsNoneInstalled).to_string())
        } else {
            let cards: Vec<AnyElement> = installed
                .iter()
                .map(|plugin| {
                    self.render_installed_plugin_card(plugin, &theme, cx)
                        .into_any_element()
                })
                .collect();
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(Spacing::SM)
                .children(cards)
                .children(load_errors.iter().map(|err| {
                    div()
                        .w_full()
                        .p(Spacing::MD)
                        .rounded(Radius::MD)
                        .bg(theme.bg_surface)
                        .flex()
                        .flex_col()
                        .gap(Spacing::XXS)
                        .child(
                            div()
                                .text_size(FontSize::SM)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_danger)
                                .child(err.dir.display().to_string()),
                        )
                        .child(
                            div()
                                .text_size(FontSize::CAPTION)
                                .text_color(theme.text_muted)
                                .child(err.error.clone()),
                        )
                }))
        };

        panel = panel
            .child(quick_actions)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(Spacing::SM)
                    .child(installed_heading)
                    .child(installed_section),
            )
            .child(div().w_full().h(px(1.0)).bg(theme.border))
            .child(self.render_registry_section(&installed, &theme, cx));
        panel
    }

    fn render_installed_plugin_card(
        &self,
        plugin: &InstalledPluginSummary,
        theme: &crate::theme::Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let plugin_id_toggle = plugin.id.clone();
        let plugin_id_uninstall = plugin.id.clone();
        let plugin_name_uninstall = plugin.name.clone();
        let runtime_badge = match plugin.runtime {
            PluginRuntimeKind::WasiCommand => "WASI P1",
            PluginRuntimeKind::ProtocolV1 => "Protocol v1",
        };
        let perms = permission_badges(&plugin.permissions);

        let mut summary_parts = Vec::new();
        if !plugin.exporter_labels.is_empty() {
            summary_parts.push(format!("Exports: {}", plugin.exporter_labels.join(", ")));
        }
        if !plugin.importer_labels.is_empty() {
            summary_parts.push(format!("Imports: {}", plugin.importer_labels.join(", ")));
        }
        if !plugin.command_labels.is_empty() {
            summary_parts.push(format!("Commands: {}", plugin.command_labels.join(", ")));
        }
        if !plugin.block_renderer_languages.is_empty() {
            summary_parts.push(format!(
                "Blocks: {}",
                plugin.block_renderer_languages.join(", ")
            ));
        }
        if !plugin.ui_panel_labels.is_empty() {
            summary_parts.push(format!("Panels: {}", plugin.ui_panel_labels.join(", ")));
        }
        if !plugin.status_item_labels.is_empty() {
            summary_parts.push(format!("Status: {}", plugin.status_item_labels.join(", ")));
        }
        let summary_text = summary_parts.join(" · ");
        let uninstall_label = cx.t(TextKey::SettingsPluginsUninstall).to_string();

        div()
            .id(SharedString::from(format!("plugin_card_{}", plugin.id)))
            .w_full()
            .p(Spacing::MD)
            .rounded(Radius::MD)
            .bg(theme.bg_surface)
            .flex()
            .flex_col()
            .gap(Spacing::XS)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(Spacing::SM)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(Spacing::SM)
                            .child(
                                div()
                                    .text_size(FontSize::BODY)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child(plugin.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(FontSize::CAPTION)
                                    .text_color(theme.text_muted)
                                    .child(format!("{} · v{}", plugin.id, plugin.version)),
                            )
                            .child(
                                div()
                                    .px(Spacing::XS)
                                    .py(px(1.0))
                                    .rounded(Radius::SM)
                                    .bg(theme.bg_elevated)
                                    .text_size(FontSize::CAPTION)
                                    .text_color(theme.text_secondary)
                                    .child(runtime_badge),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(Spacing::SM)
                            .when(plugin.is_in_default_dir, |this| {
                                let pid = plugin_id_uninstall.clone();
                                let pname = plugin_name_uninstall.clone();
                                let pid_id = plugin.id.clone();
                                this.child(action_button(
                                    SharedString::from(format!("plugin_uninstall_{pid_id}")),
                                    uninstall_label,
                                    false,
                                    false,
                                    theme,
                                    cx.listener(move |this, _, _, cx| {
                                        this.uninstall_installed_plugin(&pid, &pname, cx);
                                    }),
                                ))
                            })
                            .child(
                                Switch::new(
                                    SharedString::from(format!("plugin_toggle_{}", plugin.id)),
                                    plugin.enabled,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.toggle_plugin_enabled(&plugin_id_toggle, cx);
                                    },
                                )),
                            ),
                    ),
            )
            .when(!plugin.description.is_empty(), |this| {
                this.child(
                    div()
                        .text_size(FontSize::SM)
                        .text_color(theme.text_secondary)
                        .line_height(LineHeight::SM)
                        .child(plugin.description.clone()),
                )
            })
            .when(!perms.is_empty(), |this| {
                this.child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(Spacing::XS)
                        .children(perms.into_iter().map(|badge| {
                            div()
                                .px(Spacing::XS)
                                .py(px(1.0))
                                .rounded(Radius::SM)
                                .bg(theme.bg_app)
                                .text_size(FontSize::CAPTION)
                                .text_color(theme.text_accent)
                                .child(badge)
                        })),
                )
            })
            .when(!summary_text.is_empty(), |this| {
                this.child(
                    div()
                        .text_size(FontSize::CAPTION)
                        .text_color(theme.text_muted)
                        .child(summary_text),
                )
            })
    }

    fn render_registry_section(
        &self,
        installed: &[InstalledPluginSummary],
        theme: &crate::theme::Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let refresh_btn = action_button(
            "plugins_registry_refresh_btn",
            cx.t(TextKey::SettingsPluginsRegistryRefresh).to_string(),
            false,
            matches!(self.registry_state, PluginRegistryUiState::Loading),
            theme,
            cx.listener(|this, _, _, cx| {
                this.refresh_plugin_registry(cx);
            }),
        );

        let registry_body = match &self.registry_state {
            PluginRegistryUiState::Idle => div().into_any_element(),
            PluginRegistryUiState::Loading => div()
                .flex()
                .flex_row()
                .items_center()
                .gap(Spacing::SM)
                .text_size(FontSize::SM)
                .text_color(theme.text_muted)
                .child(
                    Icon::new(IconName::RotateCw)
                        .size(IconSize::Small)
                        .color(theme.text_muted),
                )
                .child(cx.t(TextKey::CommonLoading).to_string())
                .into_any_element(),
            PluginRegistryUiState::Failed(msg) => div()
                .p(Spacing::MD)
                .rounded(Radius::MD)
                .border_1()
                .border_color(theme.text_danger.opacity(0.4))
                .bg(theme.bg_surface)
                .text_size(FontSize::SM)
                .text_color(theme.text_danger)
                .child(msg.clone())
                .into_any_element(),
            PluginRegistryUiState::Loaded(entries) if entries.is_empty() => div()
                .p(Spacing::MD)
                .rounded(Radius::MD)
                .bg(theme.bg_surface)
                .text_size(FontSize::SM)
                .text_color(theme.text_muted)
                .child(cx.t(TextKey::SettingsPluginsRegistryEmpty).to_string())
                .into_any_element(),
            PluginRegistryUiState::Loaded(entries) => {
                let rows: Vec<AnyElement> = entries
                    .iter()
                    .map(|entry| {
                        let installed_ver = installed
                            .iter()
                            .find(|p| p.id == entry.id)
                            .map(|p| p.version.as_str());
                        let is_installing = self
                            .installing_plugin_id
                            .as_ref()
                            .is_some_and(|(id, _)| id == &entry.id);
                        let btn_label = if is_installing {
                            let pct = self
                                .installing_plugin_id
                                .as_ref()
                                .and_then(|(_, f)| *f)
                                .map(|f| (f * 100.0).round() as u32)
                                .unwrap_or(0)
                                .to_string();
                            cx.tf(TextKey::SettingsPluginsInstalling, &[("percent", &pct)])
                        } else if let Some(ver) = installed_ver {
                            if ver == entry.version {
                                cx.t(TextKey::SettingsPluginsInstalled).to_string()
                            } else {
                                cx.t(TextKey::SettingsPluginsUpdate).to_string()
                            }
                        } else {
                            cx.t(TextKey::SettingsPluginsInstall).to_string()
                        };
                        let btn_disabled = is_installing
                            || self.installing_plugin_id.is_some()
                            || installed_ver == Some(entry.version.as_str());
                        let entry_clone = entry.clone();

                        div()
                            .w_full()
                            .p(Spacing::MD)
                            .rounded(Radius::MD)
                            .bg(theme.bg_surface)
                            .border_1()
                            .border_color(theme.border)
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(Spacing::MD)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(Spacing::XXS)
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap(Spacing::SM)
                                            .child(
                                                div()
                                                    .text_size(FontSize::BODY)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.text_primary)
                                                    .child(entry.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(FontSize::CAPTION)
                                                    .text_color(theme.text_muted)
                                                    .child(format!("v{}", entry.version)),
                                            ),
                                    )
                                    .when(!entry.description.is_empty(), |this| {
                                        this.child(
                                            div()
                                                .text_size(FontSize::SM)
                                                .text_color(theme.text_secondary)
                                                .child(entry.description.clone()),
                                        )
                                    }),
                            )
                            .child(action_button(
                                SharedString::from(format!("registry_install_{}", entry.id)),
                                btn_label,
                                installed_ver.is_none(),
                                btn_disabled,
                                theme,
                                cx.listener(move |this, _, _, cx| {
                                    this.install_registry_plugin(entry_clone.clone(), cx);
                                }),
                            ))
                            .into_any_element()
                    })
                    .collect();
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(Spacing::SM)
                    .children(rows)
                    .into_any_element()
            }
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(Spacing::SM)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(FontSize::BODY)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(cx.t(TextKey::SettingsPluginsRegistryHeading).to_string()),
                    )
                    .child(refresh_btn),
            )
            .child(registry_body)
    }

    pub(crate) fn toggle_plugin_enabled(&mut self, plugin_id: &str, cx: &mut Context<Self>) {
        let id = plugin_id.to_string();
        update_config(cx, move |cfg| {
            if let Some(pos) = cfg.plugins.disabled.iter().position(|d| d == &id) {
                cfg.plugins.disabled.remove(pos);
            } else {
                cfg.plugins.disabled.push(id);
            }
        });
        self.reload_plugins_silent(cx);
    }

    pub(crate) fn reload_plugins_silent(&mut self, cx: &mut Context<Self>) {
        if let Some(pm) = cx.try_global::<PluginManager>().cloned() {
            let cfg = cx.global::<AppConfig>().clone();
            pm.reload(&cfg);
            crate::app::sync_native_menus(cx);
            cx.refresh_windows();
        }
        cx.notify();
    }

    fn uninstall_installed_plugin(
        &mut self,
        plugin_id: &str,
        plugin_name: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = AppConfig::plugins_dir() else {
            return;
        };
        match installer::uninstall_plugin(plugin_id, &root) {
            Ok(()) => {
                let id_owned = plugin_id.to_string();
                update_config(cx, move |cfg| {
                    cfg.plugins.disabled.retain(|d| d != &id_owned);
                });
                self.reload_plugins_silent(cx);
                crate::notifications::info(
                    "plugins",
                    cx.tf(TextKey::ToastPluginUninstalled, &[("name", plugin_name)]),
                );
            }
            Err(err) => {
                let err_str = format!("{err:#}");
                crate::notifications::error(
                    "plugins",
                    cx.tf(
                        TextKey::ToastPluginInstallFailed,
                        &[("error", err_str.as_str())],
                    ),
                );
            }
        }
    }

    fn install_plugin_zip_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(plugins_root) = AppConfig::plugins_dir() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let Some(file) = rfd::AsyncFileDialog::new()
                .add_filter("Plugin Archive", &["zip"])
                .pick_file()
                .await
            else {
                return;
            };
            let zip_path = file.path().to_path_buf();
            let result = cx
                .background_executor()
                .spawn(async move { installer::install_plugin_from_zip(&zip_path, &plugins_root) })
                .await;

            cx.update(|cx| match result {
                Ok(spec) => {
                    let _ = this.update(cx, |this, cx| {
                        this.reload_plugins_silent(cx);
                    });
                    crate::notifications::info(
                        "plugins",
                        cx.tf(
                            TextKey::ToastPluginInstalled,
                            &[("name", spec.manifest.name.as_str())],
                        ),
                    );
                }
                Err(err) => {
                    let err_str = format!("{err:#}");
                    crate::notifications::error(
                        "plugins",
                        cx.tf(
                            TextKey::ToastPluginInstallFailed,
                            &[("error", err_str.as_str())],
                        ),
                    );
                }
            });
        })
        .detach();
    }

    fn refresh_plugin_registry(&mut self, cx: &mut Context<Self>) {
        self.registry_state = PluginRegistryUiState::Loading;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(
                    async move { registry::fetch_registry_sync(registry::OFFICIAL_REGISTRY_URL) },
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                this.registry_state = match res {
                    Ok(index) => PluginRegistryUiState::Loaded(index.plugins),
                    Err(err) => PluginRegistryUiState::Failed(format!("{err:#}")),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn install_registry_plugin(&mut self, entry: RegistryPluginEntry, cx: &mut Context<Self>) {
        let Some(plugins_root) = AppConfig::plugins_dir() else {
            return;
        };
        if self.installing_plugin_id.is_some() {
            return;
        }
        let id = entry.id.clone();
        self.installing_plugin_id = Some((id.clone(), Some(0.0)));
        cx.notify();

        let progress_slot = Arc::new(crate::sync::Mutex::new(Some(0.0f32)));
        let worker_progress = progress_slot.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Option<f32>>();

        let work = cx.background_executor().spawn(async move {
            installer::install_plugin_from_registry(&entry, &plugins_root, cancel, |prog| {
                let frac = prog
                    .total_bytes
                    .filter(|&t| t > 0)
                    .map(|t| (prog.downloaded_bytes as f32 / t as f32).clamp(0.0, 1.0));
                *worker_progress.lock() = frac;
                let _ = tx.unbounded_send(frac);
            })
        });

        let progress_task = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while let Some(frac) = rx.next().await {
                let alive = this
                    .update(cx, |this, cx| {
                        if let Some((_, cur)) = &mut this.installing_plugin_id {
                            *cur = frac;
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });

        cx.spawn(async move |this, cx| {
            let result = work.await;
            drop(progress_task);
            cx.update(|cx| {
                let _ = this.update(cx, |this, cx| {
                    this.installing_plugin_id = None;
                    if result.is_ok() {
                        this.reload_plugins_silent(cx);
                    }
                    cx.notify();
                });
                match result {
                    Ok(spec) => {
                        crate::notifications::info(
                            "plugins",
                            cx.tf(
                                TextKey::ToastPluginInstalled,
                                &[("name", spec.manifest.name.as_str())],
                            ),
                        );
                    }
                    Err(err) => {
                        let err_str = format!("{err:#}");
                        crate::notifications::error(
                            "plugins",
                            cx.tf(
                                TextKey::ToastPluginInstallFailed,
                                &[("error", err_str.as_str())],
                            ),
                        );
                    }
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use core::prelude::v1::test;
    use gpui::{Modifiers, TestAppContext};

    use super::*;
    use crate::app::settings::SettingsCategory;

    #[gpui::test]
    fn test_plugins_panel_hides_sections_when_disabled(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let cfg = AppConfig::default();
            assert!(cfg.plugins.enabled);
            cx.set_global(ThemeManager::from_config(&cfg));
            cx.set_global(cfg);
        });

        let (_settings, cx) = cx.add_window_view(|window, cx| {
            window.activate_window();
            let mut s = SettingsWindow::new(cx);
            s.set_category(SettingsCategory::Plugins, cx);
            s
        });
        cx.run_until_parked();

        assert!(cx.debug_bounds("plugins_reload_btn").is_some());
        assert!(cx.debug_bounds("plugins_install_zip_btn").is_some());
        assert!(cx.debug_bounds("plugins_open_folder_btn").is_some());
        assert!(cx.debug_bounds("plugins_registry_refresh_btn").is_some());
        assert!(cx.debug_bounds("plugin_reg_official").is_none());
        assert!(cx.debug_bounds("plugin_reg_custom").is_none());
        assert!(cx.debug_bounds("plugin_reg_offline").is_none());

        let switch_pos = cx.debug_bounds("toggle_plugins_enabled").unwrap().center();
        cx.simulate_click(switch_pos, Modifiers::default());
        cx.run_until_parked();

        assert!(!cx.read(|cx| cx.global::<AppConfig>().plugins.enabled));
        assert!(cx.debug_bounds("plugins_reload_btn").is_none());
        assert!(cx.debug_bounds("plugins_install_zip_btn").is_none());
        assert!(cx.debug_bounds("plugins_open_folder_btn").is_none());
        assert!(cx.debug_bounds("plugins_registry_refresh_btn").is_none());

        // Toggling back on restores the sections below.
        cx.simulate_click(switch_pos, Modifiers::default());
        cx.run_until_parked();

        assert!(cx.read(|cx| cx.global::<AppConfig>().plugins.enabled));
        assert!(cx.debug_bounds("plugins_reload_btn").is_some());
        assert!(cx.debug_bounds("plugins_install_zip_btn").is_some());
        assert!(cx.debug_bounds("plugins_open_folder_btn").is_some());
        assert!(cx.debug_bounds("plugins_registry_refresh_btn").is_some());
    }
}
