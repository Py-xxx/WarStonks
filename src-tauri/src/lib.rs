mod alecaframe;
mod alecaframe_trades;
mod arcane_packs;
mod arcane_prices;
mod arcane_vosfor;
mod commands;
mod data_transfer;
mod ducats;
mod ee_log;
mod ee_log_shadow;
mod error_log;
// The item catalog. Identity is the WFM item id (`item_key`), never a positional rowid, which
// was the root cause of a class of "price shown under the wrong item" bugs in the predecessor
// of this module. See the module doc comment for the full design rationale.
mod event_history;
mod hourly_history;
mod hourly_trade_history;
mod inventory_overlay;
mod item_catalog_v2;
mod listing_close;
mod local_sources;
mod maintenance;
mod market_observatory;
// Migration logic for Market Observatory's item_id -> item_key rename, wired into
// `open_market_observatory_database` (see market_observatory.rs).
mod market_observatory_migration;
mod opportunities;
pub mod perf_log;
mod order_flow;
mod price_book;
mod price_history;
mod recommended_prices;
mod sale_price;
mod smart_manage;
mod stats_history;
mod settings;
mod trades;
mod wfm_scheduler;
mod wfm_queue_log;
mod worldstate_cache;

/// Opts the whole process out of Windows 11 Efficiency Mode (EcoQoS). Windows moves backgrounded
/// apps onto efficiency cores and throttles their execution speed, which starves the WFM
/// scheduler / websocket / scanner threads and contributes to the frozen-on-refocus state after
/// long background stints. `StateMask = 0` with the execution-speed bit in `ControlMask` means
/// "never apply speed throttling to this process".
#[cfg(target_os = "windows")]
fn opt_out_of_windows_efficiency_mode() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, ProcessPowerThrottling, SetProcessInformation,
        PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        PROCESS_POWER_THROTTLING_STATE,
    };

    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    // Best-effort: failure just means Windows keeps its default throttling behavior.
    unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            std::ptr::from_ref(&state).cast(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "windows")]
    opt_out_of_windows_efficiency_mode();

    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            #[cfg(desktop)]
            app.handle()
                .plugin(tauri_plugin_updater::Builder::new().build())?;
            wfm_queue_log::initialize_wfm_queue_log_best_effort(&app.handle());
            // Prime the underpriced-listings radar from the last cached scan so it has coverage
            // immediately. Off the main thread — it does a catalog read + map build.
            let radar_app = app.handle().clone();
            std::thread::spawn(move || {
                market_observatory::prime_recommended_prices_on_startup(&radar_app);
            });
            // Keep the owned-set-part index fresh AND the opportunity board cache warm (both
            // independent of the Opportunities tab). The firehose reads the index to flag parts
            // that complete a set the user is close to; the warm board cache makes the tab paint
            // instantly on open. Both are cache-only (no WFM calls).
            let index_app = app.handle().clone();
            std::thread::spawn(move || loop {
                // Pull owned parts from AlecaFrame *first*, so the index and the board are both
                // computed from the current inventory. This used to happen only when the user
                // opened the Set Completion planner, which left the board recomputing against
                // whatever was last written — usually a stale manual import. Skips its write
                // when AlecaFrame's snapshot hasn't advanced, so the common case costs nothing.
                // Logged rather than discarded: a failure here is invisible in the UI — the
                // planner just keeps showing older data — so a swallowed error is the
                // difference between a five-minute diagnosis and a silent wrong number.
                if let Err(error) =
                    market_observatory::sync_owned_items_from_alecaframe_if_changed(&index_app)
                {
                    error_log::log_feature_error_best_effort(
                        &index_app,
                        "inventory",
                        "alecaframe-owned-sync",
                        "failed to refresh owned set components from AlecaFrame",
                        &error,
                    );
                }
                let _ = opportunities::refresh_owned_set_index(&index_app);
                let _ = opportunities::compute_opportunities(&index_app);
                std::thread::sleep(std::time::Duration::from_secs(60));
            });
            // Pull newly published daily price history in the background, then rebuild the price
            // book if anything landed. Deliberately *after* startup rather than part of it: the
            // loading screen already waits on the catalogue build, and a user whose network is
            // down should get an app with slightly older prices, not a slower launch.
            //
            // The first pass is delayed so it does not compete with the catalogue build for disk
            // and CPU on a cold start. After that it re-checks every six hours — the publisher
            // updates once a day around 03:00 UTC, so this picks a new day up within six hours
            // of it appearing, and every check that finds nothing is a zero-byte 304.
            let history_app = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(45));
                loop {
                    market_observatory::refresh_price_history_and_book(&history_app);
                    std::thread::sleep(std::time::Duration::from_secs(6 * 60 * 60));
                }
            });
            // Start the single persistent Warframe.Market websocket: it holds presence when
            // signed in (surviving re-auth) and the newOrders subscription when there are
            // tracked items. Idles with no connection until either is true.
            trades::start_ws_manager(app.handle().clone());
            // The item catalog build is NOT started here — it runs as a blocking step of the
            // startup sequence (see `commands::run_initialize_app_catalog`), keeping the loading
            // screen up until it lands, not in the background underneath a usable app.
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_app_shell_info,
            commands::get_app_version,
            commands::get_radar_stats,
            opportunities::get_opportunities,
            opportunities::get_cached_opportunities,
            commands::get_wfm_scheduler_snapshot,
            commands::open_external_url,
            commands::initialize_app_catalog,
            item_catalog_v2::lookup_item_v2,
            item_catalog_v2::get_never_override_icon_slugs,
            item_catalog_v2::get_part_ducats,
            commands::get_wfm_autocomplete_items,
            commands::get_language_pack_status,
            commands::populate_language_item_names,
            commands::export_language_pack,
            commands::import_language_pack,
            commands::set_worldstate_language,
            commands::set_app_language,
            commands::get_relic_tier_icons,
            commands::get_wfm_top_sell_orders,
            market_observatory::get_wfm_item_orders,
            market_observatory::ensure_market_tracking,
            market_observatory::stop_market_tracking,
            market_observatory::refresh_market_tracking,
            market_observatory::get_item_variants_for_market,
            market_observatory::get_item_detail_summary,
            event_history::get_item_event_history,
            market_observatory::get_item_analytics,
            market_observatory::get_item_analytics_cached,
            market_observatory::get_item_analysis,
            market_observatory::get_item_analysis_cached,
            market_observatory::grade_recommendation_outcomes,
            market_observatory::get_backtest_summary,
            market_observatory::get_arbitrage_scanner,
            market_observatory::get_arbitrage_scanner_state,
            market_observatory::get_set_completion_catalog,
            ducats::get_ducat_board,
            arcane_packs::get_arcane_packs,
            arcane_prices::get_arcane_prices,
            market_observatory::get_set_completion_owned_items,
            market_observatory::set_set_completion_owned_item_quantity,
            market_observatory::apply_set_completion_screenshot_import_rows,
            market_observatory::get_price_book,
            market_observatory::get_price_history_status,
            market_observatory::refresh_price_history,
            market_observatory::get_owned_relic_inventory_cache,
            market_observatory::refresh_owned_relic_inventory,
            market_observatory::start_arbitrage_scanner,
            market_observatory::stop_arbitrage_scanner,
            trades::get_wfm_trade_session_state,
            trades::sign_in_wfm_trade_account,
            trades::try_auto_sign_in_wfm_trade_account,
            trades::sign_out_wfm_trade_account,
            trades::set_wfm_trade_status,
            trades::set_watchlist_targets,
            trades::set_wfm_orders_visibility,
            trades::get_wfm_trade_overview,
            trades::get_cached_wfm_profile_trade_log,
            trades::get_portfolio_inventory_value,
            trades::get_set_completion_owned_item_prices,
            trades::import_wfm_trade_log,
            alecaframe_trades::import_alecaframe_trade_log,
            trades::get_portfolio_pnl_summary,
            trades::set_wfm_trade_log_keep_item,
            trades::update_trade_group_allocations,
            trades::ensure_trade_set_map,
            trades::get_wfm_item_subtypes,
            trades::create_wfm_sell_order,
            trades::create_wfm_buy_order,
            trades::update_wfm_sell_order,
            trades::update_wfm_buy_order,
            trades::add_wfm_order_quantity,
            trades::close_wfm_sell_order,
            trades::close_wfm_buy_order,
            listing_close::settle_listing_for_manual_trade,
            trades::delete_wfm_sell_order,
            trades::delete_wfm_buy_order,
            trades::get_trade_sell_order_market_low,
            trades::get_trade_sell_order_health,
            trades::get_trade_buy_order_health,
            trades::set_smart_manage_for_listing,
            trades::set_smart_manage_overrides,
            trades::get_smart_manage_states,
            trades::get_smart_manage_log,
            trades::get_smart_manage_impact,
            trades::clear_smart_manage_failures,
            trades::verify_market_listing,
            commands::get_worldstate_events,
            commands::get_worldstate_alerts,
            commands::get_worldstate_sortie,
            commands::get_worldstate_arbitration,
            commands::get_worldstate_archon_hunt,
            commands::get_worldstate_fissures,
            commands::get_worldstate_market_news,
            commands::get_worldstate_invasions,
            commands::get_worldstate_syndicate_missions,
            commands::get_worldstate_void_trader,
            commands::scan_item_exit_prices,
            data_transfer::export_user_data,
            data_transfer::export_market_data,
            data_transfer::peek_baddie_file,
            data_transfer::import_user_data,
            data_transfer::import_market_data,
            commands::get_worldstate_cycles,
            commands::get_worldstate_steel_path,
            commands::get_worldstate_nightwave,
            commands::get_worldstate_vault_trader,
            worldstate_cache::get_worldstate_cache,
            worldstate_cache::save_worldstate_cache_entry,
            settings::get_app_settings,
            local_sources::probe_local_sources,
            ee_log::poll_ee_log_events,
            ee_log_shadow::record_ee_log_trades,
            ee_log_shadow::record_ee_log_trades_to_log,
            alecaframe::read_alecaframe_inventory,
            alecaframe::refresh_wallet_from_appdata,
            market_observatory::sync_owned_items_from_alecaframe,
            market_observatory::get_set_planner_stamp,
            settings::save_alecaframe_settings,
            settings::save_discord_webhook_settings,
            settings::save_smart_manage_settings,
            settings::send_watchlist_found_discord_notification,
            settings::send_underpriced_listing_discord_notification,
            settings::send_listing_health_discord_notification,
            settings::send_scanner_stale_discord_notification,
            settings::send_private_message_discord_notification,
            settings::send_app_update_discord_notification,
            settings::get_currency_balances,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
