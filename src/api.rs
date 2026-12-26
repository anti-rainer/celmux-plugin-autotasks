// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! The plugin's own HTTP surface: its page, tasks, card reads and settings.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::Local;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::app::App;
use crate::config::parse_prepare_timeout;
use crate::engine::spawn_task;
use crate::http::{Request, Response};
use crate::schedule::{RepeatUnit, ScheduleKind, ScheduleSpec};
use crate::store::{Task, canonical_eid, new_id, validate_task};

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
        ("POST", ["api", "card-info"]) => card_info_response(app, &request),
        ("GET", ["api", "logs"]) => Ok(logs_response(&request)),
        ("GET", ["api", "config"]) => Ok(config_get_response(app)),
        ("POST", ["api", "config"]) => config_set_response(app, &request),
        ("GET", ["api", "tasks"]) => Ok(tasks_response(app)),
        ("POST", ["api", "tasks"]) => create_task_response(app, &request),
        ("PUT", ["api", "tasks", id]) => update_task_response(app, id, &request),
        ("DELETE", ["api", "tasks", id]) => delete_task_response(app, id),
        ("POST", ["api", "tasks", id, "run"]) => run_task_response(app, id),
        ("POST", ["api", "tasks", id, "toggle"]) => toggle_task_response(app, id),
        ("POST", ["api", "schedule-preview"]) => schedule_preview_response(&request),
        ("GET", ["api", "history"]) => Ok(history_response(app)),
        ("POST", ["api", "history", "clear"]) => history_clear_response(app),
        (_, _) => Err(Response::error(404, "接口不存在")),
    };
    result.unwrap_or_else(|response| response)
}

