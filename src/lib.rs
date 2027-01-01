//! Project Eden – soukromý TSTO server v Rustu.
//!
//! Původně GameServer-Reborn-Rust, vlastní verze projektu
//! [StormFusions/GameServer-Reborn](https://github.com/StormFusions/GameServer-Reborn)
//! (GPL-3.0) bez Node.js.
//!
//! Fáze 1 · Jádro: vstupní bod serveru, konfigurace, databáze uživatelů,
//! protobuf zprávy, logování a sessions.
//! Fáze 2 · Herní API: land, přátelé, pozvánky, měna, eventy, admin,
//! gameplay config, uživatelé, director/user platform, telemetrie.
//! Fáze 3 · Auth a proxy: connect/token, probe, identity proxy,
//! návštěvy přátel.
//! Fáze 4 · Dashboardy: admin dashboard, user dashboard a
//! dashboard API (askama šablony).
//! Fáze 5 · Provoz: zálohy, cache souborů/DLC, e-maily,
//! metriky a logování do `latest.log`.

#![forbid(unsafe_code)]

pub mod admin_auth;
pub mod app;
pub mod avatar;
pub mod backup;
pub mod backup_remote;
pub mod cli;
pub mod client_disconnect;
pub mod commands;
pub mod config;
pub mod crash;
pub mod currency_editor;
pub mod currency_names;
pub mod currency_store;
pub mod dashboard_guard;
pub mod db;
pub mod db_admin;
pub mod db_cli;
pub mod diagnostics;
pub mod discord_presence;
pub mod dlc_check;
pub mod dlc_cli;
pub mod dlc_pipeline;
pub mod dlc_tools;
pub mod email;
pub mod event_catalog;
pub mod event_restore;
pub mod event_schedule;
pub mod file_cache;
pub mod firewall;
pub mod friend_events;
pub mod friend_visits;
pub mod game_browser;
pub mod game_data;
pub mod game_names;
pub mod importer;
pub mod integrity;
pub mod land_wire;
pub mod legal;
pub mod logging;
pub mod mayhem_id;
pub mod metrics;
pub mod mods;
pub mod proto;
pub mod rate_limit;
pub mod request_queues;
pub mod rewards;
pub mod routes;
pub mod session;
pub mod sprite_catalog;
pub mod sprite_names;
pub mod stats;
pub mod title_screen_mod;
pub mod tls;
pub mod town_analysis;
pub mod town_backup;
pub mod town_cache;
pub mod town_cli;
pub mod town_editor;
pub mod town_history;
pub mod town_safety;
pub mod town_store;
pub mod town_viewer;
pub mod town_viewer_dlc;
pub mod town_viewer_guard;
pub mod tsto;
pub mod tutorial_softlock;
pub mod updater;
pub mod verification;
