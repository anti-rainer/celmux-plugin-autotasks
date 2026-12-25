// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! Tasks, eSIM records and their files under the plugin directory.
//!
//! Files are written as one complete JSON document through a temporary file and
//! a rename, so a crash leaves the previous complete state rather than half a
//! file. Activation codes never leave this process except through the explicit
//! replacement path; the page sees only whether one is saved.

use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const MASKED_SECRET: &str = "********";
const ACTIONS: [&str; 5] = ["notify", "sms", "call", "wake", "restart"];
const STATES: [&str; 3] = ["vowifi", "volte", "station"];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Task {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub cron: String,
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
    pub esim_id: String,
    #[serde(default)]
    pub retries: u32,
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
        matches!(self.action.as_str(), "sms" | "call" | "wake")
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EsimRecord {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub iccid: String,
    #[serde(default)]
    pub eid: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub lpa_code: String,
    #[serde(default)]
    pub activated_on: String,
    #[serde(default)]
    pub expires_on: String,
    #[serde(default)]
    pub renews_on: String,
    #[serde(default)]
    pub plan_name: String,
    #[serde(default)]
    pub plan_price: String,
    #[serde(default)]
    pub renewal_days: u32,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub remind_enabled: bool,
    #[serde(default)]
    pub remind_days_before: u32,
    #[serde(default)]
    pub remind_time: String,
    #[serde(default)]
    pub remind_daily_until_expiry: bool,
    #[serde(default)]
    pub last_reminded_on: String,
}

impl EsimRecord {
    pub fn expires_date(&self) -> Option<NaiveDate> {
        parse_date(&self.expires_on)
    }

    pub fn days_left(&self, today: NaiveDate) -> Option<i64> {
        self.expires_date()
            .map(|expiry| expiry.signed_duration_since(today).num_days())
    }

    pub fn public_json(&self, today: NaiveDate) -> Value {
        let days_left = self.days_left(today);
        json!({
            "id": self.id,
            "name": self.name,
            "iccid": self.iccid,
            "eid": self.eid,
            "device_id": self.device_id,
            "lpa_saved": !self.lpa_code.is_empty(),
            "activated_on": self.activated_on,
            "expires_on": self.expires_on,
            "renews_on": self.renews_on,
            "plan_name": self.plan_name,
            "plan_price": self.plan_price,
            "renewal_days": self.renewal_days,
            "notes": self.notes,
            "remind_enabled": self.remind_enabled,
            "remind_days_before": self.remind_days_before,
            "remind_time": self.remind_time,
            "remind_daily_until_expiry": self.remind_daily_until_expiry,
            "last_reminded_on": self.last_reminded_on,
            "days_left": days_left,
            "expired": days_left.is_some_and(|days| days < 0),
        })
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

pub fn parse_date(value: &str) -> Option<NaiveDate> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

pub fn parse_hhmm(value: &str) -> Option<(u32, u32)> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    let (hour, minute) = text.split_once(':')?;
    let hour = hour.parse::<u32>().ok()?;
    let minute = minute.parse::<u32>().ok()?;
    (hour < 24 && minute < 60).then_some((hour, minute))
}

pub fn validate_task(task: &Task, esims: &[EsimRecord]) -> Result<(), String> {
    if task.name.trim().is_empty() {
        return Err("任务名称不能为空".to_owned());
    }
    if task.name.chars().count() > 80 {
        return Err("任务名称过长".to_owned());
    }
    let cron = crate::cron::Cron::parse(&task.cron)?;
    let _ = cron;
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
        if !task.esim_id.trim().is_empty()
            && !esims.iter().any(|esim| esim.id == task.esim_id.trim())
        {
            return Err("通知关联的 eSIM 档案不存在".to_owned());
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
        "wake" => {}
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

pub fn validate_esim(record: &EsimRecord, existing: Option<&EsimRecord>) -> Result<(), String> {
    if record.name.trim().is_empty() && record.iccid.trim().is_empty() {
        return Err("eSIM 名称和 ICCID 不能都为空".to_owned());
    }
    if record.name.chars().count() > 80 || record.plan_name.chars().count() > 120 {
        return Err("名称或套餐名称过长".to_owned());
    }
    for value in [&record.activated_on, &record.expires_on, &record.renews_on] {
        if !value.trim().is_empty() && parse_date(value).is_none() {
            return Err(format!("日期格式必须是 YYYY-MM-DD: {value}"));
        }
    }
    if let (Some(activated), Some(expires)) = (
        parse_date(&record.activated_on),
        parse_date(&record.expires_on),
    ) && activated > expires
    {
        return Err("到期日期不能早于开通日期".to_owned());
    }
    if !record.remind_time.trim().is_empty() && parse_hhmm(&record.remind_time).is_none() {
        return Err("提醒时间格式必须是 HH:MM".to_owned());
    }
    if record.remind_days_before > 365 {
        return Err("提前提醒天数不能超过 365".to_owned());
    }
    if record.renewal_days > 3650 {
        return Err("续费周期不能超过 3650 天".to_owned());
    }
    if record.lpa_code.len() > 4096 {
        return Err("LPA 激活码过长".to_owned());
    }
    let _ = existing;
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
    esims_path: PathBuf,
}

impl Store {
    pub fn new(directory: &Path) -> Self {
        let data = directory.join("data");
        Self {
            tasks_path: data.join("tasks.json"),
            esims_path: data.join("esims.json"),
        }
    }

    pub fn load_tasks(&self) -> Vec<Task> {
        load_json::<Vec<Task>>(&self.tasks_path).unwrap_or_else(|error| {
            crate::logging::warn(format!("读取任务文件失败: {error}"));
            Vec::new()
        })
    }

    pub fn load_esims(&self) -> Vec<EsimRecord> {
        load_json::<Vec<EsimRecord>>(&self.esims_path).unwrap_or_else(|error| {
            crate::logging::warn(format!("读取 eSIM 档案失败: {error}"));
            Vec::new()
        })
    }

    pub fn save_tasks(&self, tasks: &[Task]) -> Result<(), String> {
        write_json(&self.tasks_path, tasks)
    }

    pub fn save_esims(&self, esims: &[EsimRecord]) -> Result<(), String> {
        write_json(&self.esims_path, esims)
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

    fn task() -> Task {
        Task {
            id: "t-1".to_owned(),
            name: "早间短信".to_owned(),
            enabled: true,
            cron: "0 9 * * *".to_owned(),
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
        assert!(validate_task(&value, &[]).is_ok());
        let text = serde_json::to_string(&value).unwrap();
        let decoded: Task = serde_json::from_str(&text).unwrap();
        assert_eq!(decoded.name, value.name);
        assert_eq!(decoded.retries, 2);
    }

    #[test]
    fn target_tasks_require_an_esim_state() {
        let mut value = task();
        value.required_state = String::new();
        assert!(validate_task(&value, &[]).is_err());
        value.required_state = "station".to_owned();
        assert!(validate_task(&value, &[]).is_ok());
    }

    #[test]
    fn call_duration_is_bounded() {
        let mut value = task();
        value.action = "call".to_owned();
        value.duration_seconds = 0;
        assert!(validate_task(&value, &[]).is_err());
        value.duration_seconds = 60;
        assert!(validate_task(&value, &[]).is_ok());
        value.duration_seconds = 3601;
        assert!(validate_task(&value, &[]).is_err());
    }

    #[test]
    fn esim_activation_code_is_masked_and_dates_are_checked() {
        let mut record = EsimRecord {
            id: "e-1".to_owned(),
            name: "Travel".to_owned(),
            lpa_code: "LPA:1$example$code".to_owned(),
            expires_on: "2026-12-31".to_owned(),
            ..EsimRecord::default()
        };
        assert!(validate_esim(&record, None).is_ok());
        let public = record.public_json(NaiveDate::from_ymd_opt(2026, 12, 25).unwrap());
        assert!(public.get("lpa_code").is_none());
        assert_eq!(public["lpa_saved"], true);
        assert_eq!(public["days_left"], 6);
        assert!(!public.to_string().contains("LPA:1"));

        record.activated_on = "2027-01-01".to_owned();
        assert!(validate_esim(&record, None).is_err());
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
        let _ = std::fs::remove_dir_all(&dir);
    }
}
