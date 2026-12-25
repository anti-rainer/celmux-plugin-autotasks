// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! Tasks and their file under the plugin directory.
//!
//! The file is written as one complete JSON document through a temporary file
//! and a rename, so a crash leaves the previous complete state rather than half
//! a file. Task bodies (SMS content, notification text, called numbers) are
//! kept in the task record and never written to the log.

use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::schedule::ScheduleSpec;

const ACTIONS: [&str; 4] = ["notify", "sms", "call", "restart"];
const STATES: [&str; 3] = ["vowifi", "volte", "station"];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Task {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    /// `once` or `recurring`.
    #[serde(default)]
    pub schedule_kind: String,
    /// Local date-time at which a once task runs, or a recurring cycle starts.
    #[serde(default)]
    pub start_at: String,
    /// Recurring interval in `repeat_unit`s (quarter is 3 months).
    #[serde(default)]
    pub repeat_every: u32,
    /// `day`, `week` or `month`.
    #[serde(default)]
    pub repeat_unit: String,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub iccid: String,
    #[serde(default)]
    pub required_state: String,
    #[serde(default)]
    pub number: String,
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub duration_seconds: u64,
    #[serde(default)]
    pub retries: u32,
    /// Set once a one-time task has run at its scheduled minute or missed it.
    #[serde(default)]
    pub finished: bool,
    #[serde(default)]
    pub last_run_at: String,
    #[serde(default)]
    pub last_run_unix: u64,
    #[serde(default)]
    pub last_status: String,
    #[serde(default)]
    pub last_message: String,
    #[serde(default)]
    pub last_attempts: u32,
}

impl Task {
    pub fn requires_target(&self) -> bool {
        matches!(self.action.as_str(), "sms" | "call")
    }

    pub fn schedule(&self) -> Result<ScheduleSpec, String> {
        ScheduleSpec::parse(
            &self.schedule_kind,
            &self.start_at,
            self.repeat_every,
            &self.repeat_unit,
        )
    }
}

pub fn canonical_iccid(value: &str) -> String {
    value.trim().trim_end_matches(['F', 'f']).to_owned()
}

pub fn same_iccid(left: &str, right: &str) -> bool {
    let left = canonical_iccid(left);
    let right = canonical_iccid(right);
    !left.is_empty() && left == right
}

pub fn validate_task(task: &Task, now: DateTime<Local>) -> Result<(), String> {
    if task.name.trim().is_empty() {
        return Err("任务名称不能为空".to_owned());
    }
    if task.name.chars().count() > 80 {
        return Err("任务名称过长".to_owned());
    }
    let schedule = task.schedule()?;
    schedule.validate(now)?;
    if !ACTIONS.contains(&task.action.as_str()) {
        return Err("任务动作无效".to_owned());
    }
    if task.retries > 20 {
        return Err("重试次数不能超过 20".to_owned());
    }
    if task.action == "notify" {
        if task.message.trim().is_empty() {
            return Err("通知内容不能为空".to_owned());
        }
        if task.message.len() > 4000 {
            return Err("通知内容过长".to_owned());
        }
        return Ok(());
    }
    if task.action == "restart" {
        return Ok(());
    }
    if task.device_id.trim().is_empty() {
        return Err("目标设备不能为空".to_owned());
    }
    if task.iccid.trim().is_empty() {
        return Err("目标 eSIM ICCID 不能为空".to_owned());
    }
    if !STATES.contains(&task.required_state.as_str()) {
        return Err("目标状态必须是 vowifi、volte 或 station".to_owned());
    }
    match task.action.as_str() {
        "sms" => {
            validate_number(&task.number)?;
            if task.content.trim().is_empty() {
                return Err("短信内容不能为空".to_owned());
            }
            if task.content.len() > 8192 {
                return Err("短信内容过长".to_owned());
            }
        }
        "call" => {
            validate_number(&task.number)?;
            if !(1..=3600).contains(&task.duration_seconds) {
                return Err("通话时长必须在 1-3600 秒之间".to_owned());
            }
        }
        _ => return Err("任务动作无效".to_owned()),
    }
    Ok(())
}

fn validate_number(number: &str) -> Result<(), String> {
    let text = number.trim();
    if text.is_empty() {
        return Err("号码不能为空".to_owned());
    }
    if text.len() > 32 {
        return Err("号码过长".to_owned());
    }
    if !text
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'+' | b'*' | b'#'))
    {
        return Err("号码只能包含数字、+、*、#".to_owned());
    }
    Ok(())
}

