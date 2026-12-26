// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! The scheduler and task executor.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Local;
use serde_json::Value;

use crate::app::App;
use crate::celmux::Line;
use crate::store::{RunRecord, Task, new_id, same_iccid};

const RETRY_BASE_SECONDS: u64 = 3;
const RETRY_MAX_SECONDS: u64 = 60;
const POLL_INTERVAL: Duration = Duration::from_secs(1);
const SWITCH_REQUEST_INTERVAL: Duration = Duration::from_secs(15);
const POLICY_REQUEST_INTERVAL: Duration = Duration::from_secs(10);
const RECONNECT_INTERVAL: Duration = Duration::from_secs(20);
const STOP_N_STANDBY_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RunTrigger {
    Manual,
    Scheduled,
    CatchUp,
}

impl RunTrigger {
    fn id(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Scheduled => "scheduled",
            Self::CatchUp => "catch_up",
        }
    }

    fn scheduled(self) -> bool {
        matches!(self, Self::Scheduled | Self::CatchUp)
    }
}

pub fn start_scheduler(app: Arc<App>) {
    std::thread::spawn(move || {
        crate::logging::info("调度器已启动");
        loop {
            let now = Local::now();
            let tick = std::panic::AssertUnwindSafe(|| tick_tasks(&app, now));
            if std::panic::catch_unwind(tick).is_err() {
                crate::logging::warn("调度检查发生内部错误，已跳过本次检查");
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

fn tick_tasks(app: &Arc<App>, now: chrono::DateTime<Local>) {
    let mut missed_tasks = Vec::new();
    for task in app.tasks_snapshot() {
        if !task.enabled || task.finished || app.is_running(&task.id) {
            continue;
        }
        let Ok(schedule) = task.schedule() else {
            continue;
        };
        if !schedule.is_once() && task.max_runs_reached() {
            finalize_stopped(app, &task, "max_runs", now);
            continue;
        }
        if !schedule.is_once() && schedule.expired(now) {
            finalize_stopped(app, &task, "expired_end", now);
            continue;
        }
        if schedule
            .missed_occurrence(now, task.last_run_unix, task.finished)
            .is_some()
        {
            if task.missed_policy == "run_once" {
                spawn_task_scheduled(Arc::clone(app), &task.id, true);
            } else if schedule.is_once() {
                missed_tasks.push(task);
            }
            continue;
        }
        if schedule.due(now, task.last_run_unix, task.finished) {
            spawn_task_scheduled(Arc::clone(app), &task.id, false);
        }
    }
    for task in missed_tasks {
        mark_missed(app, &task, now);
    }
}

fn finalize_stopped(app: &Arc<App>, task: &Task, reason: &str, now: chrono::DateTime<Local>) {
    let id = task.id.clone();
    let result = app.update_tasks(|tasks| {
        let Some(current) = tasks.iter_mut().find(|item| item.id == id) else {
            return Ok(false);
        };
        if current.finished {
            return Ok(false);
        }
        current.finished = true;
        current.finished_reason = reason.to_owned();
        Ok(true)
    });
    match result {
        Ok(true) => {
            let text = if reason == "max_runs" {
                "达到最多运行次数"
            } else {
                "到达结束时间"
            };
            crate::logging::info(format!(
                "任务已结束 id={} name={} reason={text} at={}",
                task.id,
                task.name,
                now.format("%Y-%m-%d %H:%M:%S")
            ));
        }
        Ok(false) => {}
        Err(error) => crate::logging::warn(format!("任务结束状态写入失败 id={}: {error}", task.id)),
    }
}

fn mark_missed(app: &Arc<App>, task: &Task, now: chrono::DateTime<Local>) {
    let id = task.id.clone();
    let saved = app.update_tasks(|tasks| {
        let Some(current) = tasks.iter_mut().find(|item| item.id == id) else {
            return Ok(false);
        };
        if current.finished {
            return Ok(false);
        }
        current.finished = true;
        current.finished_reason = "missed".to_owned();
        current.last_run_at = now.format("%Y-%m-%d %H:%M:%S").to_string();
        current.last_run_unix = now.timestamp().max(0) as u64;
        current.last_status = "missed".to_owned();
        current.last_message = "已错过执行时间".to_owned();
        current.last_attempts = 0;
        Ok(true)
    });
    match saved {
        Ok(true) => {
            let stamp = now.format("%Y-%m-%d %H:%M:%S").to_string();
            let record = RunRecord {
                id: new_id("r"),
                task_id: task.id.clone(),
                name: task.name.clone(),
                action: task.action.clone(),
                trigger: "missed".to_owned(),
                started_at: stamp.clone(),
                finished_at: stamp,
                status: "missed".to_owned(),
                message: "已错过执行时间".to_owned(),
                attempts: 0,
                duration_ms: 0,
                auto_deleted: false,
            };
            if let Err(error) = app.record_run(record) {
                crate::logging::warn(format!("错过记录写入失败 id={}: {error}", task.id));
            }
            crate::logging::warn(format!("任务已错过执行时间 id={}", task.id));
        }
        Ok(false) => {}
        Err(error) => crate::logging::warn(format!("任务错过状态写入失败 id={}: {error}", task.id)),
    }
}

pub fn spawn_task(app: Arc<App>, task_id: &str) {
    spawn_task_with_trigger(app, task_id, RunTrigger::Manual);
}

fn spawn_task_scheduled(app: Arc<App>, task_id: &str, catch_up: bool) {
    let trigger = if catch_up {
        RunTrigger::CatchUp
    } else {
        RunTrigger::Scheduled
    };
    spawn_task_with_trigger(app, task_id, trigger);
}

fn spawn_task_with_trigger(app: Arc<App>, task_id: &str, trigger: RunTrigger) {
    if !app.try_mark_running(task_id) {
        return;
    }
    let id = task_id.to_owned();
    std::thread::spawn(move || execute_task_run(app, &id, trigger));
}

fn retry_delay(attempt: u32) -> Duration {
    let exponent = attempt.saturating_sub(1).min(5);
    let seconds = RETRY_BASE_SECONDS
        .saturating_mul(1_u64 << exponent)
        .min(RETRY_MAX_SECONDS);
    Duration::from_secs(seconds)
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum RunFailure {
    Transient(String),
    Permanent(String),
}

impl RunFailure {
    fn message(&self) -> &str {
        match self {
            Self::Transient(message) | Self::Permanent(message) => message,
        }
    }

    fn retryable(&self) -> bool {
        matches!(self, Self::Transient(_))
    }
}

fn run_attempt(app: &App, task: &Task) -> Result<String, RunFailure> {
    if task.requires_target() {
        verify_target_card(app, task)?;
    }
    execute_once(app, task).map_err(RunFailure::Transient)
}

fn verify_target_card(app: &App, task: &Task) -> Result<(), RunFailure> {
    let card = app
        .client
        .device_card(task.device_id.trim())
        .map_err(|error| RunFailure::Transient(format!("读取目标卡片失败: {error}")))?;
    check_card_identity(task.eid.trim(), task.iccid.trim(), &card)
}

fn check_card_identity(
    expected_eid: &str,
    target_iccid: &str,
    card: &Value,
) -> Result<(), RunFailure> {
    if card.get("stale").and_then(Value::as_bool).unwrap_or(false) {
        return Err(RunFailure::Transient(
            "卡片信息已过期，无法确认目标卡片".to_owned(),
        ));
    }
    let euicc = card.get("kind").and_then(Value::as_str) == Some("euicc")
        || card.get("euicc").and_then(Value::as_bool).unwrap_or(false);
    let plain_sim = card.get("kind").and_then(Value::as_str) == Some("psim")
        || card.get("euicc").and_then(Value::as_bool) == Some(false);
    if euicc {
        let current_eid = card.get("eid").and_then(Value::as_str).unwrap_or("").trim();
        if current_eid.is_empty() {
            return Err(RunFailure::Transient(
                "无法读取当前 eUICC 的 EID".to_owned(),
            ));
        }
        if expected_eid.is_empty() {
            return Err(RunFailure::Permanent(
                "任务缺少目标 eUICC EID，请编辑并重新读取卡片".to_owned(),
            ));
        }
        if !current_eid.eq_ignore_ascii_case(expected_eid) {
            return Err(RunFailure::Permanent(
                "目标 eUICC 已更换（EID 不一致）".to_owned(),
            ));
        }
        let mut profile_found =
            card.get("profiles")
                .and_then(Value::as_array)
                .is_some_and(|profiles| {
                    profiles.iter().any(|profile| {
                        profile
                            .get("iccid")
                            .and_then(Value::as_str)
                            .is_some_and(|iccid| same_iccid(iccid, target_iccid))
                    })
                });
        if !profile_found {
            profile_found = ["iccid", "active_iccid"].iter().any(|key| {
                card.get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(|iccid| same_iccid(iccid, target_iccid))
            });
        }
        if !profile_found {
            return Err(RunFailure::Permanent(
                "目标 eSIM 不在当前 eUICC 上".to_owned(),
            ));
        }
        return Ok(());
    }
    if !plain_sim {
        return Err(RunFailure::Transient("无法确认目标卡片类型".to_owned()));
    }
    if !expected_eid.is_empty() {
        return Err(RunFailure::Permanent(
            "目标卡片已更换（原为 eUICC）".to_owned(),
        ));
    }
    let current_iccid = card
        .get("iccid")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            card.get("active_iccid")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
        })
        .unwrap_or("");
    if current_iccid.is_empty() {
        return Err(RunFailure::Transient("无法读取当前实体卡 ICCID".to_owned()));
    }
    if !same_iccid(current_iccid, target_iccid) {
        return Err(RunFailure::Permanent(
            "目标实体卡已更换（ICCID 不一致）".to_owned(),
        ));
    }
    Ok(())
}

fn execute_task_run(app: Arc<App>, task_id: &str, trigger: RunTrigger) {
    let Some(task) = app
        .tasks_snapshot()
        .into_iter()
        .find(|task| task.id == task_id)
    else {
        app.clear_running(task_id);
        return;
    };
    let started = Local::now();
    let started_instant = Instant::now();
    crate::logging::info(format!(
        "任务开始 id={} name={} action={} trigger={}",
        task.id,
        task.name,
        task.action,
        trigger.id()
    ));
    let _ = app.update_tasks(|tasks| {
        if let Some(current) = tasks.iter_mut().find(|item| item.id == task_id) {
            current.last_status = "running".to_owned();
            current.last_attempts = 0;
            current.last_message = "执行中".to_owned();
        }
        Ok(())
    });
    let total_attempts = task.retries.saturating_add(1);
    let mut attempts = 0_u32;
    let mut last_error = String::new();
    let mut success_message = None;
    for attempt in 1..=total_attempts {
        attempts = attempt;
        match run_attempt(&app, &task) {
            Ok(message) => {
                success_message = Some(message);
                break;
            }
            Err(failure) => {
                let retryable = failure.retryable();
                let error = failure.message().to_owned();
                crate::logging::warn(format!(
                    "任务失败 id={} action={} attempt={attempt}/{total_attempts} retryable={retryable}: {error}",
                    task.id, task.action
                ));
                last_error = error;
                if !retryable {
                    break;
                }
                if attempt < total_attempts {
                    let wait = retry_delay(attempt);
                    crate::logging::info(format!(
                        "任务重试等待 id={} wait={}s",
                        task.id,
                        wait.as_secs()
                    ));
                    std::thread::sleep(wait);
                }
            }
        }
    }
    let finished = Local::now();
    let finished_unix = finished.timestamp().max(0) as u64;
    let duration_ms = started_instant
        .elapsed()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX);
    let (status, message) = match success_message {
        Some(message) => ("success".to_owned(), message),
        None => ("failed".to_owned(), truncate(&last_error, 500)),
    };
    let scheduled = trigger.scheduled();
    let done_once = scheduled && task.schedule_kind.eq_ignore_ascii_case("once");
    let saved = app.update_tasks(|tasks| {
        let Some(index) = tasks.iter().position(|item| item.id == task_id) else {
            return Ok(false);
        };
        let remove = {
            let current = &mut tasks[index];
            current.last_run_at = finished.format("%Y-%m-%d %H:%M:%S").to_string();
            current.last_run_unix = finished_unix;
            current.last_status = status.clone();
            current.last_message = message.clone();
            current.last_attempts = attempts;
            if scheduled {
                current.run_count = current.run_count.saturating_add(1);
                if task.schedule_kind.eq_ignore_ascii_case("once") {
                    current.finished = true;
                    current.finished_reason = "completed".to_owned();
                } else if current.max_runs > 0 && current.run_count >= current.max_runs {
                    current.finished = true;
                    current.finished_reason = "max_runs".to_owned();
                }
            }
            done_once && current.delete_after_run
        };
        if remove {
            tasks.remove(index);
        }
        Ok(remove)
    });
    let auto_deleted = match &saved {
        Ok(removed) => *removed,
        Err(error) => {
            crate::logging::warn(format!("任务状态写入失败 id={task_id}: {error}"));
            false
        }
    };
    let record = RunRecord {
        id: new_id("r"),
        task_id: task.id.clone(),
        name: task.name.clone(),
        action: task.action.clone(),
        trigger: trigger.id().to_owned(),
        started_at: started.format("%Y-%m-%d %H:%M:%S").to_string(),
        finished_at: finished.format("%Y-%m-%d %H:%M:%S").to_string(),
        status: status.clone(),
        message: message.clone(),
        attempts,
        duration_ms,
        auto_deleted,
    };
    if let Err(error) = app.record_run(record) {
        crate::logging::warn(format!("任务执行记录写入失败 id={}: {error}", task.id));
    }
    if status == "success" {
        crate::logging::info(format!(
            "任务完成 id={} name={} message={message}",
            task.id, task.name
        ));
    } else {
        crate::logging::warn(format!(
            "任务最终失败 id={} name={} attempts={attempts} error={message}",
            task.id, task.name
        ));
    }
    if auto_deleted {
        crate::logging::info(format!(
            "一次性任务已删除 id={} name={}",
            task.id, task.name
        ));
    }
    app.clear_running(task_id);
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    text.chars().take(limit).collect::<String>() + "…"
}

fn execute_once(app: &App, task: &Task) -> Result<String, String> {
    match task.action.as_str() {
        "notify" => {
            app.client
                .notify(task.message.trim())
                .map_err(|error| error.to_string())?;
            Ok("通知已发送".to_owned())
        }
        "restart" => {
            app.client.restart().map_err(|error| error.to_string())?;
            Ok("重启请求已提交".to_owned())
        }
        "sms" | "call" => {
            let prepared = prepare_target(app, task)?;
            match task.action.as_str() {
                "sms" => {
                    app.client
                        .sms(&prepared.line_id, task.number.trim(), task.content.as_str())
                        .map_err(|error| error.to_string())?;
                    Ok("短信已提交".to_owned())
                }
                "call" => {
                    let duration = task.duration_seconds.clamp(1, 3600);
                    let safety = duration.saturating_add(15);
                    let response = app
                        .client
                        .dial(&prepared.line_id, task.number.trim(), false, safety)
                        .map_err(|error| format!("拨号失败: {error}"))?;
                    let call_id = call_id_from_response(&response)
                        .ok_or_else(|| "拨号应答没有 call id".to_owned())?;
                    crate::logging::info(format!(
                        "无媒体通话已建立 line={} duration={duration}s",
                        prepared.line_id
                    ));
                    std::thread::sleep(Duration::from_secs(duration));
                    match app.client.hangup(&call_id) {
                        Ok(_) => Ok(format!("无媒体通话已结束（{duration} 秒）")),
                        Err(error) => Err(format!("挂断失败: {error}")),
                    }
                }
                _ => Err("未知任务动作".to_owned()),
            }
        }
        _ => Err("未知任务动作".to_owned()),
    }
}

fn call_id_from_response(value: &Value) -> Option<String> {
    let row = value.get("call").unwrap_or(value);
    let id = row.get("id").or_else(|| row.get("call_id"))?;
    match id {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        _ => None,
    }
}

fn state_label(state: &str) -> &'static str {
    match state {
        "vowifi" => "VoWiFi",
        "volte" => "VoLTE",
        "station" => "基站",
        _ => "未知",
    }
}

#[derive(Debug, Clone)]
struct Prepared {
    line_id: String,
}

struct Throttle {
    last: HashMap<&'static str, Instant>,
}

impl Throttle {
    fn new() -> Self {
        Self {
            last: HashMap::new(),
        }
    }

    fn ready(&mut self, key: &'static str, interval: Duration) -> bool {
        let now = Instant::now();
        match self.last.get(key) {
            Some(last) if now.duration_since(*last) < interval => false,
            _ => {
                self.last.insert(key, now);
                true
            }
        }
    }
}

fn prepare_target(app: &App, task: &Task) -> Result<Prepared, String> {
    let device_id = task.device_id.trim();
    let iccid = task.iccid.trim();
    let required = task.required_state.trim();
    let deadline = Instant::now() + app.prepare_timeout();
    let mut last_error = String::new();
    let mut last_description = String::new();
    let mut throttle = Throttle::new();
    let mut stopped_n_standby = false;
    let mut disabled_n_standby_mode = false;

    loop {
        let (devices, lines) = match fetch_snapshot(app) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                last_error = error;
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(POLL_INTERVAL);
                continue;
            }
        };
        let Some(device) = devices
            .iter()
            .find(|device| device.get("id").and_then(Value::as_str) == Some(device_id))
        else {
            return Err(format!("设备不存在: {device_id}"));
        };
        let n_active = bool_field(device, "vowifi_n_standby_active");
        let n_mode = bool_field(device, "vowifi_n_standby_mode");
        let target_line = find_line(&lines, device_id, iccid, n_active);
        last_description = describe_state(device, target_line, n_active, &lines, device_id, iccid);

        // Once the run is stopped the device is back in ordinary mode. Turn
        // the N-standby switch off before checking the target state, so an
        // ordinary line that is already up cannot short-circuit that step.
        if stopped_n_standby && !n_active && n_mode && !disabled_n_standby_mode {
            match app.client.n_standby_mode(device_id, false) {
                Ok(_) => disabled_n_standby_mode = true,
                Err(error) => {
                    last_error = error.to_string();
                    crate::logging::warn(format!("关闭 N 待模式失败: {last_error}"));
                }
            }
        }

        if state_matches(
            required,
            device,
            target_line,
            &lines,
            device_id,
            iccid,
            n_active,
        ) && let Some(line) = target_line
        {
            return Ok(Prepared {
                line_id: line.line_id.clone(),
            });
        }

        if n_active {
            if throttle.ready("stop-n-standby", STOP_N_STANDBY_INTERVAL) {
                crate::logging::info(format!(
                    "N 待运行中，目标 eSIM 未就绪，停止 N 待: device={device_id}"
                ));
                match app.client.n_standby_stop(device_id) {
                    Ok(_) => {
                        stopped_n_standby = true;
                    }
                    Err(error) => {
                        last_error = error.to_string();
                        crate::logging::warn(format!("停止 N 待请求失败: {last_error}"));
                    }
                }
            }
        } else {
            let current = current_iccid(device, &lines, device_id);
            if !same_iccid(&current, iccid) {
                if throttle.ready("switch", SWITCH_REQUEST_INTERVAL) {
                    crate::logging::info(format!(
                        "切换目标 eSIM: device={device_id} current={:?} target={iccid}",
                        current
                    ));
                    if let Err(error) = app.client.esim_switch(device_id, iccid) {
                        last_error = error.to_string();
                        crate::logging::warn(format!("切换 eSIM 请求失败: {last_error}"));
                    }
                }
            } else {
                let (network, vowifi, ims_mode) = policy_for(required);
                let airplane = false;
                let current_network = bool_field(device, "network_enabled");
                let current_vowifi = bool_field(device, "vowifi_enabled");
                let current_airplane = bool_field(device, "airplane_enabled");
                let current_ims_mode = device.get("ims_mode").and_then(Value::as_str).unwrap_or("");
                let policy_matches = match required {
                    "station" => {
                        current_network == network
                            && current_vowifi == vowifi
                            && current_airplane == airplane
                    }
                    _ => {
                        current_network == network
                            && current_vowifi == vowifi
                            && current_airplane == airplane
                            && current_ims_mode == ims_mode
                    }
                };
                if !policy_matches
                    && throttle.ready("policy", POLICY_REQUEST_INTERVAL)
                    && let Err(error) = app
                        .client
                        .device_policy(device_id, network, vowifi, airplane, ims_mode)
                {
                    last_error = error.to_string();
                    crate::logging::warn(format!("设置线路策略失败: {last_error}"));
                } else if policy_matches && throttle.ready("reconnect", RECONNECT_INTERVAL) {
                    let result = if required == "vowifi" {
                        app.client.vowifi_reconnect(device_id)
                    } else {
                        app.client.volte_reconnect(device_id)
                    };
                    if let Err(error) = result {
                        last_error = error.to_string();
                    }
                }
            }
        }

        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(POLL_INTERVAL);
    }

    let error_suffix = if last_error.is_empty() {
        String::new()
    } else {
        format!("；最后错误: {last_error}")
    };
    Err(format!(
        "线路准备超时（{} 秒）: 设备 {device_id} 的 eSIM {iccid} 未达到 {} 状态（{last_description}）{error_suffix}",
        app.prepare_timeout().as_secs(),
        state_label(required),
    ))
}

