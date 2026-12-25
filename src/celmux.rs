// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! The Celmux plugin API client.
//!
//! The plugin reaches Celmux on loopback over plaintext with the token Celmux
//! minted at install time. There is no login and no TLS between two processes on
//! the same host.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Reading an eUICC inventory can take longer than an ordinary status call.
const DEVICE_CARD_TIMEOUT: Duration = Duration::from_secs(80);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Line {
    pub line_id: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub device_name: String,
    #[serde(default)]
    pub iccid: String,
    #[serde(default)]
    pub profile_name: String,
    #[serde(default)]
    pub operator_name: String,
    #[serde(default)]
    pub local_phone: String,
    #[serde(default)]
    pub voice_route: String,
    #[serde(default)]
    pub voice_route_reason: String,
    #[serde(default)]
    pub sms_route: String,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub n_standby: bool,
}

#[derive(Debug)]
pub enum Error {
    Transport(String),
    Status { status: u16, message: String },
    Decode(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport(reason) => write!(formatter, "无法连接 Celmux: {reason}"),
            Self::Status { status, message } => {
                if message.is_empty() {
                    write!(formatter, "Celmux 返回 HTTP {status}")
                } else {
                    write!(formatter, "Celmux 返回 HTTP {status}: {message}")
                }
            }
            Self::Decode(reason) => write!(formatter, "无法解析 Celmux 响应: {reason}"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Client {
    base: String,
    token: String,
    plugin_id: String,
}

impl Client {
    pub fn new(base: String, token: String, plugin_id: String) -> Self {
        Self {
            base: base.trim_end_matches('/').to_owned(),
            token,
            plugin_id,
        }
    }

    fn request(&self, method: &str, action: &str, body: Option<Value>) -> Result<Value, Error> {
        self.request_with_timeout(method, action, body, REQUEST_TIMEOUT)
    }

    fn request_with_timeout(
        &self,
        method: &str,
        action: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, Error> {
        let url = format!("{}/api/plugin-api/{}/{}", self.base, self.plugin_id, action);
        let parsed = split_url(&url)?;
        let payload = body
            .map(|value| value.to_string().into_bytes())
            .unwrap_or_default();
        let head = format!(
            "{method} {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n",
            parsed.target,
            parsed.host,
            self.token,
            payload.len()
        );
        let mut stream = TcpStream::connect((parsed.host.as_str(), parsed.port))
            .map_err(|error| Error::Transport(error.to_string()))?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        stream
            .write_all(head.as_bytes())
            .and_then(|()| stream.write_all(&payload))
            .map_err(|error| Error::Transport(error.to_string()))?;
        let _ = stream.flush();
        let mut raw = Vec::new();
        stream
            .read_to_end(&mut raw)
            .map_err(|error| Error::Transport(error.to_string()))?;
        let (status, body) = parse_response(&raw)?;
        let value = if body.iter().all(u8::is_ascii_whitespace) {
            json!({})
        } else {
            serde_json::from_slice(&body).map_err(|error| Error::Decode(error.to_string()))?
        };
        if !(200..300).contains(&status) {
            let message = value
                .get("message")
                .or_else(|| value.get("error"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_default();
            return Err(Error::Status { status, message });
        }
        Ok(value)
    }

    pub fn lines(&self) -> Result<Vec<Line>, Error> {
        let value = self.request("GET", "lines", None)?;
        let lines = value.get("lines").cloned().unwrap_or_else(|| json!([]));
        serde_json::from_value(lines).map_err(|error| Error::Decode(error.to_string()))
    }

    pub fn devices(&self) -> Result<Vec<Value>, Error> {
        let value = self.request("GET", "devices", None)?;
        Ok(value
            .get("devices")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    pub fn device_card(&self, device_id: &str) -> Result<Value, Error> {
        self.request_with_timeout(
            "POST",
            "device-card",
            Some(json!({"device_id": device_id})),
            DEVICE_CARD_TIMEOUT,
        )
    }

    pub fn set_config(&self, values: &BTreeMap<String, String>) -> Result<Value, Error> {
        self.request("PUT", "config", Some(json!({"values": values})))
    }

    pub fn sms(&self, line_id: &str, number: &str, content: &str) -> Result<Value, Error> {
        self.request(
            "POST",
            "sms",
            Some(json!({"line_id": line_id, "number": number, "content": content})),
        )
    }

    pub fn dial(
        &self,
        line_id: &str,
        number: &str,
        local_audio: bool,
        hold_seconds: u64,
    ) -> Result<Value, Error> {
        self.request(
            "POST",
            "dial",
            Some(json!({
                "line_id": line_id,
                "number": number,
                "local_audio": local_audio,
                "hold_seconds": hold_seconds,
            })),
        )
    }

    pub fn hangup(&self, call_id: &str) -> Result<Value, Error> {
        self.request("POST", "hangup", Some(json!({"call_id": call_id})))
    }

    pub fn notify(&self, message: &str) -> Result<Value, Error> {
        self.request("POST", "notify", Some(json!({"message": message})))
    }

    pub fn restart(&self) -> Result<Value, Error> {
        self.request("POST", "restart", Some(json!({})))
    }

    pub fn vowifi_reconnect(&self, device_id: &str) -> Result<Value, Error> {
        self.request(
            "POST",
            "vowifi-reconnect",
            Some(json!({"device_id": device_id})),
        )
    }

    pub fn volte_reconnect(&self, device_id: &str) -> Result<Value, Error> {
        self.request(
            "POST",
            "volte-reconnect",
            Some(json!({"device_id": device_id})),
        )
    }

    pub fn device_policy(
        &self,
        device_id: &str,
        network_enabled: bool,
        vowifi_enabled: bool,
        airplane_enabled: bool,
        ims_mode: &str,
    ) -> Result<Value, Error> {
        self.request(
            "POST",
            "device-policy",
            Some(json!({
                "device_id": device_id,
                "network_enabled": network_enabled,
                "vowifi_enabled": vowifi_enabled,
                "airplane_enabled": airplane_enabled,
                "ims_mode": ims_mode,
            })),
        )
    }

    pub fn esim_switch(&self, device_id: &str, iccid: &str) -> Result<Value, Error> {
        self.request(
            "POST",
            "esim-switch",
            Some(json!({"device_id": device_id, "iccid": iccid})),
        )
    }

    pub fn n_standby_mode(&self, device_id: &str, enabled: bool) -> Result<Value, Error> {
        self.request(
            "POST",
            "n-standby-mode",
            Some(json!({"device_id": device_id, "enabled": enabled})),
        )
    }

    pub fn n_standby_stop(&self, device_id: &str) -> Result<Value, Error> {
        self.request(
            "POST",
            "n-standby-stop",
            Some(json!({"device_id": device_id})),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    host: String,
    port: u16,
    target: String,
}

fn split_url(url: &str) -> Result<ParsedUrl, Error> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| Error::Decode("Celmux 地址必须使用 http://".to_owned()))?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, "/".to_owned()),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (
            host.to_owned(),
            port.parse::<u16>()
                .map_err(|_| Error::Decode("Celmux 地址端口无效".to_owned()))?,
        ),
        None => (authority.to_owned(), 80),
    };
    if host.is_empty() {
        return Err(Error::Decode("Celmux 地址缺少主机".to_owned()));
    }
    Ok(ParsedUrl {
        host,
        port,
        target: path,
    })
}

fn parse_response(raw: &[u8]) -> Result<(u16, Vec<u8>), Error> {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| Error::Decode("响应没有头部结束标记".to_owned()))?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| Error::Decode("响应没有状态码".to_owned()))?;
    let body = &raw[split + 4..];
    let chunked = head.lines().skip(1).any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("transfer-encoding")
                && value.to_ascii_lowercase().contains("chunked")
        })
    });
    let body = if chunked {
        decode_chunked(body)?
    } else {
        body.to_vec()
    };
    Ok((status, body))
}

