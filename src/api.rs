// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! The plugin's own HTTP surface: its page, tasks, eSIM records and settings.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::Local;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::App;
use crate::config::parse_prepare_timeout;
use crate::cron::Cron;
use crate::engine::spawn_task;
use crate::http::{Request, Response};
use crate::store::{EsimRecord, MASKED_SECRET, Task, new_id, validate_esim, validate_task};

pub fn handle(app: &Arc<App>, request: Request) -> Response {
    if request.method == "GET"
        && matches!(
            request.path.as_str(),
            "/" | "/index.html" | "/ui/index.html"
        )
    {
        return match std::fs::read("ui/index.html") {
            Ok(bytes) => Response::html(bytes),
            Err(error) => Response::error(404, format!("页面文件不可用: {error}")),
        };
    }
    let segments: Vec<&str> = request
        .path
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let result = match (request.method.as_str(), segments.as_slice()) {
        ("GET", ["api", "status"]) => Ok(status_response(app)),
        ("GET", ["api", "info"]) => Ok(info_response(app)),
        ("GET", ["api", "catalog"]) => Ok(catalog_response(app)),
        ("GET", ["api", "logs"]) => Ok(logs_response(&request)),
        ("GET", ["api", "config"]) => Ok(config_get_response(app)),
        ("POST", ["api", "config"]) => config_set_response(app, &request),
        ("GET", ["api", "tasks"]) => Ok(tasks_response(app)),
        ("POST", ["api", "tasks"]) => create_task_response(app, &request),
        ("PUT", ["api", "tasks", id]) => update_task_response(app, id, &request),
        ("DELETE", ["api", "tasks", id]) => delete_task_response(app, id),
        ("POST", ["api", "tasks", id, "run"]) => run_task_response(app, id),
        ("POST", ["api", "tasks", id, "toggle"]) => toggle_task_response(app, id),
        ("GET", ["api", "esims"]) => Ok(esims_response(app)),
        ("POST", ["api", "esims"]) => create_esim_response(app, &request),
        ("PUT", ["api", "esims", id]) => update_esim_response(app, id, &request),
        ("DELETE", ["api", "esims", id]) => delete_esim_response(app, id),
        (_, _) => Err(Response::error(404, "接口不存在")),
    };
    result.unwrap_or_else(|response| response)
}

fn status_response(app: &Arc<App>) -> Response {
    let now = Local::now();
    let today = now.date_naive();
    let settings = app.settings();
    let tasks = app.tasks_snapshot();
    let esims = app.esims_snapshot();
    let running = tasks.iter().filter(|task| app.is_running(&task.id)).count();
    let enabled = tasks.iter().filter(|task| task.enabled).count();
    let mut upcoming: Vec<(String, Value)> = tasks
        .iter()
        .filter(|task| task.enabled)
        .filter_map(|task| {
            let cron = Cron::parse(&task.cron).ok()?;
            let next = cron.next_after(now)?;
            Some((
                next.format("%Y-%m-%d %H:%M:%S").to_string(),
                json!({
                    "id": task.id,
                    "name": task.name,
                    "action": task.action,
                    "next_run": next.format("%Y-%m-%d %H:%M:%S").to_string(),
                }),
            ))
        })
        .collect();
    upcoming.sort_by(|left, right| left.0.cmp(&right.0));
    let next: Vec<Value> = upcoming
        .into_iter()
        .take(5)
        .map(|(_, value)| value)
        .collect();
    let expiring = esims
        .iter()
        .filter(|esim| {
            esim.remind_enabled
                && esim
                    .days_left(today)
                    .is_some_and(|days| (0..=i64::from(esim.remind_days_before)).contains(&days))
        })
        .count();
    let expired = esims
        .iter()
        .filter(|esim| esim.days_left(today).is_some_and(|days| days < 0))
        .count();
    Response::ok(&json!({
        "ok": true,
        "version": env!("CARGO_PKG_VERSION"),
        "plugin_id": app.config.plugin_id,
        "server_time": now.format("%Y-%m-%d %H:%M:%S %:z").to_string(),
        "settings": {
            "port": settings.port,
            "prepare_timeout_seconds": settings.prepare_timeout_seconds,
        },
        "tasks": {
            "total": tasks.len(),
            "enabled": enabled,
            "running": running,
            "next": next,
        },
        "esims": {
            "total": esims.len(),
            "expiring": expiring,
            "expired": expired,
        },
    }))
}

