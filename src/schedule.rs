// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! Human-facing schedules: a one-off date/time or a repeating cycle that
//! starts at a chosen date/time and can end on a chosen date/time.
//!
//! Stored values are minute-granular local wall-clock times, matching the
//! date-time input on the plugin page. An occurrence fires inside its own
//! minute. Missed occurrences are handled by the task's missed policy: skip
//! or run once as a catch-up. A recurring task may stop at an end time.

use chrono::{
    DateTime, Datelike, Days, Duration, Local, LocalResult, Months, NaiveDateTime, TimeZone,
    Timelike,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScheduleKind {
    Once,
    Recurring,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RepeatUnit {
    Minute,
    Hour,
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
    pub end: Option<NaiveDateTime>,
}

impl ScheduleSpec {
    pub fn parse(
        kind: &str,
        start_at: &str,
        repeat_every: u32,
        repeat_unit: &str,
        end_at: &str,
    ) -> Result<Self, String> {
        let kind = match kind.trim().to_ascii_lowercase().as_str() {
            "once" => ScheduleKind::Once,
            "recurring" => ScheduleKind::Recurring,
            _ => return Err("调度类型必须是 once 或 recurring".to_owned()),
        };
        let start = parse_start(start_at)?;
        let (every, unit, end) = match kind {
            ScheduleKind::Once => (0, RepeatUnit::Minute, None),
            ScheduleKind::Recurring => {
                if !(1..=10_000).contains(&repeat_every) {
                    return Err("循环周期次数必须在 1-10000 之间".to_owned());
                }
                let unit = match repeat_unit.trim().to_ascii_lowercase().as_str() {
                    "minute" => RepeatUnit::Minute,
                    "hour" => RepeatUnit::Hour,
                    "day" => RepeatUnit::Day,
                    "week" => RepeatUnit::Week,
                    "month" => RepeatUnit::Month,
                    _ => {
                        return Err(
                            "循环周期单位必须是 minute、hour、day、week 或 month".to_owned()
                        );
                    }
                };
                let end = if end_at.trim().is_empty() {
                    None
                } else {
                    Some(parse_start(end_at)?)
                };
                if let Some(end) = end
                    && end <= start
                {
                    return Err("结束时间必须晚于开始时间".to_owned());
                }
                (repeat_every, unit, end)
            }
        };
        Ok(Self {
            kind,
            start,
            every,
            unit,
            end,
        })
    }

    pub fn normalized_start(&self) -> String {
        self.start.format("%Y-%m-%dT%H:%M").to_string()
    }

    pub fn normalized_end(&self) -> String {
        self.end
            .map(|end| end.format("%Y-%m-%dT%H:%M").to_string())
            .unwrap_or_default()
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
            return Ok(());
        }
        if let Some(end) = self.end {
            let Some(end_local) = resolve_local(end) else {
                return Err("结束时间无效".to_owned());
            };
            if end_local.timestamp().saturating_add(60) <= now.timestamp() {
                return Err("结束时间已过".to_owned());
            }
        }
        Ok(())
    }

    fn start_local(&self) -> Option<DateTime<Local>> {
        resolve_local(self.start)
    }

    fn shift_local(&self, step: u64) -> Option<DateTime<Local>> {
        let units = step.checked_mul(u64::from(self.every))?;
        let naive = match self.unit {
            RepeatUnit::Minute => {
                let minutes = i64::try_from(units).ok()?;
                self.start.checked_add_signed(Duration::minutes(minutes))?
            }
            RepeatUnit::Hour => {
                let hours = i64::try_from(units).ok()?;
                self.start.checked_add_signed(Duration::hours(hours))?
            }
            RepeatUnit::Day => self.start.checked_add_days(Days::new(units))?,
            RepeatUnit::Week => self
                .start
                .checked_add_days(Days::new(units.checked_mul(7)?))?,
            RepeatUnit::Month => {
                let months = u32::try_from(units).ok()?;
                self.start.checked_add_months(Months::new(months))?
            }
        };
        if self.end.is_some_and(|end| naive > end) {
            return None;
        }
        resolve_local(naive)
    }

    fn estimate_index(&self, at: DateTime<Local>) -> u64 {
        let at_naive = at.naive_local();
        let elapsed = at_naive
            .signed_duration_since(self.start)
            .num_seconds()
            .max(0);
        let every = i64::from(self.every.max(1));
        match self.unit {
            RepeatUnit::Minute => (elapsed / (60 * every)).max(0) as u64,
            RepeatUnit::Hour => (elapsed / (3_600 * every)).max(0) as u64,
            RepeatUnit::Day => (elapsed / (86_400 * every)).max(0) as u64,
            RepeatUnit::Week => (elapsed / (604_800 * every)).max(0) as u64,
            RepeatUnit::Month => {
                let months = (i64::from(at_naive.year()) - i64::from(self.start.year())) * 12
                    + (i64::from(at_naive.month()) - i64::from(self.start.month()));
                (months.max(0) / every) as u64
            }
        }
    }

    fn first_index_after(&self, at: DateTime<Local>) -> Option<u64> {
        let mut step = self.estimate_index(at);
        while step > 0
            && self
                .shift_local(step - 1)
                .is_some_and(|candidate| candidate > at)
        {
            step -= 1;
        }
        loop {
            let candidate = self.shift_local(step)?;
            if candidate > at {
                return Some(step);
            }
            step = step.checked_add(1)?;
        }
    }

    fn latest_index_at_or_before(&self, at: DateTime<Local>) -> Option<u64> {
        let anchor = self.start_local()?;
        if at < anchor {
            return None;
        }
        let mut step = self.estimate_index(at);
        loop {
            match self.shift_local(step) {
                Some(candidate) if candidate > at => {
                    if step == 0 {
                        return None;
                    }
                    step -= 1;
                }
                Some(_) => {
                    if let Some(next) = self.shift_local(step.checked_add(1)?)
                        && next <= at
                    {
                        step = step.checked_add(1)?;
                    } else {
                        return Some(step);
                    }
                }
                None => {
                    if step == 0 {
                        return None;
                    }
                    step -= 1;
                }
            }
        }
    }

    /// The newest occurrence at or before `at`, bounded by the end time.
    pub fn occurrence_at_or_before(&self, at: DateTime<Local>) -> Option<DateTime<Local>> {
        let anchor = self.start_local()?;
        if self.is_once() {
            return (anchor <= at).then_some(anchor);
        }
        let limit = match self.end {
            Some(end) => {
                let end_local = resolve_local(end)?;
                if at > end_local { end_local } else { at }
            }
            None => at,
        };
        if limit < anchor {
            return None;
        }
        let step = self.latest_index_at_or_before(limit)?;
        self.shift_local(step)
    }

    /// The next occurrence strictly after `at`, bounded by the end time.
    pub fn next_after(&self, at: DateTime<Local>) -> Option<DateTime<Local>> {
        let anchor = self.start_local()?;
        if self.is_once() {
            return (anchor > at).then_some(anchor);
        }
        if at < anchor {
            return self.shift_local(0);
        }
        let next = self.first_index_after(at)?;
        self.shift_local(next)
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

    /// An occurrence whose firing minute has fully passed without a run.
    pub fn missed_occurrence(
        &self,
        now: DateTime<Local>,
        last_run_unix: u64,
        finished: bool,
    ) -> Option<DateTime<Local>> {
        if finished {
            return None;
        }
        let occurrence = self.occurrence_at_or_before(now)?;
        let occurrence_unix = occurrence.timestamp();
        if occurrence_unix < 0 || last_run_unix >= occurrence_unix as u64 {
            return None;
        }
        if now.timestamp() < occurrence_unix.saturating_add(60) {
            return None;
        }
        Some(occurrence)
    }

    /// A recurring schedule whose end time, including its final minute, has
    /// passed.
    pub fn expired(&self, now: DateTime<Local>) -> bool {
        if self.is_once() {
            return false;
        }
        let Some(end) = self.end else {
            return false;
        };
        let Some(end_local) = resolve_local(end) else {
            return false;
        };
        now.timestamp() >= end_local.timestamp().saturating_add(60)
    }
}

fn resolve_local(naive: NaiveDateTime) -> Option<DateTime<Local>> {
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(value) => Some(value),
        LocalResult::Ambiguous(earliest, _) => Some(earliest),
        LocalResult::None => {
            // Spring-forward gap: run the wall-clock occurrence at the first
            // valid local time after the gap instead of dropping the cycle.
            for minutes in 1..=180 {
                if let Some(value) = naive.checked_add_signed(Duration::minutes(minutes))
                    && let LocalResult::Single(value) | LocalResult::Ambiguous(value, _) =
                        Local.from_local_datetime(&value)
                {
                    return Some(value);
                }
            }
            None
        }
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
        let schedule = ScheduleSpec::parse("once", "2026-03-02T12:00", 0, "", "").unwrap();
        assert!(schedule.due(at(2026, 3, 2, 12, 0, 5), 0, false));
        assert!(!schedule.due(at(2026, 3, 2, 12, 0, 5), u64::MAX, false));
        assert!(!schedule.due(at(2026, 3, 2, 12, 1, 0), 0, false));
        assert!(!schedule.due(at(2026, 3, 2, 12, 0, 5), 0, true));
        assert_eq!(
            schedule.missed_occurrence(at(2026, 3, 2, 12, 2, 0), 0, false),
            Some(at(2026, 3, 2, 12, 0, 0))
        );
        assert_eq!(
            schedule.missed_occurrence(at(2026, 3, 2, 12, 0, 30), 0, false),
            None
        );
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
        let daily = ScheduleSpec::parse("recurring", "2026-03-02T09:30", 1, "day", "").unwrap();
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

        let weekly = ScheduleSpec::parse("recurring", "2026-03-02T09:30", 1, "week", "").unwrap();
        assert_eq!(
            weekly.next_after(at(2026, 3, 2, 9, 30, 10)),
            Some(at(2026, 3, 9, 9, 30, 0))
        );

        let custom = ScheduleSpec::parse("recurring", "2026-03-02T09:30", 10, "day", "").unwrap();
        assert_eq!(
            custom.next_after(at(2026, 3, 2, 9, 30, 10)),
            Some(at(2026, 3, 12, 9, 30, 0))
        );
    }

    #[test]
    fn minute_and_hour_cycles_keep_the_anchor_alignment() {
        let every_minute =
            ScheduleSpec::parse("recurring", "2026-03-02T09:00", 1, "minute", "").unwrap();
        assert_eq!(
            every_minute.next_after(at(2026, 3, 2, 9, 0, 30)),
            Some(at(2026, 3, 2, 9, 1, 0))
        );
        assert!(every_minute.due(at(2026, 3, 2, 9, 1, 5), 0, false));
        assert!(!every_minute.due(at(2026, 3, 2, 9, 1, 5), u64::MAX, false));

        let every_five =
            ScheduleSpec::parse("recurring", "2026-03-02T09:00", 5, "minute", "").unwrap();
        assert_eq!(
            every_five.next_after(at(2026, 3, 2, 9, 1, 0)),
            Some(at(2026, 3, 2, 9, 5, 0))
        );
        let every_two_hours =
            ScheduleSpec::parse("recurring", "2026-03-02T09:30", 2, "hour", "").unwrap();
        assert_eq!(
            every_two_hours.next_after(at(2026, 3, 2, 9, 30, 10)),
            Some(at(2026, 3, 2, 11, 30, 0))
        );
    }

    #[test]
    fn month_and_quarter_cycles_keep_the_anchor_day() {
        let monthly = ScheduleSpec::parse("recurring", "2026-01-31T08:00", 1, "month", "").unwrap();
        assert_eq!(
            monthly.next_after(at(2026, 2, 1, 0, 0, 0)),
            Some(at(2026, 2, 28, 8, 0, 0))
        );
        assert_eq!(
            monthly.next_after(at(2026, 3, 1, 0, 0, 0)),
            Some(at(2026, 3, 31, 8, 0, 0))
        );
        let quarter = ScheduleSpec::parse("recurring", "2026-01-15T10:00", 3, "month", "").unwrap();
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
    fn an_end_time_bounds_the_last_occurrence_and_expires_the_schedule() {
        let bounded = ScheduleSpec::parse(
            "recurring",
            "2026-03-02T09:00",
            1,
            "day",
            "2026-03-04T09:00",
        )
        .unwrap();
        assert_eq!(
            bounded.next_after(at(2026, 3, 3, 9, 0, 10)),
            Some(at(2026, 3, 4, 9, 0, 0))
        );
        assert_eq!(bounded.next_after(at(2026, 3, 4, 9, 0, 10)), None);
        assert_eq!(
            bounded.occurrence_at_or_before(at(2026, 3, 10, 0, 0, 0)),
            Some(at(2026, 3, 4, 9, 0, 0))
        );
        assert!(!bounded.expired(at(2026, 3, 4, 9, 0, 59)));
        assert!(bounded.expired(at(2026, 3, 4, 9, 1, 0)));
        assert!(bounded.due(at(2026, 3, 4, 9, 0, 10), 0, false));
        assert!(!bounded.due(at(2026, 3, 5, 9, 0, 10), 0, false));
        assert_eq!(
            bounded.next_action_at(at(2026, 3, 4, 9, 0, 10), 0, false),
            Some(at(2026, 3, 4, 9, 0, 0))
        );
        assert_eq!(
            bounded.next_action_at(at(2026, 3, 5, 9, 0, 10), 0, false),
            None
        );
    }

    #[test]
    fn a_recurring_missed_occurrence_is_detected_after_its_minute() {
        let daily = ScheduleSpec::parse("recurring", "2026-03-02T09:00", 1, "day", "").unwrap();
        assert_eq!(
            daily.missed_occurrence(at(2026, 3, 2, 9, 2, 0), 0, false),
            Some(at(2026, 3, 2, 9, 0, 0))
        );
        assert_eq!(
            daily.missed_occurrence(at(2026, 3, 2, 9, 0, 30), 0, false),
            None
        );
        assert_eq!(
            daily.missed_occurrence(
                at(2026, 3, 2, 9, 2, 0),
                at(2026, 3, 2, 9, 0, 0).timestamp() as u64,
                false
            ),
            None
        );
        assert_eq!(
            daily.missed_occurrence(at(2026, 3, 3, 9, 2, 0), 0, false),
            Some(at(2026, 3, 3, 9, 0, 0))
        );
        assert_eq!(
            daily.missed_occurrence(at(2026, 3, 2, 8, 0, 0), 0, false),
            None
        );
    }

    #[test]
    fn a_past_once_schedule_is_refused() {
        let now = at(2026, 3, 2, 12, 2, 0);
        let past = ScheduleSpec::parse("once", "2026-03-02T12:00", 0, "", "").unwrap();
        assert!(past.validate(now).is_err());
        let current = ScheduleSpec::parse("once", "2026-03-02T12:02", 0, "", "").unwrap();
        assert!(current.validate(now).is_ok());
        let future = ScheduleSpec::parse("once", "2026-03-03T12:00", 0, "", "").unwrap();
        assert!(future.validate(now).is_ok());
        let ended = ScheduleSpec::parse(
            "recurring",
            "2026-03-01T12:00",
            1,
            "day",
            "2026-03-02T11:00",
        )
        .unwrap();
        assert!(ended.validate(now).is_err());
        let active = ScheduleSpec::parse(
            "recurring",
            "2026-03-01T12:00",
            1,
            "day",
            "2026-03-02T12:02",
        )
        .unwrap();
        assert!(active.validate(now).is_ok());
    }

    #[test]
    fn invalid_schedule_fields_are_refused() {
        assert!(ScheduleSpec::parse("sometimes", "2026-03-02T09:30", 1, "day", "").is_err());
        assert!(ScheduleSpec::parse("recurring", "2026-03-02T09:30", 0, "day", "").is_err());
        assert!(ScheduleSpec::parse("recurring", "2026-03-02T09:30", 1, "year", "").is_err());
        assert!(ScheduleSpec::parse("once", "bad", 0, "", "").is_err());
        assert!(
            ScheduleSpec::parse(
                "recurring",
                "2026-03-02T09:30",
                1,
                "day",
                "2026-03-02T09:00"
            )
            .is_err()
        );
        assert!(
            ScheduleSpec::parse(
                "recurring",
                "2026-03-02T09:30",
                1,
                "day",
                "2026-03-02T09:30"
            )
            .is_err()
        );
    }

    #[test]
    fn quarter_and_week_units_keep_anchor_dates() {
        let quarter = ScheduleSpec::parse("recurring", "2026-01-31T08:00", 3, "month", "").unwrap();
        assert_eq!(
            quarter.next_after(at(2026, 1, 31, 8, 0, 10)),
            Some(at(2026, 4, 30, 8, 0, 0))
        );
        let fortnight =
            ScheduleSpec::parse("recurring", "2026-03-02T09:00", 2, "week", "").unwrap();
        assert_eq!(
            fortnight.next_after(at(2026, 3, 2, 9, 0, 10)),
            Some(at(2026, 3, 16, 9, 0, 0))
        );
    }
}
