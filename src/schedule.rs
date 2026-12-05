//! A native five-field cron subset and the schedule presets (the PHP `CronExpression` and
//! `Presets`). Times are local wall-clock times in the schedule's zone.

use laravel::time::{ToSpan, ZonedDateTime};
use serde_json::{Map, Value};

/// A cron token outside the supported subset.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("Unsupported cron token [{token}].")]
pub struct InvalidCron {
    /// The offending token.
    pub token: String,
}

impl InvalidCron {
    fn new(token: impl Into<String>) -> Self {
        Self { token: token.into() }
    }
}

const MACROS: &[(&str, &str)] = &[
    ("@hourly", "0 * * * *"),
    ("@daily", "0 0 * * *"),
    ("@midnight", "0 0 * * *"),
    ("@weekly", "0 0 * * 0"),
    ("@monthly", "0 0 1 * *"),
    ("@yearly", "0 0 1 1 *"),
    ("@annually", "0 0 1 1 *"),
];
const MONTHS: &[(&str, i64)] = &[
    ("JAN", 1),
    ("FEB", 2),
    ("MAR", 3),
    ("APR", 4),
    ("MAY", 5),
    ("JUN", 6),
    ("JUL", 7),
    ("AUG", 8),
    ("SEP", 9),
    ("OCT", 10),
    ("NOV", 11),
    ("DEC", 12),
];
const DAYS: &[(&str, i64)] = &[
    ("SUN", 0),
    ("MON", 1),
    ("TUE", 2),
    ("WED", 3),
    ("THU", 4),
    ("FRI", 5),
    ("SAT", 6),
];
const NAMES: &[&str] = &[
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC", "SUN", "MON", "TUE", "WED",
    "THU", "FRI", "SAT",
];

/// A parsed cron expression: `*`, `a`, `a-b`, `*/n`, `a-b/n` and lists; month and day names;
/// `0` and `7` are Sunday; the `@hourly` … `@yearly` macros. When both day fields are restricted
/// either may match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronExpression {
    /// The expression as given.
    pub expression: String,
    minutes: Vec<i64>,
    hours: Vec<i64>,
    days: Vec<i64>,
    months: Vec<i64>,
    weekdays: Vec<i64>,
    days_restricted: bool,
    weekdays_restricted: bool,
}

impl CronExpression {
    /// Parses an expression.
    pub fn parse(expression: &str) -> Result<Self, InvalidCron> {
        let normalized = expression.split_whitespace().collect::<Vec<_>>().join(" ");
        let lower = normalized.to_lowercase();
        let normalized = MACROS
            .iter()
            .find(|(name, _)| *name == lower)
            .map_or(normalized, |(_, cron)| (*cron).to_owned());
        if normalized.starts_with('@') {
            return Err(InvalidCron::new(normalized));
        }
        let fields: Vec<&str> = normalized.split(' ').collect();
        let [minute, hour, day, month, weekday] = fields.as_slice() else {
            return Err(InvalidCron::new(normalized));
        };
        let mut weekdays: Vec<i64> = field(weekday, 0, 7, DAYS)?
            .into_iter()
            .map(|day| if day == 7 { 0 } else { day })
            .collect();
        weekdays.sort_unstable();
        weekdays.dedup();
        Ok(Self {
            expression: expression.to_owned(),
            minutes: field(minute, 0, 59, &[])?,
            hours: field(hour, 0, 23, &[])?,
            days: field(day, 1, 31, &[])?,
            months: field(month, 1, 12, MONTHS)?,
            weekdays,
            days_restricted: *day != "*",
            weekdays_restricted: *weekday != "*",
        })
    }

    /// Whether the expression parses.
    #[must_use]
    pub fn is_valid(expression: &str) -> bool {
        Self::parse(expression).is_ok()
    }

    /// Whether the local minute matches.
    #[must_use]
    pub fn matches(&self, local: &ZonedDateTime) -> bool {
        self.minutes.contains(&i64::from(local.minute()))
            && self.hours.contains(&i64::from(local.hour()))
            && self.months.contains(&i64::from(local.month()))
            && self.matches_day(local)
    }

    /// The first matching minute strictly after `after` (local), within `max_days`.
    #[must_use]
    pub fn next_after(&self, after: &ZonedDateTime, max_days: i64) -> Option<ZonedDateTime> {
        let limit = after.checked_add(max_days.days()).ok()?;
        let mut cursor = start_of_minute(after)?.checked_add(1.minute()).ok()?;
        while cursor <= limit {
            if !self.months.contains(&i64::from(cursor.month())) {
                cursor = start_of_month(&cursor)?.checked_add(1.month()).ok()?;
                cursor = start_of_month(&cursor)?;
                continue;
            }
            if !self.matches_day(&cursor) {
                cursor = cursor.start_of_day().ok()?.checked_add(1.day()).ok()?;
                continue;
            }
            if !self.hours.contains(&i64::from(cursor.hour())) {
                cursor = match next_in(&self.hours, i64::from(cursor.hour())) {
                    None => cursor.start_of_day().ok()?.checked_add(1.day()).ok()?,
                    Some(hour) => set_time(&cursor, hour, 0)?,
                };
                continue;
            }
            if !self.minutes.contains(&i64::from(cursor.minute())) {
                cursor = match next_in(&self.minutes, i64::from(cursor.minute())) {
                    None => start_of_hour(&cursor)?.checked_add(1.hour()).ok()?,
                    Some(minute) => set_time(&cursor, i64::from(cursor.hour()), minute)?,
                };
                continue;
            }
            return Some(cursor);
        }
        None
    }