fn info_response(app: &Arc<App>) -> Response {
    Response::ok(&json!({
        "ok": true,
        "id": app.config.plugin_id,
        "version": env!("CARGO_PKG_VERSION"),
        "repository": env!("CARGO_PKG_REPOSITORY"),
        "license": env!("CARGO_PKG_LICENSE"),
    }))
}

fn catalog_response(app: &Arc<App>) -> Response {
    let lines = match app.client.lines() {
        Ok(lines) => lines,
        Err(error) => {
            return Response::ok(&json!({
                "ok": true,
                "reachable": false,
                "error": error.to_string(),
                "devices": [],
                "lines": [],
            }));
        }
    };
    let devices = match app.client.devices() {
        Ok(devices) => devices,
        Err(error) => {
            return Response::ok(&json!({
                "ok": true,
                "reachable": false,
                "error": error.to_string(),
                "devices": [],
                "lines": [],
            }));
        }
    };
    let rows: Vec<Value> = devices
        .iter()
        .map(|device| {
            let id = device.get("id").and_then(Value::as_str).unwrap_or("");
            let current = lines
                .iter()
                .find(|line| line.device_id == id && !line.n_standby && !line.iccid.is_empty())
                .map(|line| line.iccid.clone())
                .or_else(|| {
                    device
                        .get("modem")
                        .and_then(|modem| modem.get("iccid"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .unwrap_or_default();
            json!({
                "id": id,
                "name": device.get("name").and_then(Value::as_str).unwrap_or(""),
                "vowifi_n_standby_active": flag(device, "vowifi_n_standby_active"),
                "vowifi_n_standby_mode": flag(device, "vowifi_n_standby_mode"),
                "vowifi_active": flag(device, "vowifi_active"),
                "radio_registered": flag(device, "radio_registered"),
                "network_enabled": flag(device, "network_enabled"),
                "vowifi_enabled": flag(device, "vowifi_enabled"),
                "airplane_enabled": flag(device, "airplane_enabled"),
                "current_iccid": current,
            })
        })
        .collect();
    Response::ok(&json!({
        "ok": true,
        "reachable": true,
        "devices": rows,
        "lines": lines,
    }))
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn logs_response(request: &Request) -> Response {
    let lines = request
        .query_value("lines")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(200)
        .clamp(20, 600);
    Response::ok(&json!({"ok": true, "lines": crate::logging::tail(lines)}))
}

fn config_get_response(app: &Arc<App>) -> Response {
    let settings = app.settings();
    Response::ok(&json!({
        "ok": true,
        "config": {
            "port": settings.port.to_string(),
            "prepare_timeout_seconds": settings.prepare_timeout_seconds.to_string(),
        },
    }))
}

#[derive(Deserialize)]
struct ConfigPayload {
    #[serde(default)]
    values: BTreeMap<String, String>,
}

fn config_set_response(app: &Arc<App>, request: &Request) -> Result<Response, Response> {
    let payload: ConfigPayload = request.json_body().and_then(|value| {
        serde_json::from_value(value).map_err(|error| Response::error(400, error.to_string()))
    })?;
    let current = app.settings();
    let mut next = current.clone();
    let mut persisted = BTreeMap::new();
    if let Some(value) = payload.values.get("prepare_timeout_seconds") {
        let seconds = parse_prepare_timeout(value).map_err(|error| Response::error(400, error))?;
        next.prepare_timeout_seconds = seconds;
        persisted.insert("prepare_timeout_seconds".to_owned(), seconds.to_string());
    }
    if let Some(value) = payload.values.get("port") {
        let port = value
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
            .ok_or_else(|| Response::error(400, "端口无效"))?;
        next.port = port;
        persisted.insert("port".to_owned(), port.to_string());
    }
    let requires_restart = next.port != current.port;
    app.set_settings(next.clone())
        .map_err(Response::error_internal)?;
    if !persisted.is_empty() {
        let client = Arc::clone(&app.client);
        std::thread::spawn(move || {
            if let Err(error) = client.set_config(&persisted) {
                crate::logging::warn(format!("插件配置写回 Celmux 失败: {error}"));
            }
        });
    }
    Ok(Response::ok(&json!({
        "ok": true,
        "requires_restart": requires_restart,
        "config": {
            "port": next.port.to_string(),
            "prepare_timeout_seconds": next.prepare_timeout_seconds.to_string(),
        },
    })))
}

fn tasks_response(app: &Arc<App>) -> Response {
    let now = Local::now();
    let tasks: Vec<Value> = app
        .tasks_snapshot()
        .into_iter()
        .map(|task| task_public(app, &task, now))
        .collect();
    Response::ok(&json!({"ok": true, "tasks": tasks}))
}

fn task_public(app: &Arc<App>, task: &Task, now: chrono::DateTime<Local>) -> Value {
    let mut value = serde_json::to_value(task).unwrap_or_else(|_| json!({}));
    let next_run = Cron::parse(&task.cron)
        .ok()
        .and_then(|cron| cron.next_after(now))
        .map(|next| next.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_default();
    if let Some(object) = value.as_object_mut() {
        object.insert("next_run".to_owned(), json!(next_run));
        object.insert("running".to_owned(), json!(app.is_running(&task.id)));
    }
    value
}

fn normalize_task(mut task: Task) -> Task {
    task.name = task.name.trim().to_owned();
    task.cron = task.cron.trim().to_owned();
    task.action = task.action.trim().to_ascii_lowercase();
    task.device_id = task.device_id.trim().to_owned();
    task.iccid = task.iccid.trim().to_owned();
    task.required_state = task.required_state.trim().to_ascii_lowercase();
    task.number = task.number.trim().to_owned();
    task.content = task.content.trim().to_owned();
    task.message = task.message.trim().to_owned();
    task.esim_id = task.esim_id.trim().to_owned();
    match task.action.as_str() {
        "notify" => {
            task.device_id.clear();
            task.iccid.clear();
            task.required_state.clear();
            task.number.clear();
            task.content.clear();
            task.duration_seconds = 0;
        }
        "restart" => {
            task.device_id.clear();
            task.iccid.clear();
            task.required_state.clear();
            task.number.clear();
            task.content.clear();
            task.message.clear();
            task.duration_seconds = 0;
            task.esim_id.clear();
        }
        "sms" => {
            task.message.clear();
            task.duration_seconds = 0;
            task.esim_id.clear();
        }
        "call" => {
            task.message.clear();
            task.content.clear();
            task.esim_id.clear();
        }
        "wake" => {
            task.number.clear();
            task.content.clear();
            task.message.clear();
            task.duration_seconds = 0;
            task.esim_id.clear();
        }
        _ => {}
    }
    if task.requires_target() && task.required_state.is_empty() {
        task.required_state = "vowifi".to_owned();
    }
    task
}

fn create_task_response(app: &Arc<App>, request: &Request) -> Result<Response, Response> {
    let task: Task = request.json_body().and_then(|value| {
        serde_json::from_value(value).map_err(|error| Response::error(400, error.to_string()))
    })?;
    let mut task = normalize_task(task);
    task.id = new_id("t");
    task.last_run_at.clear();
    task.last_run_unix = 0;
    task.last_status.clear();
    task.last_message.clear();
    task.last_attempts = 0;
    validate_task(&task, &app.esims_snapshot()).map_err(|error| Response::error(400, error))?;
    let saved = task.clone();
    app.update_tasks(|tasks| {
        tasks.push(saved.clone());
        Ok(())
    })
    .map_err(Response::error_internal)?;
    Ok(Response::ok(
        &json!({"ok": true, "task": task_public(app, &task, Local::now())}),
    ))
}

fn update_task_response(app: &Arc<App>, id: &str, request: &Request) -> Result<Response, Response> {
    if !app.tasks_snapshot().iter().any(|task| task.id == id) {
        return Err(Response::error(404, "任务不存在"));
    }
    let task: Task = request.json_body().and_then(|value| {
        serde_json::from_value(value).map_err(|error| Response::error(400, error.to_string()))
    })?;
    let mut task = normalize_task(task);
    task.id = id.to_owned();
    validate_task(&task, &app.esims_snapshot()).map_err(|error| Response::error(400, error))?;
    let saved = task.clone();
    app.update_tasks(|tasks| {
        let Some(current) = tasks.iter_mut().find(|item| item.id == id) else {
            return Err("not_found".to_owned());
        };
        let keep_run = (
            current.last_run_at.clone(),
            current.last_run_unix,
            current.last_status.clone(),
            current.last_message.clone(),
            current.last_attempts,
        );
        *current = saved.clone();
        current.last_run_at = keep_run.0;
        current.last_run_unix = keep_run.1;
        current.last_status = keep_run.2;
        current.last_message = keep_run.3;
        current.last_attempts = keep_run.4;
        Ok(())
    })
    .map_err(|error| {
        if error == "not_found" {
            Response::error(404, "任务不存在")
        } else {
            Response::error_internal(error)
        }
    })?;
    Ok(Response::ok(
        &json!({"ok": true, "task": task_public(app, &task, Local::now())}),
    ))
}

fn delete_task_response(app: &Arc<App>, id: &str) -> Result<Response, Response> {
    if app.is_running(id) {
        return Err(Response::error(409, "任务正在执行"));
    }
    if !app.tasks_snapshot().iter().any(|task| task.id == id) {
        return Err(Response::error(404, "任务不存在"));
    }
    app.update_tasks(|tasks| {
        tasks.retain(|task| task.id != id);
        Ok(())
    })
    .map_err(Response::error_internal)?;
    Ok(Response::ok(&json!({"ok": true})))
}

fn run_task_response(app: &Arc<App>, id: &str) -> Result<Response, Response> {
    if !app.tasks_snapshot().iter().any(|task| task.id == id) {
        return Err(Response::error(404, "任务不存在"));
    }
    if app.is_running(id) {
        return Err(Response::error(409, "任务正在执行"));
    }
    spawn_task(Arc::clone(app), id);
    Ok(Response::ok(&json!({"ok": true, "started": true})))
}

fn toggle_task_response(app: &Arc<App>, id: &str) -> Result<Response, Response> {
    if !app.tasks_snapshot().iter().any(|task| task.id == id) {
        return Err(Response::error(404, "任务不存在"));
    }
    let mut updated = None;
    app.update_tasks(|tasks| {
        if let Some(task) = tasks.iter_mut().find(|task| task.id == id) {
            task.enabled = !task.enabled;
            updated = Some(task.clone());
        }
        Ok(())
    })
    .map_err(Response::error_internal)?;
    let Some(task) = updated else {
        return Err(Response::error(404, "任务不存在"));
    };
    Ok(Response::ok(&json!({
        "ok": true,
        "task": task_public(app, &task, Local::now()),
    })))
}

fn esims_response(app: &Arc<App>) -> Response {
    let today = Local::now().date_naive();
    let esims: Vec<Value> = app
        .esims_snapshot()
        .iter()
        .map(|esim| esim.public_json(today))
        .collect();
    Response::ok(&json!({"ok": true, "esims": esims}))
}

fn create_esim_response(app: &Arc<App>, request: &Request) -> Result<Response, Response> {
    let incoming: EsimRecord = request.json_body().and_then(|value| {
        serde_json::from_value(value).map_err(|error| Response::error(400, error.to_string()))
    })?;
    let mut record = normalize_esim(incoming);
    if record.lpa_code == MASKED_SECRET {
        record.lpa_code.clear();
    }
    record.id = new_id("e");
    record.last_reminded_on.clear();
    validate_esim(&record, None).map_err(|error| Response::error(400, error))?;
    let saved = record.clone();
    app.update_esims(|esims| {
        esims.push(saved.clone());
        Ok(())
    })
    .map_err(Response::error_internal)?;
    Ok(Response::ok(
        &json!({"ok": true, "esim": record.public_json(Local::now().date_naive())}),
    ))
}

fn update_esim_response(app: &Arc<App>, id: &str, request: &Request) -> Result<Response, Response> {
    let existing = app
        .esims_snapshot()
        .into_iter()
        .find(|esim| esim.id == id)
        .ok_or_else(|| Response::error(404, "eSIM 档案不存在"))?;
    let incoming: EsimRecord = request.json_body().and_then(|value| {
        serde_json::from_value(value).map_err(|error| Response::error(400, error.to_string()))
    })?;
    let mut record = normalize_esim(incoming);
    record.id = id.to_owned();
    if record.lpa_code.is_empty() || record.lpa_code == MASKED_SECRET {
        record.lpa_code = existing.lpa_code.clone();
    }
    record.last_reminded_on = if record.expires_on == existing.expires_on {
        existing.last_reminded_on.clone()
    } else {
        String::new()
    };
    validate_esim(&record, Some(&existing)).map_err(|error| Response::error(400, error))?;
    let saved = record.clone();
    app.update_esims(|esims| {
        let Some(current) = esims.iter_mut().find(|esim| esim.id == id) else {
            return Err("not_found".to_owned());
        };
        *current = saved.clone();
        Ok(())
    })
    .map_err(|error| {
        if error == "not_found" {
            Response::error(404, "eSIM 档案不存在")
        } else {
            Response::error_internal(error)
        }
    })?;
    Ok(Response::ok(&json!({
        "ok": true,
        "esim": record.public_json(Local::now().date_naive()),
    })))
}

fn normalize_esim(mut record: EsimRecord) -> EsimRecord {
    record.name = record.name.trim().to_owned();
    record.iccid = record.iccid.trim().to_owned();
    record.eid = record.eid.trim().to_owned();
    record.device_id = record.device_id.trim().to_owned();
    record.lpa_code = record.lpa_code.trim().to_owned();
    record.activated_on = record.activated_on.trim().to_owned();
    record.expires_on = record.expires_on.trim().to_owned();
    record.renews_on = record.renews_on.trim().to_owned();
    record.plan_name = record.plan_name.trim().to_owned();
    record.plan_price = record.plan_price.trim().to_owned();
    record.notes = record.notes.trim().to_owned();
    record.remind_time = record.remind_time.trim().to_owned();
    record
}

fn delete_esim_response(app: &Arc<App>, id: &str) -> Result<Response, Response> {
    if !app.esims_snapshot().iter().any(|esim| esim.id == id) {
        return Err(Response::error(404, "eSIM 档案不存在"));
    }
    app.update_esims(|esims| {
        esims.retain(|esim| esim.id != id);
        Ok(())
    })
    .map_err(Response::error_internal)?;
    Ok(Response::ok(&json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::same_iccid;
    use chrono::NaiveDate;

    #[test]
    fn a_task_is_normalised_and_checked_before_it_is_stored() {
        let task = normalize_task(Task {
            name: "  早安  ".to_owned(),
            action: "SMS".to_owned(),
            device_id: " dji1 ".to_owned(),
            iccid: " 8904 ".to_owned(),
            required_state: String::new(),
            number: " +447700900001 ".to_owned(),
            content: " hi ".to_owned(),
            ..Task::default()
        });
        assert_eq!(task.name, "早安");
        assert_eq!(task.action, "sms");
        assert_eq!(task.required_state, "vowifi");
        assert_eq!(task.content, "hi");
    }

    #[test]
    fn an_esim_record_keeps_its_day_calculation() {
        let record = normalize_esim(EsimRecord {
            name: " Travel ".to_owned(),
            expires_on: " 2026-12-31 ".to_owned(),
            ..EsimRecord::default()
        });
        let today = NaiveDate::from_ymd_opt(2026, 12, 25).unwrap();
        assert_eq!(record.name, "Travel");
        assert_eq!(record.days_left(today), Some(6));
    }

    #[test]
    fn iccid_matching_ignores_padding() {
        assert!(same_iccid("89044045216727494800F", "89044045216727494800"));
    }
}
