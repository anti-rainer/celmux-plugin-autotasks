// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! Environment this process is launched with.
//!
//! Celmux hands a plugin its own settings as `CELMUX_PLUGIN_<KEY>` and the
//! plugin token as `CELMUX_PLUGIN_CELMUX_TOKEN`. The settings page edits the
//! values in memory and writes them back through the plugin API; the launch
//! environment is what a later restart reads.

pub const DEFAULT_PORT: u16 = 43771;
pub const DEFAULT_PREPARE_TIMEOUT_SECONDS: u64 = 120;
pub const MIN_PREPARE_TIMEOUT_SECONDS: u64 = 5;
pub const MAX_PREPARE_TIMEOUT_SECONDS: u64 = 900;

#[derive(Clone, Debug)]
pub struct Config {
    pub port: u16,
    pub prepare_timeout_seconds: u64,
    pub celmux_url: String,
    pub celmux_token: String,
    pub plugin_id: String,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let port = match env_value("CELMUX_PLUGIN_PORT") {
            Some(value) => value
                .parse::<u16>()
                .ok()
                .filter(|port| *port > 0)
                .ok_or_else(|| format!("CELMUX_PLUGIN_PORT 无效: {value}"))?,
            None => DEFAULT_PORT,
        };
        let prepare_timeout_seconds = match env_value("CELMUX_PLUGIN_PREPARE_TIMEOUT_SECONDS") {
            Some(value) => parse_prepare_timeout(&value)?,
            None => DEFAULT_PREPARE_TIMEOUT_SECONDS,
        };
        let celmux_url = env_value("CELMUX_PLUGIN_CELMUX_URL")
            .unwrap_or_else(|| "http://127.0.0.1:7575".to_owned());
        let celmux_token = env_value("CELMUX_PLUGIN_CELMUX_TOKEN")
            .ok_or_else(|| "缺少 CELMUX_PLUGIN_CELMUX_TOKEN".to_owned())?;
        let plugin_id = env_value("CELMUX_PLUGIN_ID").unwrap_or_else(|| "autotasks".to_owned());
        Ok(Self {
            port,
            prepare_timeout_seconds,
            celmux_url,
            celmux_token,
            plugin_id,
        })
    }
}

pub fn parse_prepare_timeout(value: &str) -> Result<u64, String> {
    let seconds = value
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("线路准备超时不是有效秒数: {value}"))?;
    if !(MIN_PREPARE_TIMEOUT_SECONDS..=MAX_PREPARE_TIMEOUT_SECONDS).contains(&seconds) {
        return Err(format!(
            "线路准备超时必须在 {MIN_PREPARE_TIMEOUT_SECONDS}-{MAX_PREPARE_TIMEOUT_SECONDS} 秒之间"
        ));
    }
    Ok(seconds)
}

fn env_value(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_timeout_is_bounded() {
        assert_eq!(parse_prepare_timeout(" 90 ").unwrap(), 90);
        assert!(parse_prepare_timeout("0").is_err());
        assert!(parse_prepare_timeout("901").is_err());
        assert!(parse_prepare_timeout("abc").is_err());
    }
}
