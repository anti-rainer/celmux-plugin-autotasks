// Copyright (c) 2026 anti-rainer
// SPDX-License-Identifier: MIT

//! A small cron parser: five fields (`minute hour day month weekday`) or six
//! fields with a leading seconds field.
//!
//! Lists, ranges, steps, month and weekday names are accepted. A task stores
//! the expression as typed; this module answers whether a local instant
//! matches and what the next matching instant is.

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone, Timelike};

const MONTH_NAMES: [(&str, u32); 12] = [
    ("jan", 1),
    ("feb", 2),
    ("mar", 3),
    ("apr", 4),
    ("may", 5),
    ("jun", 6),
    ("jul", 7),
    ("aug", 8),
    ("sep", 9),
    ("oct", 10),
    ("nov", 11),
    ("dec", 12),
];

const WEEKDAY_NAMES: [(&str, u32); 7] = [
    ("sun", 0),
    ("mon", 1),
    ("tue", 2),
    ("wed", 3),
    ("thu", 4),
    ("fri", 5),
    ("sat", 6),
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Field {
    bits: u64,
}

impl Field {
    fn contains(&self, value: u32) -> bool {
        value < 64 && (self.bits & (1_u64 << value)) != 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cron {
    expr: String,
    seconds: Option<Field>,
    minutes: Field,
    hours: Field,
    days: Field,
    months: Field,
    weekdays: Field,
    days_star: bool,
    weekdays_star: bool,
}

impl Cron {
    pub fn parse(expr: &str) -> Result<Self, String> {
        let text = expr.trim();
        if text.is_empty() {
            return Err("cron 表达式不能为空".to_owned());
        }
        let fields: Vec<&str> = text.split_whitespace().collect();
        let (seconds, rest) = match fields.len() {
            5 => (None, &fields[..]),
            6 => {
                let seconds = parse_field(fields[0], 0, 59, None)?;
                (Some(seconds.0), &fields[1..])
            }
            count => {
                return Err(format!("cron 表达式需要 5 段或 6 段，当前 {count} 段"));
            }
        };
        let (minutes, _) = parse_field(rest[0], 0, 59, None)?;
        let (hours, _) = parse_field(rest[1], 0, 23, None)?;
        let (days, days_star) = parse_field(rest[2], 1, 31, None)?;
        let (months, _) = parse_field(rest[3], 1, 12, Some(&MONTH_NAMES))?;
        let (weekdays, weekdays_star) = parse_field(rest[4], 0, 7, Some(&WEEKDAY_NAMES))?;
        Ok(Self {
            expr: text.to_owned(),
            seconds,
            minutes,
            hours,
            days,
            months,
            weekdays,
            days_star,
            weekdays_star,
        })
    }

    #[cfg(test)]
    pub fn has_seconds(&self) -> bool {
        self.seconds.is_some()
    }

    pub fn matches(&self, at: DateTime<Local>) -> bool {
        if !self.months.contains(at.month()) {
            return false;
        }
        if !self.date_matches(at) {
            return false;
        }
        if !self.hours.contains(at.hour()) || !self.minutes.contains(at.minute()) {
            return false;
        }
        if let Some(seconds) = &self.seconds {
            return seconds.contains(at.second());
        }
        true
    }

    /// Whether this instant should fire, given the last time the task ran.
    ///
    /// A five-field expression fires once per matching minute; a six-field one
    /// fires once per matching second. The comparison is against the stored
    /// last run so a restart inside the same minute does not ring twice.
    pub fn due(&self, at: DateTime<Local>, last_run_unix: u64) -> bool {
        if !self.matches(at) {
            return false;
        }
        let now = at.timestamp().max(0) as u64;
        if self.seconds.is_some() {
            now != last_run_unix
        } else {
            now / 60 != last_run_unix / 60
        }
    }

    pub fn next_after(&self, after: DateTime<Local>) -> Option<DateTime<Local>> {
        let limit = after + Duration::days(366 * 5);
        let mut current = match self.seconds {
            Some(_) => {
                let truncated = after.with_nanosecond(0)?;
                truncated + Duration::seconds(1)
            }
            None => {
                let truncated = after.with_second(0)?.with_nanosecond(0)?;
                truncated + Duration::minutes(1)
            }
        };
        while current <= limit {
            if !self.months.contains(current.month()) {
                current = start_of_next_month(current)?;
                continue;
            }
            if !self.date_matches(current) {
                current = start_of_next_day(current)?;
                continue;
            }
            if !self.hours.contains(current.hour()) {
                current = start_of_next_hour(current)?;
                continue;
            }
            if !self.minutes.contains(current.minute()) {
                current = start_of_next_minute(current)?;
                continue;
            }
            if let Some(seconds) = &self.seconds
                && !seconds.contains(current.second())
            {
                current += Duration::seconds(1);
                continue;
            }
            return Some(current);
        }
        None
    }

    fn date_matches(&self, at: DateTime<Local>) -> bool {
        let day = at.day();
        let weekday = at.weekday().num_days_from_sunday();
        let dom = self.days.contains(day);
        let dow = self.weekdays.contains(weekday);
        if self.days_star && self.weekdays_star {
            true
        } else if self.days_star {
            dow
        } else if self.weekdays_star {
            dom
        } else {
            dom || dow
        }
    }
}

fn parse_field(
    raw: &str,
    min: u32,
    max: u32,
    names: Option<&[(&str, u32)]>,
) -> Result<(Field, bool), String> {
    let text = raw.trim();
    if text.is_empty() {
        return Err("cron 字段为空".to_owned());
    }
    let star = text == "*" || text == "?";
    let mut bits = 0_u64;
    for item in text.split(',') {
        let item = item.trim();
        if item.is_empty() {
            return Err(format!("cron 字段无效: {raw}"));
        }
        let (base, step) = match item.split_once('/') {
            Some((base, step)) => {
                let step = step
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|step| *step > 0)
                    .ok_or_else(|| format!("cron 步长无效: {item}"))?;
                (base.trim(), step)
            }
            None => (item, 1),
        };
        let (start, end) = if base == "*" || base == "?" {
            (min, max)
        } else if let Some((left, right)) = base.split_once('-') {
            (
                parse_value(left, min, max, names)?,
                parse_value(right, min, max, names)?,
            )
        } else {
            let value = parse_value(base, min, max, names)?;
            (value, value)
        };
        if start > end {
            return Err(format!("cron 范围起点大于终点: {item}"));
        }
        let mut value = start;
        while value <= end {
            bits |= 1_u64 << canonical(max, value);
            value += step;
        }
    }
    if bits == 0 {
        return Err(format!("cron 字段无效: {raw}"));
    }
    Ok((Field { bits }, star))
}

fn parse_value(
    raw: &str,
    min: u32,
    max: u32,
    names: Option<&[(&str, u32)]>,
) -> Result<u32, String> {
    let text = raw.trim().to_ascii_lowercase();
    let value = if let Ok(number) = text.parse::<u32>() {
        number
    } else if let Some((_, value)) = names.unwrap_or(&[]).iter().find(|(name, _)| *name == text) {
        *value
    } else {
        return Err(format!("cron 取值无效: {raw}"));
    };
    // Sunday is accepted as both 0 and 7.
    if max == 7 && value == 7 {
        return Ok(7);
    }
    if value < min || value > max {
        return Err(format!("cron 取值超出范围 {min}-{max}: {raw}"));
    }
    Ok(value)
}

fn canonical(max: u32, value: u32) -> u32 {
    if max == 7 && value == 7 { 0 } else { value }
}

fn start_of_next_minute(at: DateTime<Local>) -> Option<DateTime<Local>> {
    let base = at.with_second(0)?.with_nanosecond(0)?;
    Some(base + Duration::minutes(1))
}

fn start_of_next_hour(at: DateTime<Local>) -> Option<DateTime<Local>> {
    let base = at.with_minute(0)?.with_second(0)?.with_nanosecond(0)?;
    Some(base + Duration::hours(1))
}

fn start_of_next_day(at: DateTime<Local>) -> Option<DateTime<Local>> {
    let date = at.date_naive().succ_opt()?;
    local_midnight(date)
}

fn start_of_next_month(at: DateTime<Local>) -> Option<DateTime<Local>> {
    let (year, month) = if at.month() == 12 {
        (at.year() + 1, 1)
    } else {
        (at.year(), at.month() + 1)
    };
    let date = NaiveDate::from_ymd_opt(year, month, 1)?;
    local_midnight(date)
}

fn local_midnight(date: NaiveDate) -> Option<DateTime<Local>> {
    let naive = date.and_hms_opt(0, 0, 0)?;
    Local.from_local_datetime(&naive).earliest()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(
        year: i32,
        month: u32,
        day: u32,
        hour: u32,
        minute: u32,
        second: u32,
    ) -> DateTime<Local> {
        Local
            .with_ymd_and_hms(year, month, day, hour, minute, second)
            .single()
            .expect("local instant")
    }

    #[test]
    fn a_daily_expression_matches_its_minute_and_finds_the_next_day() {
        let cron = Cron::parse("0 9 * * *").unwrap();
        let at = local(2026, 3, 2, 9, 0, 0);
        assert!(cron.matches(at));
        assert!(!cron.matches(local(2026, 3, 2, 9, 1, 0)));
        let next = cron.next_after(local(2026, 3, 2, 9, 0, 0)).unwrap();
        assert_eq!(
            next.format("%Y-%m-%d %H:%M:%S").to_string(),
            "2026-03-03 09:00:00"
        );
        let next = cron.next_after(local(2026, 3, 2, 8, 59, 30)).unwrap();
        assert_eq!(
            next.format("%Y-%m-%d %H:%M:%S").to_string(),
            "2026-03-02 09:00:00"
        );
    }

    #[test]
    fn lists_ranges_steps_and_names_work() {
        let cron = Cron::parse("*/15 8-10 * jan-mar mon-fri").unwrap();
        assert!(cron.matches(local(2026, 1, 5, 8, 15, 0)));
        assert!(!cron.matches(local(2026, 1, 5, 8, 20, 0)));
        assert!(cron.matches(local(2026, 2, 9, 10, 45, 0)));
        assert!(!cron.matches(local(2026, 4, 6, 8, 15, 0)));
        assert!(!cron.matches(local(2026, 1, 4, 8, 15, 0)));
    }

    #[test]
    fn a_six_field_expression_uses_seconds() {
        let cron = Cron::parse("*/10 * * * * *").unwrap();
        assert!(cron.has_seconds());
        assert!(cron.matches(local(2026, 3, 2, 12, 0, 20)));
        assert!(!cron.matches(local(2026, 3, 2, 12, 0, 25)));
        let next = cron.next_after(local(2026, 3, 2, 12, 0, 20)).unwrap();
        assert_eq!(next.format("%H:%M:%S").to_string(), "12:00:30");
    }

    #[test]
    fn a_five_field_task_fires_once_per_minute() {
        let cron = Cron::parse("* * * * *").unwrap();
        let at = local(2026, 3, 2, 12, 0, 5);
        let first = at.timestamp() as u64;
        assert!(cron.due(at, first - 60));
        // A second run inside the same matching minute is suppressed.
        assert!(!cron.due(at, first - 1));
        assert!(!cron.due(at, first));
    }

    #[test]
    fn sunday_is_both_zero_and_seven() {
        let cron = Cron::parse("0 0 * * 7").unwrap();
        assert!(cron.matches(local(2026, 3, 1, 0, 0, 0)));
        assert!(!cron.matches(local(2026, 3, 2, 0, 0, 0)));
    }

    #[test]
    fn day_of_month_and_weekday_are_combined_with_or() {
        let cron = Cron::parse("0 0 13 * 5").unwrap();
        assert!(cron.matches(local(2026, 3, 6, 0, 0, 0)));
        assert!(cron.matches(local(2026, 3, 13, 0, 0, 0)));
        assert!(!cron.matches(local(2026, 3, 12, 0, 0, 0)));
    }

    #[test]
    fn malformed_expressions_are_refused() {
        for text in [
            "",
            "60 * * * *",
            "* * *",
            "* * * * * * *",
            "* * * * 9",
            "*/0 * * * *",
        ] {
            assert!(Cron::parse(text).is_err(), "{text}");
        }
    }
}
