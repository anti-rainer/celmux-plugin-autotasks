// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! Human-facing schedules: a one-off date/time or a repeating cycle that
//! starts at a chosen date/time.
//!
//! Stored values are minute-granular and local, matching the date-time input
//! on the settings page. An occurrence fires only inside its own minute: a
//! task missed while the process was down does not run hours late, and a
//! recurring task simply waits for its next cycle.

use chrono::{
    DateTime, Datelike, Days, Local, LocalResult, Months, NaiveDateTime, TimeZone, Timelike,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScheduleKind {
    Once,
    Recurring,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RepeatUnit {
    Day,
    Week,
    Month,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScheduleSpec {
    pub kind: ScheduleKind,
    pub start: NaiveDateTime,
    pub every: u32,
    pub unit: RepeatUnit,
}

impl ScheduleSpec {
    pub fn parse(
        kind: &str,
        start_at: &str,
        repeat_every: u32,
        repeat_unit: &str,
    ) -> Result<Self, String> {
        let kind = match kind.trim().to_ascii_lowercase().as_str() {
            "once" => ScheduleKind::Once,
            "recurring" => ScheduleKind::Recurring,
            _ => return Err("调度类型必须是 once 或 recurring".to_owned()),
        };
        let start = parse_start(start_at)?;
        let (every, unit) = match kind {
            ScheduleKind::Once => (0, RepeatUnit::Day),
            ScheduleKind::Recurring => {
                if !(1..=365).contains(&repeat_every) {
                    return Err("循环周期次数必须在 1-365 之间".to_owned());
                }
                let unit = match repeat_unit.trim().to_ascii_lowercase().as_str() {
                    "day" => RepeatUnit::Day,
                    "week" => RepeatUnit::Week,
                    "month" => RepeatUnit::Month,
                    _ => return Err("循环周期单位必须是 day、week 或 month".to_owned()),
                };
                (repeat_every, unit)
            }
        };
        Ok(Self {
            kind,
            start,
            every,
            unit,
        })
    }

    pub fn normalized_start(&self) -> String {
        self.start.format("%Y-%m-%dT%H:%M").to_string()
    }

    pub fn is_once(&self) -> bool {
        self.kind == ScheduleKind::Once
    }

    pub fn validate(&self, now: DateTime<Local>) -> Result<(), String> {
        if self.is_once() {
            let Some(start) = self.start_local() else {
                return Err("一次性执行时间无效".to_owned());
            };
            if start.timestamp() <= now.timestamp() - 60 {
                return Err("一次性任务的执行时间已过".to_owned());
            }
        }
        Ok(())
    }

    fn start_local(&self) -> Option<DateTime<Local>> {
        match Local.from_local_datetime(&self.start) {
            LocalResult::Single(value) => Some(value),
            LocalResult::Ambiguous(earliest, _) => Some(earliest),
            LocalResult::None => None,
        }
    }

    fn shift(&self, anchor: DateTime<Local>, step: u64) -> Option<DateTime<Local>> {
        let units = step.checked_mul(u64::from(self.every))?;
        match self.unit {
            RepeatUnit::Day => anchor.checked_add_days(Days::new(units)),
            RepeatUnit::Week => anchor.checked_add_days(Days::new(units.checked_mul(7)?)),
            RepeatUnit::Month => {
                let months = u32::try_from(units).ok()?;
                anchor.checked_add_months(Months::new(months))
            }
        }
    }

    fn estimate_index(&self, anchor: DateTime<Local>, at: DateTime<Local>) -> u64 {
        let elapsed = at.signed_duration_since(anchor).num_seconds().max(0);
        let every = i64::from(self.every.max(1));
        match self.unit {
            RepeatUnit::Day => (elapsed / (86_400 * every)).max(0) as u64,
            RepeatUnit::Week => (elapsed / (604_800 * every)).max(0) as u64,
            RepeatUnit::Month => {
                let months = (i64::from(at.year()) - i64::from(anchor.year())) * 12
                    + (i64::from(at.month()) - i64::from(anchor.month()));
                (months.max(0) / every) as u64
            }
        }
    }

    fn first_index_after(&self, anchor: DateTime<Local>, at: DateTime<Local>) -> Option<u64> {
        let mut step = self.estimate_index(anchor, at);
        while step > 0
            && self
                .shift(anchor, step - 1)
                .is_some_and(|candidate| candidate > at)
        {
            step -= 1;
        }
        loop {
            let candidate = self.shift(anchor, step)?;
            if candidate > at {
                return Some(step);
            }
            step = step.checked_add(1)?;
        }
    }

    /// The newest occurrence at or before `at`.
    pub fn occurrence_at_or_before(&self, at: DateTime<Local>) -> Option<DateTime<Local>> {
        let anchor = self.start_local()?;
        if at < anchor {
            return None;
        }
        if self.is_once() {
            return Some(anchor);
        }
        let next = self.first_index_after(anchor, at)?;
        if next == 0 {
            None
        } else {
            self.shift(anchor, next - 1)
        }
    }

    /// The next occurrence strictly after `at`.
    pub fn next_after(&self, at: DateTime<Local>) -> Option<DateTime<Local>> {
        let anchor = self.start_local()?;
        if self.is_once() {
            return (anchor > at).then_some(anchor);
        }
        if at < anchor {
            return Some(anchor);
        }
        let next = self.first_index_after(anchor, at)?;
        self.shift(anchor, next)
    }

    /// Whether this instant is the task's one-minute firing window and it has
    /// not already run for that occurrence.
    pub fn due(&self, now: DateTime<Local>, last_run_unix: u64, finished: bool) -> bool {
        if finished {
            return false;
        }
        let Some(occurrence) = self.occurrence_at_or_before(now) else {
            return false;
        };
        let occurrence_unix = occurrence.timestamp();
        if occurrence_unix < 0 {
            return false;
        }
        let now_unix = now.timestamp();
        now_unix >= occurrence_unix
            && now_unix < occurrence_unix.saturating_add(60)
            && last_run_unix < occurrence_unix as u64
    }

    /// The schedule instant the page should show as the next run.
    pub fn next_action_at(
        &self,
        now: DateTime<Local>,
        last_run_unix: u64,
        finished: bool,
    ) -> Option<DateTime<Local>> {
        if finished {
            return None;
        }
        if let Some(occurrence) = self.occurrence_at_or_before(now) {
            let occurrence_unix = occurrence.timestamp();
            if occurrence_unix >= 0
                && now.timestamp() >= occurrence_unix
                && now.timestamp() < occurrence_unix.saturating_add(60)
                && last_run_unix < occurrence_unix as u64
            {
                return Some(occurrence);
            }
        }
        self.next_after(now)
    }

    /// A one-time task whose minute passed without ever running.
    pub fn missed(&self, now: DateTime<Local>, last_run_unix: u64) -> bool {
        if !self.is_once() || last_run_unix != 0 {
            return false;
        }
        let Some(anchor) = self.start_local() else {
            return false;
        };
        now.timestamp() >= anchor.timestamp().saturating_add(60)
    }
}

pub fn parse_start(value: &str) -> Result<NaiveDateTime, String> {
    let text = value.trim();
    if text.is_empty() {
        return Err("开始时间不能为空".to_owned());
    }
    for format in [
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%d %H:%M:%S",
    ] {
        if let Ok(parsed) = NaiveDateTime::parse_from_str(text, format) {
            let minute = parsed
                .with_second(0)
                .and_then(|value| value.with_nanosecond(0))
                .ok_or_else(|| "开始时间无效".to_owned())?;
            return Ok(minute);
        }
    }
    Err(format!("开始时间格式无效: {value}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(year, month, day, hour, minute, second)
            .single()
            .expect("local time")
    }

    #[test]
    fn a_once_schedule_fires_only_inside_its_minute() {
        let schedule = ScheduleSpec::parse("once", "2026-03-02T12:00", 0, "").unwrap();
        assert!(schedule.due(at(2026, 3, 2, 12, 0, 5), 0, false));
        assert!(!schedule.due(at(2026, 3, 2, 12, 0, 5), u64::MAX, false));
        assert!(!schedule.due(at(2026, 3, 2, 12, 1, 0), 0, false));
        assert!(!schedule.due(at(2026, 3, 2, 12, 0, 5), 0, true));
        assert!(schedule.missed(at(2026, 3, 2, 12, 2, 0), 0));
        assert!(!schedule.missed(at(2026, 3, 2, 12, 0, 30), 0));
        assert_eq!(
            schedule.next_action_at(at(2026, 3, 2, 11, 0, 0), 0, false),
            Some(at(2026, 3, 2, 12, 0, 0))
        );
        assert_eq!(
            schedule.next_action_at(at(2026, 3, 2, 12, 0, 5), 0, false),
            Some(at(2026, 3, 2, 12, 0, 0))
        );
        assert_eq!(
            schedule.next_action_at(at(2026, 3, 2, 12, 2, 0), 0, false),
            None
        );
        assert_eq!(
            schedule.next_action_at(at(2026, 3, 2, 12, 2, 0), 0, true),
            None
        );
    }

    #[test]
    fn recurring_cycles_start_at_the_chosen_time() {
        let daily = ScheduleSpec::parse("recurring", "2026-03-02T09:30", 1, "day").unwrap();
        let now = at(2026, 3, 2, 9, 29, 0);
        assert_eq!(
            daily.next_action_at(now, 0, false),
            Some(at(2026, 3, 2, 9, 30, 0))
        );
        assert!(!daily.due(now, 0, false));
        assert!(daily.due(at(2026, 3, 2, 9, 30, 10), 0, false));
        assert_eq!(
            daily.next_after(at(2026, 3, 2, 9, 30, 10)),
            Some(at(2026, 3, 3, 9, 30, 0))
        );
        assert!(!daily.due(at(2026, 3, 2, 9, 31, 0), 0, false));

        let weekly = ScheduleSpec::parse("recurring", "2026-03-02T09:30", 1, "week").unwrap();
        assert_eq!(
            weekly.next_after(at(2026, 3, 2, 9, 30, 10)),
            Some(at(2026, 3, 9, 9, 30, 0))
        );

        let custom = ScheduleSpec::parse("recurring", "2026-03-02T09:30", 10, "day").unwrap();
        assert_eq!(
            custom.next_after(at(2026, 3, 2, 9, 30, 10)),
            Some(at(2026, 3, 12, 9, 30, 0))
        );
    }

    #[test]
    fn month_and_quarter_cycles_keep_the_anchor_day() {
        let monthly = ScheduleSpec::parse("recurring", "2026-01-31T08:00", 1, "month").unwrap();
        assert_eq!(
            monthly.next_after(at(2026, 2, 1, 0, 0, 0)),
            Some(at(2026, 2, 28, 8, 0, 0))
        );
        assert_eq!(
            monthly.next_after(at(2026, 3, 1, 0, 0, 0)),
            Some(at(2026, 3, 31, 8, 0, 0))
        );
        let quarter = ScheduleSpec::parse("recurring", "2026-01-15T10:00", 3, "month").unwrap();
        assert_eq!(
            quarter.next_after(at(2026, 1, 16, 0, 0, 0)),
            Some(at(2026, 4, 15, 10, 0, 0))
        );
        assert_eq!(
            quarter.occurrence_at_or_before(at(2026, 7, 15, 10, 0, 30)),
            Some(at(2026, 7, 15, 10, 0, 0))
        );
    }

    #[test]
    fn a_past_once_schedule_is_refused() {
        let now = at(2026, 3, 2, 12, 2, 0);
        let past = ScheduleSpec::parse("once", "2026-03-02T12:00", 0, "").unwrap();
        assert!(past.validate(now).is_err());
        let current = ScheduleSpec::parse("once", "2026-03-02T12:02", 0, "").unwrap();
        assert!(current.validate(now).is_ok());
        let future = ScheduleSpec::parse("once", "2026-03-03T12:00", 0, "").unwrap();
        assert!(future.validate(now).is_ok());
    }

    #[test]
    fn invalid_schedule_fields_are_refused() {
        assert!(ScheduleSpec::parse("sometimes", "2026-03-02T09:30", 1, "day").is_err());
        assert!(ScheduleSpec::parse("recurring", "2026-03-02T09:30", 0, "day").is_err());
        assert!(ScheduleSpec::parse("recurring", "2026-03-02T09:30", 1, "year").is_err());
        assert!(ScheduleSpec::parse("once", "bad", 0, "").is_err());
    }
}
