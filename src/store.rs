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
    /// Optional local date-time after which a recurring task stops.
    #[serde(default)]
    pub end_at: String,
    /// 0 means unlimited; only scheduled runs count toward this limit.
    #[serde(default)]
    pub max_runs: u32,
    /// `skip` or `run_once` when a scheduled minute was missed.
    #[serde(default = "default_missed_policy")]
    pub missed_policy: String,
    /// Remove a one-time task after its scheduled run reaches a final result.
    #[serde(default = "default_true")]
    pub delete_after_run: bool,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub iccid: String,
    /// EID of the eUICC that held `iccid` when the task was saved; empty for
    /// an ordinary SIM. A replaced eUICC makes the task permanently invalid.
    #[serde(default)]
    pub eid: String,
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
    /// Scheduled runs that reached a final result.
    #[serde(default)]
    pub run_count: u32,
    /// `completed`, `missed`, `max_runs` or `expired_end` when finished.
    #[serde(default)]
    pub finished_reason: String,
}

fn default_missed_policy() -> String {
    "skip".to_owned()
}

fn default_true() -> bool {
    true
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
            &self.end_at,
        )
    }

    pub fn max_runs_reached(&self) -> bool {
        self.max_runs > 0 && self.run_count >= self.max_runs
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

pub fn canonical_eid(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

pub fn valid_eid(value: &str) -> bool {
    let canonical = canonical_eid(value);
    canonical.len() == 32 && canonical.bytes().all(|byte| byte.is_ascii_hexdigit())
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
    if task.max_runs > 10_000 {
        return Err("最多运行次数不能超过 10000".to_owned());
    }
    if !matches!(task.missed_policy.trim(), "" | "skip" | "run_once") {
        return Err("错过处理必须是 skip 或 run_once".to_owned());
    }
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
    if task.device_id.trim().is_empty() || task.device_id.chars().count() > 128 {
        return Err("目标设备无效".to_owned());
    }
    let canonical = canonical_iccid(&task.iccid);
    if canonical.is_empty() {
        return Err("目标 eSIM ICCID 不能为空".to_owned());
    }
    let valid_iccid = (18..=22).contains(&canonical.len())
        && canonical
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'A'..=b'E').contains(&byte));
    if !valid_iccid {
        return Err("目标 eSIM ICCID 无效".to_owned());
    }
    if !task.eid.trim().is_empty() && !valid_eid(&task.eid) {
        return Err("目标 eUICC EID 无效".to_owned());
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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RunRecord {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub task_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub action: String,
    /// `scheduled`, `catch_up`, `manual` or `missed`.
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub finished_at: String,
    /// `success`, `failed` or `missed`.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub duration_ms: u64,
    /// The one-time task was removed after this run.
    #[serde(default)]
    pub auto_deleted: bool,
}

#[derive(Clone, Debug)]
pub struct Store {
    tasks_path: PathBuf,
    history_path: PathBuf,
}

impl Store {
    pub fn new(directory: &Path) -> Self {
        let data = directory.join("data");
        Self {
            tasks_path: data.join("tasks.json"),
            history_path: data.join("history.json"),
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

    pub fn load_history(&self) -> Vec<RunRecord> {
        load_json::<Vec<RunRecord>>(&self.history_path).unwrap_or_else(|error| {
            crate::logging::warn(format!("读取执行记录失败: {error}"));
            Vec::new()
        })
    }

    pub fn save_history(&self, history: &[RunRecord]) -> Result<(), String> {
        write_json(&self.history_path, history)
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
        let record = RunRecord {
            id: "r-1".to_owned(),
            task_id: "t-1".to_owned(),
            name: "早间短信".to_owned(),
            action: "sms".to_owned(),
            trigger: "scheduled".to_owned(),
            status: "success".to_owned(),
            message: "短信已提交".to_owned(),
            attempts: 1,
            ..RunRecord::default()
        };
        store.save_history(&[record]).unwrap();
        let history = store.load_history();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].task_id, "t-1");
        assert!(dir.join("data").join("history.json").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_schedule_options_default_safely_and_validate() {
        let decoded: Task = serde_json::from_str(r#"{"name":"x"}"#).unwrap();
        assert_eq!(decoded.missed_policy, "skip");
        assert!(decoded.delete_after_run);
        let decoded: Task =
            serde_json::from_str(r#"{"name":"x","delete_after_run":false}"#).unwrap();
        assert!(!decoded.delete_after_run);
        let mut value = task();
        value.max_runs = 3;
        value.missed_policy = "run_once".to_owned();
        assert!(validate_task(&value, now()).is_ok());
        value.missed_policy = "later".to_owned();
        assert!(validate_task(&value, now()).is_err());
        value.missed_policy = "skip".to_owned();
        value.max_runs = 10_001;
        assert!(validate_task(&value, now()).is_err());
        value.max_runs = 3;
        value.iccid = "8904".to_owned();
        assert!(validate_task(&value, now()).is_err());
        value.iccid = "89012803332734859809".to_owned();
        value.eid = "zz".to_owned();
        assert!(validate_task(&value, now()).is_err());
        value.eid = "89049032004008882600001234567890".to_owned();
        assert!(validate_task(&value, now()).is_ok());
    }

    #[test]
    fn schedule_end_and_run_limits_feed_task_helpers() {
        let mut value = task();
        value.repeat_every = 1;
        value.repeat_unit = "hour".to_owned();
        value.end_at = "2099-01-02T09:00".to_owned();
        value.max_runs = 2;
        value.run_count = 1;
        assert!(!value.max_runs_reached());
        value.run_count = 2;
        assert!(value.max_runs_reached());
        let schedule = value.schedule().unwrap();
        assert_eq!(schedule.normalized_end(), "2099-01-02T09:00");
        assert_eq!(schedule.normalized_start(), "2099-01-01T09:00");
    }
}
