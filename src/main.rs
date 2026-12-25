// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! Celmux autotasks plugin: cron-scheduled tasks and eSIM records.

mod api;
mod app;
mod celmux;
mod config;
mod engine;
mod http;
mod logging;
mod schedule;
mod store;

use std::sync::Arc;

fn main() {
    logging::init();
    let config = match config::Config::from_env() {
        Ok(config) => config,
        Err(error) => {
            logging::error(format!("无法启动: {error}"));
            std::process::exit(2);
        }
    };
    let directory = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let client = Arc::new(celmux::Client::new(
        config.celmux_url.clone(),
        config.celmux_token.clone(),
        config.plugin_id.clone(),
    ));
    let app = Arc::new(app::App::new(config.clone(), client, &directory));
    engine::start_scheduler(Arc::clone(&app));
    let listener = match std::net::TcpListener::bind(("127.0.0.1", config.port)) {
        Ok(listener) => listener,
        Err(error) => {
            logging::error(format!("无法监听设置接口端口 {}: {error}", config.port));
            std::process::exit(3);
        }
    };
    logging::info(format!(
        "celmux-plugin-autotasks {} 设置接口 http://127.0.0.1:{}",
        env!("CARGO_PKG_VERSION"),
        config.port
    ));
    let handler = {
        let app = Arc::clone(&app);
        Arc::new(move |request: http::Request| api::handle(&app, request))
            as Arc<dyn Fn(http::Request) -> http::Response + Send + Sync>
    };
    http::serve(listener, handler);
}
