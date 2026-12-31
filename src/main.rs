#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(dead_code)]
use gpui::App;
use inviscid::app;
use inviscid::assets::Assets;
use inviscid::config::AppConfig;
use inviscid::http::UreqClient;
use inviscid::i18n::LocaleManager;
use inviscid::theme::ThemeManager;
use inviscid::updater::UpdateManager;
use std::sync::Arc;
use std::time::Duration;

fn main() {
    let mut initial_cli_paths = app::open_urls::collect_cli_paths(std::env::args());
    let (single_instance_guard, mut single_instance_rx) =
        match app::single_instance::acquire_or_forward(&initial_cli_paths) {
            app::single_instance::SingleInstanceOutcome::Forwarded => return,
            app::single_instance::SingleInstanceOutcome::Primary(guard, rx) => (guard, rx),
        };
    let (open_urls_tx, open_urls_rx) = futures::channel::mpsc::unbounded::<Vec<String>>();

    let application = gpui_platform::application().with_assets(Assets);
    application.on_open_urls(move |urls| {
        let _ = open_urls_tx.unbounded_send(urls);
    });
    application.on_reopen(|cx| {
        app::open_urls::handle_reopen(cx);
    });

    application.run(move |cx: &mut App| {
        cx.set_global(single_instance_guard);
        cx.set_http_client(Arc::new(UreqClient::new()));

        // Load embedded fonts into text system
        if let Err(e) = Assets.load_fonts(cx) {
            inviscid::notifications::warn("app", format!("Failed to load embedded fonts: {e}"));
        }

        // Initialize process-level Globals
        let config = AppConfig::load();
        inviscid::syntax::set_global_grammar_base_url(config.effective_grammar_base_url());
        let theme_manager = ThemeManager::from_config(&config);
        cx.set_global(theme_manager);
        let locale_manager = LocaleManager::from_config(&config);
        inviscid::i18n::set_global_locale(cx, locale_manager);

        // Bind default and configured keybindings
        app::actions::apply_configured_keys(&config, cx);
        let plugin_manager = inviscid::plugins::PluginManager::from_config(&config);
        inviscid::plugins::set_global_plugin_manager(Some(plugin_manager.clone()));
        cx.set_global(plugin_manager);
        cx.set_global(config);
        app::actions::register_global_actions(cx);
        app::sync_native_menus(cx);
        cx.set_global(UpdateManager::new(AppConfig::updates_cache_dir()));
        app::commands::start_update_event_pump(cx);
        app::commands::schedule_startup_update_check(cx);

        cx.on_window_closed(|cx, _window_id| {
            if let Some(config) = cx.try_global::<AppConfig>() {
                config.save_session();
            }
            if cx.active_window().is_none() {
                app::sync_native_menus_with_window_state(Default::default(), cx);
            }
        })
        .detach();

        cx.on_app_quit(|cx| {
            inviscid::app::lifecycle::persist_all_windows_state_sync(cx);
            inviscid::app::single_instance::release(cx);
            async {}
        })
        .detach();

        while let Ok(payload) = single_instance_rx.try_recv() {
            initial_cli_paths.extend(app::open_urls::parse_open_urls(payload.paths));
        }

        let startup_grace = cfg!(target_os = "macos").then_some(Duration::from_millis(50));
        app::open_urls::start_external_open_pipeline(
            initial_cli_paths,
            open_urls_rx,
            startup_grace,
            cx,
        );
        app::open_urls::start_single_instance_loop(single_instance_rx, cx);
    });
}