fn decode_chunked(raw: &[u8]) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut rest = raw;
    loop {
        let Some(line_end) = rest.windows(2).position(|window| window == b"\r\n") else {
            return Err(Error::Decode("分块响应不完整".to_owned()));
        };
        let line = String::from_utf8_lossy(&rest[..line_end]);
        let size_text = line.trim().split(';').next().unwrap_or("").trim();
        if size_text.is_empty() {
            rest = &rest[line_end + 2..];
            continue;
        }
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| Error::Decode(format!("分块长度无效: {size_text}")))?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        if rest.len() < size + 2 {
            return Err(Error::Decode("分块正文不完整".to_owned()));
        }
        out.extend_from_slice(&rest[..size]);
        rest = &rest[size + 2..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_splits_into_host_port_and_target() {
        let parsed = split_url("http://127.0.0.1:7575/api/plugin-api/autotasks/lines").unwrap();
        assert_eq!(parsed.host, "127.0.0.1");
        assert_eq!(parsed.port, 7575);
        assert_eq!(parsed.target, "/api/plugin-api/autotasks/lines");
        assert!(split_url("https://127.0.0.1/").is_err());
    }

    #[test]
    fn a_chunked_response_is_decoded() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{\"ok\"\r\n6\r\n:true}\r\n0\r\n\r\n";
        let (status, body) = parse_response(raw).unwrap();
        assert_eq!(status, 200);
        assert_eq!(String::from_utf8(body).unwrap(), "{\"ok\":true}");
    }

    #[test]
    fn a_plain_response_keeps_its_body() {
        let raw = b"HTTP/1.1 202 Accepted\r\nContent-Length: 8\r\n\r\n{\"ok\":1}";
        let (status, body) = parse_response(raw).unwrap();
        assert_eq!(status, 202);
        assert_eq!(String::from_utf8(body).unwrap(), "{\"ok\":1}");
    }
}