    /// The last matching minute at or before `before` (local) and after `since`.
    #[must_use]
    pub fn previous_before(&self, before: &ZonedDateTime, since: &ZonedDateTime) -> Option<ZonedDateTime> {
        let mut found = None;
        let mut cursor = since.clone();
        loop {
            let seconds = (before.timestamp().as_second() - cursor.timestamp().as_second()).abs();
            let days = (seconds + 86_399) / 86_400;
            let Some(next) = self.next_after(&cursor, (days + 1).max(1)) else {
                break;
            };
            if next > *before {
                break;
            }
            found = Some(next.clone());
            cursor = next;
        }
        found
    }

    fn matches_day(&self, local: &ZonedDateTime) -> bool {
        let day = self.days.contains(&i64::from(local.day()));
        let weekday = self
            .weekdays
            .contains(&i64::from(local.weekday().to_sunday_zero_offset()));
        if self.days_restricted && self.weekdays_restricted {
            return day || weekday;
        }
        day && weekday
    }
}

fn next_in(values: &[i64], current: i64) -> Option<i64> {
    values.iter().copied().find(|value| *value > current)
}

fn start_of_minute(at: &ZonedDateTime) -> Option<ZonedDateTime> {
    at.with().second(0).subsec_nanosecond(0).build().ok()
}

fn start_of_hour(at: &ZonedDateTime) -> Option<ZonedDateTime> {
    at.with().minute(0).second(0).subsec_nanosecond(0).build().ok()
}

fn start_of_month(at: &ZonedDateTime) -> Option<ZonedDateTime> {
    at.with()
        .day(1)
        .hour(0)
        .minute(0)
        .second(0)
        .subsec_nanosecond(0)
        .build()
        .ok()
}

fn set_time(at: &ZonedDateTime, hour: i64, minute: i64) -> Option<ZonedDateTime> {
    at.with()
        .hour(i8::try_from(hour).ok()?)
        .minute(i8::try_from(minute).ok()?)
        .second(0)
        .subsec_nanosecond(0)
        .build()
        .ok()
}

fn field(field: &str, min: i64, max: i64, names: &[(&str, i64)]) -> Result<Vec<i64>, InvalidCron> {
    let mut values = Vec::new();
    for part in field.split(',') {
        let upper = part.to_uppercase();
        let has_special = upper.contains(['L', 'W', '#', '?']);
        let starts_with_name = NAMES.iter().any(|name| upper.starts_with(name));
        if part.is_empty() || (has_special && !starts_with_name) {
            return Err(InvalidCron::new(if part.is_empty() { field } else { part }));
        }
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, number(step, part)?),
            None => (part, 1),
        };
        if step < 1 {
            return Err(InvalidCron::new(part));
        }
        let (low, high) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            (value(a, names, part)?, value(b, names, part)?)
        } else {
            let low = value(range, names, part)?;
            (low, if step > 1 { max } else { low })
        };
        if low < min || high > max || low > high {
            return Err(InvalidCron::new(part));
        }
        let mut current = low;
        while current <= high {
            values.push(current);
            current += step;
        }
    }
    values.sort_unstable();
    values.dedup();
    Ok(values)
}

fn value(token: &str, names: &[(&str, i64)], part: &str) -> Result<i64, InvalidCron> {
    let upper = token.to_uppercase();
    if let Some((_, number)) = names.iter().find(|(name, _)| *name == upper) {
        return Ok(*number);
    }
    number(token, part)
}

fn number(token: &str, part: &str) -> Result<i64, InvalidCron> {
    if (1..=2).contains(&token.len()) && token.chars().all(|c| c.is_ascii_digit()) {
        return token.parse().map_err(|_| InvalidCron::new(part));
    }
    Err(InvalidCron::new(part))
}

/// Compiles a preset `{every: day|weekday|week|month|hour|minutes, at?: "HH:MM", day?, interval?}`
/// to cron.
pub fn compile_preset(preset: &Map<String, Value>) -> Result<String, InvalidCron> {
    let every = preset.get("every");
    let at = preset.get("at").and_then(Value::as_str).unwrap_or("00:00");
    let time = at
        .split_once(':')
        .filter(|(hour, minute)| {
            hour.len() == 2 && minute.len() == 2 && hour.chars().chain(minute.chars()).all(|c| c.is_ascii_digit())
        })
        .and_then(|(hour, minute)| Some((hour.parse::<i64>().ok()?, minute.parse::<i64>().ok()?)))
        .filter(|(hour, minute)| *hour <= 23 && *minute <= 59);
    let Some((hour, minute)) = time else {
        return Err(InvalidCron::new(at));
    };
    let int = |key: &str| {
        preset
            .get(key)
            .filter(|value| value.is_i64() || value.is_u64())
            .and_then(Value::as_i64)
    };
    let day = int("day");
    let interval = int("interval");
    match every.and_then(Value::as_str) {
        Some("minutes") => match interval {
            Some(interval) if (1..=59).contains(&interval) => Ok(format!("*/{interval} * * * *")),
            _ => Err(InvalidCron::new("interval")),
        },
        Some("hour") => Ok(format!("{minute} * * * *")),
        Some("day") => Ok(format!("{minute} {hour} * * *")),
        Some("weekday") => Ok(format!("{minute} {hour} * * 1-5")),
        Some("week") => Ok(match day {
            Some(day) if (0..=6).contains(&day) => format!("{minute} {hour} * * {day}"),
            _ => format!("{minute} {hour} * * 1"),
        }),
        Some("month") => Ok(match day {
            Some(day) if (1..=31).contains(&day) => format!("{minute} {hour} {day} * *"),
            _ => format!("{minute} {hour} 1 * *"),
        }),
        Some(other) => Err(InvalidCron::new(other)),
        None => Err(InvalidCron::new("every")),
    }
}