pub fn new_id(prefix: &str) -> String {
    let mut bytes = [0_u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or(0);
        return format!("{prefix}-{millis:x}");
    }
    let mut text = String::with_capacity(prefix.len() + 1 + bytes.len() * 2);
    text.push_str(prefix);
    text.push('-');
    for byte in bytes {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

#[derive(Clone, Debug)]
pub struct Store {
    tasks_path: PathBuf,
}

impl Store {
    pub fn new(directory: &Path) -> Self {
        Self {
            tasks_path: directory.join("data").join("tasks.json"),
        }
    }

    pub fn load_tasks(&self) -> Vec<Task> {
        load_json::<Vec<Task>>(&self.tasks_path).unwrap_or_else(|error| {
            crate::logging::warn(format!("读取任务文件失败: {error}"));
            Vec::new()
        })
    }

    pub fn save_tasks(&self, tasks: &[Task]) -> Result<(), String> {
        write_json(&self.tasks_path, tasks)
    }
}

fn load_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    if !path.is_file() {
        return serde_json::from_str("[]").map_err(|error| error.to_string());
    }
    let text = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    serde_json::from_str(&text).map_err(|error| error.to_string())
}

fn write_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
    let temporary = path.with_extension("json.tmp");
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary)
        .map_err(|error| error.to_string())?;
    file.write_all(&bytes).map_err(|error| error.to_string())?;
    file.sync_all().map_err(|error| error.to_string())?;
    drop(file);
    std::fs::rename(&temporary, path).map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn now() -> DateTime<Local> {
        Local
            .with_ymd_and_hms(2026, 12, 25, 10, 0, 0)
            .single()
            .unwrap()
    }

    fn task() -> Task {
        Task {
            id: "t-1".to_owned(),
            name: "早间短信".to_owned(),
            enabled: true,
            schedule_kind: "recurring".to_owned(),
            start_at: "2099-01-01T09:00".to_owned(),
            repeat_every: 1,
            repeat_unit: "day".to_owned(),
            action: "sms".to_owned(),
            device_id: "dji1".to_owned(),
            iccid: "89044045216727494800".to_owned(),
            required_state: "vowifi".to_owned(),
            number: "+447700900001".to_owned(),
            content: "hello".to_owned(),
            retries: 2,
            ..Task::default()
        }
    }

    #[test]
    fn a_task_round_trips_and_validates() {
        let value = task();
        assert!(validate_task(&value, now()).is_ok());
        let text = serde_json::to_string(&value).unwrap();
        let decoded: Task = serde_json::from_str(&text).unwrap();
        assert_eq!(decoded.name, value.name);
        assert_eq!(decoded.retries, 2);
        assert_eq!(decoded.repeat_every, 1);
        assert_eq!(decoded.schedule_kind, "recurring");
        assert!(decoded.schedule().is_ok());
    }

    #[test]
    fn target_tasks_require_an_esim_state_and_wake_is_not_an_action() {
        let mut value = task();
        value.required_state = String::new();
        assert!(validate_task(&value, now()).is_err());
        value.required_state = "station".to_owned();
        assert!(validate_task(&value, now()).is_ok());
        value.action = "wake".to_owned();
        assert!(validate_task(&value, now()).is_err());
    }

    #[test]
    fn once_tasks_must_be_in_the_future() {
        let mut value = task();
        value.schedule_kind = "once".to_owned();
        value.start_at = "2026-12-25T09:00".to_owned();
        value.repeat_every = 0;
        value.repeat_unit.clear();
        assert!(validate_task(&value, now()).is_err());
        value.start_at = "2026-12-25T12:00".to_owned();
        assert!(validate_task(&value, now()).is_ok());

        value.action = "notify".to_owned();
        value.message = "早安".to_owned();
        value.start_at = "2026-12-25T09:00".to_owned();
        assert!(validate_task(&value, now()).is_err());
    }

    #[test]
    fn call_duration_is_bounded() {
        let mut value = task();
        value.action = "call".to_owned();
        value.duration_seconds = 0;
        assert!(validate_task(&value, now()).is_err());
        value.duration_seconds = 1;
        assert!(validate_task(&value, now()).is_ok());
        value.duration_seconds = 3601;
        assert!(validate_task(&value, now()).is_err());
    }

    #[test]
    fn notification_requires_text_and_restart_needs_no_target() {
        let mut value = task();
        value.action = "notify".to_owned();
        value.message.clear();
        assert!(validate_task(&value, now()).is_err());
        value.message = "起床了".to_owned();
        assert!(validate_task(&value, now()).is_ok());
        value.action = "restart".to_owned();
        value.message.clear();
        assert!(validate_task(&value, now()).is_ok());
    }

    #[test]
    fn iccids_compare_without_padding() {
        assert!(same_iccid("89044045216727494800F", "89044045216727494800"));
        assert_eq!(
            canonical_iccid(" 89044045216727494800F "),
            "89044045216727494800"
        );
        assert!(!same_iccid("", ""));
    }

    #[test]
    fn the_store_writes_complete_files() {
        let dir = std::env::temp_dir().join(format!("autotasks-store-{}", new_id("test")));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::new(&dir);
        store.save_tasks(&[task()]).unwrap();
        let loaded = store.load_tasks();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "t-1");
        assert!(dir.join("data").join("tasks.json").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