fn status_response(app: &Arc<App>) -> Response {
    let now = Local::now();
    let settings = app.settings();
    let tasks = app.tasks_snapshot();
    let running = tasks.iter().filter(|task| app.is_running(&task.id)).count();
    let enabled = tasks
        .iter()
        .filter(|task| task.enabled && !task.finished)
        .count();
    let mut upcoming: Vec<(String, Value)> = tasks
        .iter()
        .filter(|task| task.enabled && !task.finished && !task.max_runs_reached())
        .filter_map(|task| {
            let schedule = task.schedule().ok()?;
            let next = schedule.next_action_at(now, task.last_run_unix, task.finished)?;
            let text = next.format("%Y-%m-%d %H:%M").to_string();
            Some((
                text.clone(),
                json!({
                    "id": task.id,
                    "name": task.name,
                    "action": task.action,
                    "next_run": text,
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

#[derive(Deserialize)]
struct CardInfoRequest {
    #[serde(default)]
    device_id: String,
}

fn card_info_response(app: &Arc<App>, request: &Request) -> Result<Response, Response> {
    let payload: CardInfoRequest = request.json_body().and_then(|value| {
        serde_json::from_value(value).map_err(|error| Response::error(400, error.to_string()))
    })?;
    let device_id = payload.device_id.trim().to_owned();
    if device_id.is_empty() {
        return Err(Response::error(400, "缺少设备标识"));
    }
    let card = app
        .client
        .device_card(&device_id)
        .map_err(|error| Response::error(502, format!("读取卡片失败: {error}")))?;
    Ok(Response::ok(&json!({"ok": true, "card": card})))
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
    let next_run = if task.finished || task.max_runs_reached() {
        None
    } else {
        task.schedule()
            .ok()
            .and_then(|schedule| schedule.next_action_at(now, task.last_run_unix, task.finished))
    }
    .map(|next| next.format("%Y-%m-%d %H:%M").to_string())
    .unwrap_or_default();
    if let Some(object) = value.as_object_mut() {
        object.insert("next_run".to_owned(), json!(next_run));
        object.insert("running".to_owned(), json!(app.is_running(&task.id)));
    }
    value
}

fn normalize_task(mut task: Task) -> Task {
    task.name = task.name.trim().to_owned();
    task.schedule_kind = task.schedule_kind.trim().to_ascii_lowercase();
    task.start_at = task.start_at.trim().to_owned();
    task.repeat_unit = task.repeat_unit.trim().to_ascii_lowercase();
    task.end_at = task.end_at.trim().to_owned();
    task.missed_policy = task.missed_policy.trim().to_ascii_lowercase();
    if task.missed_policy.is_empty() {
        task.missed_policy = "skip".to_owned();
    }
    if let Ok(schedule) = ScheduleSpec::parse(
        &task.schedule_kind,
        &task.start_at,
        task.repeat_every,
        &task.repeat_unit,
        &task.end_at,
    ) {
        task.schedule_kind = match schedule.kind {
            ScheduleKind::Once => "once".to_owned(),
            ScheduleKind::Recurring => "recurring".to_owned(),
        };
        task.start_at = schedule.normalized_start();
        task.end_at = schedule.normalized_end();
        if schedule.is_once() {
            task.repeat_every = 0;
            task.repeat_unit.clear();
            task.end_at.clear();
            task.max_runs = 0;
        } else {
            task.repeat_every = schedule.every;
            task.repeat_unit = match schedule.unit {
                RepeatUnit::Minute => "minute",
                RepeatUnit::Hour => "hour",
                RepeatUnit::Day => "day",
                RepeatUnit::Week => "week",
                RepeatUnit::Month => "month",
            }
            .to_owned();
            task.delete_after_run = false;
        }
    }
    task.action = task.action.trim().to_ascii_lowercase();
    task.device_id = task.device_id.trim().to_owned();
    task.iccid = task.iccid.trim().to_owned();
    task.eid = canonical_eid(&task.eid);
    task.required_state = task.required_state.trim().to_ascii_lowercase();
    task.number = task.number.trim().to_owned();
    task.content = task.content.trim().to_owned();
    task.message = task.message.trim().to_owned();
    match task.action.as_str() {
        "notify" => {
            task.device_id.clear();
            task.iccid.clear();
            task.eid.clear();
            task.required_state.clear();
            task.number.clear();
            task.content.clear();
            task.duration_seconds = 0;
        }
        "restart" => {
            task.device_id.clear();
            task.iccid.clear();
            task.eid.clear();
            task.required_state.clear();
            task.number.clear();
            task.content.clear();
            task.message.clear();
            task.duration_seconds = 0;
        }
        "sms" => {
            task.message.clear();
            task.duration_seconds = 0;
        }
        "call" => {
            task.message.clear();
            task.content.clear();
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
    task.finished = false;
    task.finished_reason.clear();
    task.run_count = 0;
    task.last_run_at.clear();
    task.last_run_unix = 0;
    task.last_status.clear();
    task.last_message.clear();
    task.last_attempts = 0;
    validate_task(&task, Local::now()).map_err(|error| Response::error(400, error))?;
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
    if app.is_running(id) {
        return Err(Response::error(409, "任务正在执行"));
    }
    let task: Task = request.json_body().and_then(|value| {
        serde_json::from_value(value).map_err(|error| Response::error(400, error.to_string()))
    })?;
    let mut task = normalize_task(task);
    task.id = id.to_owned();
    validate_task(&task, Local::now()).map_err(|error| Response::error(400, error))?;
    app.update_tasks(|tasks| {
        let Some(current) = tasks.iter_mut().find(|item| item.id == id) else {
            return Err("not_found".to_owned());
        };
        let schedule_changed = current.schedule_kind != task.schedule_kind
            || current.start_at != task.start_at
            || current.repeat_every != task.repeat_every
            || current.repeat_unit != task.repeat_unit
            || current.end_at != task.end_at
            || current.max_runs != task.max_runs;
        let mut next = task.clone();
        if schedule_changed {
            next.finished = false;
            next.finished_reason.clear();
            next.run_count = 0;
            next.last_run_at.clear();
            next.last_run_unix = 0;
            next.last_status.clear();
            next.last_message.clear();
            next.last_attempts = 0;
        } else {
            next.finished = current.finished;
            next.finished_reason = current.finished_reason.clone();
            next.run_count = current.run_count;
            next.last_run_at = current.last_run_at.clone();
            next.last_run_unix = current.last_run_unix;
            next.last_status = current.last_status.clone();
            next.last_message = current.last_message.clone();
            next.last_attempts = current.last_attempts;
        }
        *current = next;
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
    let Some(task) = app.tasks_snapshot().into_iter().find(|task| task.id == id) else {
        return Err(Response::error(404, "任务不存在"));
    };
    if task.finished {
        return Err(Response::error(409, "任务已结束"));
    }
    if !task.enabled {
        return Err(Response::error(409, "任务已停用"));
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
    if app
        .tasks_snapshot()
        .iter()
        .any(|task| task.id == id && task.finished)
    {
        return Err(Response::error(409, "任务已结束"));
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

#[derive(Deserialize)]
struct SchedulePreviewRequest {
    #[serde(default)]
    schedule_kind: String,
    #[serde(default)]
    start_at: String,
    #[serde(default)]
    repeat_every: u32,
    #[serde(default)]
    repeat_unit: String,
    #[serde(default)]
    end_at: String,
    #[serde(default)]
    max_runs: u32,
}

fn schedule_preview_response(request: &Request) -> Result<Response, Response> {
    let payload: SchedulePreviewRequest = request.json_body().and_then(|value| {
        serde_json::from_value(value).map_err(|error| Response::error(400, error.to_string()))
    })?;
    if payload.max_runs > 10_000 {
        return Err(Response::error(400, "最多运行次数不能超过 10000"));
    }
    let schedule = ScheduleSpec::parse(
        &payload.schedule_kind,
        &payload.start_at,
        payload.repeat_every,
        &payload.repeat_unit,
        &payload.end_at,
    )
    .map_err(|error| Response::error(400, error))?;
    let now = Local::now();
    schedule
        .validate(now)
        .map_err(|error| Response::error(400, error))?;
    let mut runs = Vec::new();
    if let Some(first) = schedule.next_action_at(now, 0, false) {
        runs.push(first);
        let limit = if payload.max_runs > 0 {
            (payload.max_runs as usize).min(3)
        } else {
            3
        };
        let mut cursor = first;
        while runs.len() < limit {
            let Some(next) = schedule.next_after(cursor) else {
                break;
            };
            if next <= cursor {
                break;
            }
            runs.push(next);
            cursor = next;
        }
    }
    let texts: Vec<String> = runs
        .iter()
        .map(|value| value.format("%Y-%m-%d %H:%M").to_string())
        .collect();
    Ok(Response::ok(&json!({
        "ok": true,
        "next_run": texts.first().cloned().unwrap_or_default(),
        "next_runs": texts,
    })))
}

fn history_response(app: &Arc<App>) -> Response {
    Response::ok(&json!({"ok": true, "runs": app.history_snapshot()}))
}

fn history_clear_response(app: &Arc<App>) -> Result<Response, Response> {
    app.clear_history().map_err(Response::error_internal)?;
    crate::logging::info("执行记录已清空");
    Ok(Response::ok(&json!({"ok": true})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_is_normalised_and_checked_before_it_is_stored() {
        let task = normalize_task(Task {
            name: "  早安  ".to_owned(),
            schedule_kind: " RECURRING ".to_owned(),
            start_at: " 2099-01-01 09:00 ".to_owned(),
            repeat_every: 3,
            repeat_unit: " MONTH ".to_owned(),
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
        assert_eq!(task.schedule_kind, "recurring");
        assert_eq!(task.start_at, "2099-01-01T09:00");
        assert_eq!(task.repeat_every, 3);
        assert_eq!(task.repeat_unit, "month");
        assert_eq!(task.required_state, "vowifi");
        assert_eq!(task.content, "hi");
    }

    #[test]
    fn a_once_task_clears_cycle_fields_and_notify_clears_target() {
        let task = normalize_task(Task {
            name: "通知".to_owned(),
            schedule_kind: "once".to_owned(),
            start_at: "2099-01-01T09:00".to_owned(),
            repeat_every: 1,
            repeat_unit: "day".to_owned(),
            end_at: "2099-02-01T09:00".to_owned(),
            max_runs: 9,
            missed_policy: " RUN_ONCE ".to_owned(),
            delete_after_run: true,
            action: "notify".to_owned(),
            message: " 早安 ".to_owned(),
            device_id: "dji1".to_owned(),
            iccid: "8904".to_owned(),
            required_state: "vowifi".to_owned(),
            ..Task::default()
        });
        assert_eq!(task.schedule_kind, "once");
        assert_eq!(task.repeat_every, 0);
        assert!(task.repeat_unit.is_empty());
        assert!(task.end_at.is_empty());
        assert_eq!(task.max_runs, 0);
        assert_eq!(task.missed_policy, "run_once");
        assert!(task.delete_after_run);
        assert!(task.device_id.is_empty());
        assert!(task.iccid.is_empty());
        assert!(task.eid.is_empty());
        assert!(task.required_state.is_empty());
        assert_eq!(task.message, "早安");
    }

    #[test]
    fn a_recurring_task_keeps_new_schedule_options() {
        let task = normalize_task(Task {
            name: "循环".to_owned(),
            schedule_kind: "recurring".to_owned(),
            start_at: "2099-01-01 09:00".to_owned(),
            repeat_every: 2,
            repeat_unit: " HOUR ".to_owned(),
            end_at: "2099-01-02 18:30".to_owned(),
            max_runs: 12,
            missed_policy: String::new(),
            delete_after_run: true,
            action: "sms".to_owned(),
            device_id: " 读卡器1 ".to_owned(),
            iccid: " 89012803332734859809 ".to_owned(),
            eid: " 8904903200400888260000123456789A ".to_owned(),
            required_state: " VOWIFI ".to_owned(),
            number: " +447700900001 ".to_owned(),
            content: " 短信 ".to_owned(),
            ..Task::default()
        });
        assert_eq!(task.start_at, "2099-01-01T09:00");
        assert_eq!(task.repeat_every, 2);
        assert_eq!(task.repeat_unit, "hour");
        assert_eq!(task.end_at, "2099-01-02T18:30");
        assert_eq!(task.max_runs, 12);
        assert_eq!(task.missed_policy, "skip");
        assert!(!task.delete_after_run);
        assert_eq!(task.eid, "8904903200400888260000123456789a");
        assert_eq!(task.required_state, "vowifi");
    }
}