fn fetch_snapshot(app: &App) -> Result<(Vec<Value>, Vec<Line>), String> {
    let devices = app
        .client
        .devices()
        .map_err(|error| format!("读取设备失败: {error}"))?;
    let lines = app
        .client
        .lines()
        .map_err(|error| format!("读取线路失败: {error}"))?;
    Ok((devices, lines))
}

fn find_line<'a>(
    lines: &'a [Line],
    device_id: &str,
    iccid: &str,
    n_standby_active: bool,
) -> Option<&'a Line> {
    lines.iter().find(|line| {
        line.device_id == device_id
            && line.n_standby == n_standby_active
            && same_iccid(&line.iccid, iccid)
    })
}

fn current_iccid(device: &Value, lines: &[Line], device_id: &str) -> String {
    if let Some(line) = lines
        .iter()
        .find(|line| line.device_id == device_id && !line.n_standby && !line.iccid.is_empty())
    {
        return line.iccid.clone();
    }
    device
        .get("modem")
        .and_then(|modem| modem.get("iccid"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn bool_field(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn state_matches(
    required: &str,
    device: &Value,
    target_line: Option<&Line>,
    lines: &[Line],
    device_id: &str,
    iccid: &str,
    n_standby_active: bool,
) -> bool {
    match required {
        "vowifi" => {
            if n_standby_active {
                return target_line.is_some_and(|line| {
                    line.n_standby && line.online && line.voice_route == "vocall"
                });
            }
            if !same_iccid(&current_iccid(device, lines, device_id), iccid) {
                return false;
            }
            let line_ims = target_line.is_some_and(|line| line.voice_route == "vocall");
            let access = device
                .get("vowifi_runtime")
                .and_then(|runtime| runtime.get("access"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let runtime_ready = device
                .get("vowifi_runtime")
                .and_then(|runtime| runtime.get("ims_ready"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let leg = device
                .get("voice_leg")
                .and_then(|leg| leg.get("leg"))
                .and_then(Value::as_str)
                .unwrap_or("");
            bool_field(device, "vowifi_active")
                || (runtime_ready && access == "wifi")
                || (leg == "wifi" && (line_ims || runtime_ready))
        }
        "volte" => {
            if n_standby_active {
                return false;
            }
            if !same_iccid(&current_iccid(device, lines, device_id), iccid) {
                return false;
            }
            let line_ims = target_line.is_some_and(|line| line.voice_route == "vocall");
            if !line_ims {
                return false;
            }
            let cellular_ready = matches!(
                device
                    .get("cellular_ims")
                    .and_then(|value| value.get("phase"))
                    .and_then(Value::as_str),
                Some("ims_ready" | "ready")
            );
            let router_runtime = device.get("vowifi_runtime").is_some_and(|runtime| {
                runtime.get("access").and_then(Value::as_str) == Some("cellular")
                    && runtime
                        .get("ims_ready")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
            });
            let cellular_leg = device
                .get("voice_leg")
                .and_then(|leg| leg.get("leg"))
                .and_then(Value::as_str)
                == Some("cellular");
            let module_ims =
                bool_field(device, "at_module_ims") && bool_field(device, "radio_registered");
            cellular_ready || router_runtime || cellular_leg || module_ims
        }
        "station" => {
            if n_standby_active {
                return false;
            }
            if !same_iccid(&current_iccid(device, lines, device_id), iccid) {
                return false;
            }
            bool_field(device, "radio_registered")
                || bool_field(device, "network_connected")
                || matches!(
                    device
                        .get("modem")
                        .and_then(|modem| modem.get("reg_status"))
                        .and_then(Value::as_u64),
                    Some(1 | 5)
                )
        }
        _ => false,
    }
}

fn policy_for(required: &str) -> (bool, bool, &'static str) {
    match required {
        "vowifi" => (false, true, "vowifi"),
        "volte" => (true, false, "volte"),
        "station" => (true, false, "disabled"),
        _ => (false, true, "vowifi"),
    }
}

fn describe_state(
    device: &Value,
    target_line: Option<&Line>,
    n_active: bool,
    lines: &[Line],
    device_id: &str,
    iccid: &str,
) -> String {
    let current = current_iccid(device, lines, device_id);
    format!(
        "n_standby={n_active} n_mode={} iccid_match={} line={} target_online={} vowifi_active={} cellular_ims={} radio_registered={}",
        bool_field(device, "vowifi_n_standby_mode"),
        same_iccid(&current, iccid),
        target_line.is_some(),
        target_line.is_some_and(|line| line.online),
        bool_field(device, "vowifi_active"),
        device
            .get("cellular_ims")
            .and_then(|value| value.get("phase"))
            .and_then(Value::as_str)
            .unwrap_or(""),
        bool_field(device, "radio_registered"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::canonical_iccid;
    use serde_json::json;

    fn line(device: &str, iccid: &str, n_standby: bool, online: bool, voice: &str) -> Line {
        Line {
            line_id: if n_standby {
                format!("{device}#{iccid}")
            } else {
                device.to_owned()
            },
            device_id: device.to_owned(),
            device_name: device.to_owned(),
            iccid: iccid.to_owned(),
            profile_name: if n_standby {
                "Profile".to_owned()
            } else {
                String::new()
            },
            operator_name: "Operator".to_owned(),
            local_phone: String::new(),
            voice_route: voice.to_owned(),
            voice_route_reason: String::new(),
            sms_route: "ims".to_owned(),
            online,
            n_standby,
        }
    }

    #[test]
    fn vowifi_state_needs_the_target_card_and_a_wifi_ims_session() {
        let device = json!({
            "id": "dji1",
            "vowifi_active": true,
            "vowifi_runtime": {"access": "wifi", "ims_ready": true},
            "voice_leg": {"leg": "wifi"},
            "modem": {"iccid": "89044045216727494800", "reg_status": 4},
        });
        let lines = vec![line("dji1", "89044045216727494800", false, true, "vocall")];
        assert!(state_matches(
            "vowifi",
            &device,
            Some(&lines[0]),
            &lines,
            "dji1",
            "89044045216727494800",
            false
        ));
        assert!(!state_matches(
            "vowifi",
            &device,
            Some(&lines[0]),
            &lines,
            "dji1",
            "89044045216727490000",
            false
        ));
        assert!(!state_matches(
            "volte",
            &device,
            Some(&lines[0]),
            &lines,
            "dji1",
            "89044045216727494800",
            false
        ));
    }

    #[test]
    fn volte_state_needs_cellular_ims() {
        let device = json!({
            "id": "dji1",
            "vowifi_active": false,
            "vowifi_runtime": {"access": "cellular", "ims_ready": true},
            "voice_leg": {"leg": "cellular"},
            "cellular_ims": {"phase": "ready"},
            "modem": {"iccid": "89044045216727494800", "reg_status": 1},
        });
        let lines = vec![line("dji1", "89044045216727494800", false, true, "vocall")];
        assert!(state_matches(
            "volte",
            &device,
            Some(&lines[0]),
            &lines,
            "dji1",
            "89044045216727494800",
            false
        ));
    }

    #[test]
    fn station_state_needs_cellular_registration() {
        let device = json!({
            "id": "dji1",
            "radio_registered": true,
            "network_connected": false,
            "modem": {"iccid": "89044045216727494800", "reg_status": 1},
        });
        let lines = vec![line(
            "dji1",
            "89044045216727494800",
            false,
            false,
            "unavailable",
        )];
        assert!(state_matches(
            "station",
            &device,
            Some(&lines[0]),
            &lines,
            "dji1",
            "89044045216727494800",
            false
        ));
    }

    #[test]
    fn an_n_standby_profile_line_is_ready_only_while_online() {
        let device = json!({
            "id": "dji1",
            "vowifi_n_standby_active": true,
            "vowifi_n_standby_mode": true,
            "modem": {"iccid": ""},
        });
        let online = vec![line("dji1", "89044045216727494800", true, true, "vocall")];
        assert!(state_matches(
            "vowifi",
            &device,
            Some(&online[0]),
            &online,
            "dji1",
            "89044045216727494800",
            true
        ));
        let offline = vec![line(
            "dji1",
            "89044045216727494800",
            true,
            false,
            "unavailable",
        )];
        assert!(!state_matches(
            "vowifi",
            &device,
            Some(&offline[0]),
            &offline,
            "dji1",
            "89044045216727494800",
            true
        ));
        assert!(!state_matches(
            "volte",
            &device,
            Some(&online[0]),
            &online,
            "dji1",
            "89044045216727494800",
            true
        ));
    }

    #[test]
    fn iccids_compare_without_the_trailing_padding() {
        assert!(same_iccid("89044045216727494800F", "89044045216727494800"));
        assert_eq!(
            canonical_iccid(" 89044045216727494800F "),
            "89044045216727494800"
        );
        assert!(!same_iccid("", ""));
    }

    #[test]
    fn a_dial_response_yields_its_call_id() {
        assert_eq!(
            call_id_from_response(&json!({"status":"accepted","call":{"id":42}})),
            Some("42".to_owned())
        );
        assert_eq!(
            call_id_from_response(&json!({"call_id":"7"})),
            Some("7".to_owned())
        );
        assert_eq!(call_id_from_response(&json!({"call":{}})), None);
    }

    #[test]
    fn retry_waits_back_off_and_stay_bounded() {
        assert_eq!(retry_delay(1), Duration::from_secs(3));
        assert_eq!(retry_delay(2), Duration::from_secs(6));
        assert_eq!(retry_delay(3), Duration::from_secs(12));
        assert_eq!(retry_delay(4), Duration::from_secs(24));
        assert_eq!(retry_delay(5), Duration::from_secs(48));
        assert_eq!(retry_delay(6), Duration::from_secs(60));
        assert_eq!(retry_delay(20), Duration::from_secs(60));
    }

    #[test]
    fn target_card_must_match_eid_iccid_and_profile() {
        const EID: &str = "89049032004008882600001234567890";
        const ICCID: &str = "89012803332734859809";
        let euicc = json!({
            "kind": "euicc",
            "eid": EID,
            "iccid": "89012803332734859800",
            "stale": false,
            "profiles": [{"iccid": ICCID, "name": "Target"}],
        });
        assert_eq!(check_card_identity(EID, ICCID, &euicc), Ok(()));
        assert_eq!(
            check_card_identity(&EID.to_ascii_uppercase(), ICCID, &euicc),
            Ok(())
        );

        let replaced_eid = "89049032004008882600001234567891";
        let failure = check_card_identity(replaced_eid, ICCID, &euicc).unwrap_err();
        assert!(matches!(failure, RunFailure::Permanent(_)));
        assert!(failure.message().contains("EID"));

        let failure = check_card_identity("", ICCID, &euicc).unwrap_err();
        assert!(matches!(failure, RunFailure::Permanent(_)));
        assert!(failure.message().contains("缺少目标 eUICC EID"));

        let gone = check_card_identity(EID, "89012803332734859999", &euicc).unwrap_err();
        assert!(matches!(gone, RunFailure::Permanent(_)));
        assert!(gone.message().contains("不在当前 eUICC"));

        let stale = json!({
            "kind": "euicc",
            "eid": replaced_eid,
            "stale": true,
            "profiles": [],
        });
        let failure = check_card_identity(EID, ICCID, &stale).unwrap_err();
        assert!(matches!(failure, RunFailure::Transient(_)));

        let plain = json!({"kind": "psim", "eid": "", "iccid": ICCID, "stale": false});
        assert_eq!(check_card_identity("", ICCID, &plain), Ok(()));
        let changed = check_card_identity("", "89012803332734859999", &plain).unwrap_err();
        assert!(matches!(changed, RunFailure::Permanent(_)));
        assert!(changed.message().contains("实体卡"));

        let replaced_by_plain = check_card_identity(EID, ICCID, &plain).unwrap_err();
        assert!(matches!(replaced_by_plain, RunFailure::Permanent(_)));
        let plain_replaced_by_euicc = check_card_identity("", ICCID, &euicc).unwrap_err();
        assert!(matches!(plain_replaced_by_euicc, RunFailure::Permanent(_)));
    }
}
