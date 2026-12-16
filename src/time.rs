//! The package clock (UTC, whole seconds, honouring test time travel), ISO 8601 durations and
//! graph durations (the PHP `Clock`, `Durations` and `Duration`).

use std::fmt;
use std::str::FromStr;

pub use laravel::time::Timestamp;
use laravel::time::civil::{Date, DateTime};
use laravel::time::tz::TimeZone;
use laravel::time::{Span, ZonedDateTime};
use package_toolkit_for_rust_laravel::timezone;
use serde_json::Value;

use crate::enums::DurationUnit;

/// Now, in UTC, truncated to the second.
#[must_use]
pub fn now() -> Timestamp {
    second(laravel::now().timestamp())
}

/// `instant` truncated to the whole second.
#[must_use]
pub fn second(instant: Timestamp) -> Timestamp {
    Timestamp::from_second(instant.as_second()).unwrap_or(instant)
}

/// `instant` as `Y-m-d H:i:s` in UTC (the PHP `Clock::format`).
#[must_use]
pub fn stored(instant: Timestamp) -> String {
    instant
        .to_zoned_datetime(TimeZone::UTC)
        .strftime("%Y-%m-%d %H:%M:%S")
        .to_string()
}

/// `instant` as `2026-10-02T08:00:00+00:00` (PHP's `toIso8601String()` in UTC).
#[must_use]
pub fn iso(instant: Timestamp) -> String {
    instant
        .to_zoned_datetime(TimeZone::UTC)
        .strftime("%Y-%m-%dT%H:%M:%S+00:00")
        .to_string()
}

/// `instant` as `2026-10-02T10:00:00+02:00` in `zone`.
#[must_use]
pub fn iso_in(instant: Timestamp, zone: &TimeZone) -> String {
    instant
        .to_zoned_datetime(zone.clone())
        .strftime("%Y-%m-%dT%H:%M:%S%:z")
        .to_string()
}

/// The zone of a name PHP accepts (`DateTimeZone::listIdentifiers(ALL_WITH_BC)`, links such as
/// `US/Eastern` included), UTC when unknown. Read from the bundled IANA database when the host's
/// lacks it, so a link never computes as UTC on a host without them. Another spelling of a known
/// name (`europe/prague`) still resolves, as PHP's `new DateTimeZone` ignores case.
#[must_use]
pub fn zone(name: &str) -> TimeZone {
    resolve(name).unwrap_or(TimeZone::UTC)
}

/// The zone `name` resolves to, as PHP's `new DateTimeZone`: PHP's list first (bundled fallback),
/// then any spelling the tz database knows.
pub(crate) fn resolve(name: &str) -> Option<TimeZone> {
    timezone::get_with_bc(name).or_else(|| TimeZone::get(name).ok())
}

/// Whether `name` is an IANA zone PHP accepts: `UTC` or a canonical name, exactly as listed
/// (`Europe/London`, not `europe/london`, `US/Eastern` or `Etc/UTC`): the toolkit's copy of PHP's
/// `DateTimeZone::listIdentifiers()`.
#[must_use]
pub fn is_zone(name: &str) -> bool {
    timezone::is_valid(name)
}

/// Parses a date value: `Y-m-d H:i:s`, `Y-m-d`, or RFC 3339; a naive value is in `zone`.
#[must_use]
pub fn parse_in(text: &str, zone: &TimeZone) -> Option<Timestamp> {
    let text = text.trim();
    if let Ok(instant) = text.parse::<Timestamp>() {
        return Some(instant);
    }
    if let Ok(datetime) = DateTime::strptime("%Y-%m-%d %H:%M:%S", text) {
        return datetime
            .to_zoned_datetime(zone.clone())
            .ok()
            .map(|zoned| zoned.timestamp());
    }
    if let Ok(datetime) = DateTime::strptime("%Y-%m-%dT%H:%M:%S", text) {
        return datetime
            .to_zoned_datetime(zone.clone())
            .ok()
            .map(|zoned| zoned.timestamp());
    }
    if let Ok(datetime) = DateTime::strptime("%Y-%m-%d %H:%M", text) {
        return datetime
            .to_zoned_datetime(zone.clone())
            .ok()
            .map(|zoned| zoned.timestamp());
    }
    if let Ok(date) = Date::strptime("%Y-%m-%d", text) {
        return date.to_zoned_datetime(zone.clone()).ok().map(|zoned| zoned.timestamp());
    }
    None
}

/// Parses a stored UTC value (`Y-m-d H:i:s` or RFC 3339).
#[must_use]
pub fn parse(text: &str) -> Option<Timestamp> {
    parse_in(text, &TimeZone::UTC)
}

/// A local date-time in `zone`, a DST gap moved forward and a repeated time taking its first
/// occurrence (PHP's behaviour for wall-clock arithmetic).
#[must_use]
pub fn local(datetime: DateTime, zone: &TimeZone) -> Option<ZonedDateTime> {
    datetime.to_zoned_datetime(zone.clone()).ok()
}

/// An ISO 8601 calendar interval (`P2D`, `PT4H`, `-P1M`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IsoDuration {
    /// The text as given.
    pub raw: String,
    /// A leading `-`.
    pub negative: bool,
    /// Years.
    pub years: i64,
    /// Months.
    pub months: i64,
    /// Days (weeks × 7 included).
    pub days: i64,
    /// Hours.
    pub hours: i64,
    /// Minutes.
    pub minutes: i64,
    /// Seconds.
    pub seconds: i64,
}

impl IsoDuration {
    /// Parses the PHP `Durations::iso` subset: `P` + `nY nM nW nD` + optional `T nH nM nS`, at
    /// least one part, a leading `-` negating it.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let negative = value.starts_with('-');
        let spec = if negative { &value[1..] } else { value };
        let rest = spec.strip_prefix('P')?;
        if rest.is_empty() {
            return None;
        }
        let (date, time) = match rest.split_once('T') {
            Some((date, time)) => {
                if !time.starts_with(|c: char| c.is_ascii_digit()) {
                    return None;
                }
                (date, Some(time))
            }
            None => (rest, None),
        };
        let mut duration = Self {
            raw: value.to_owned(),
            negative,
            ..Self::default()
        };
        let mut weeks = 0;
        let mut days = 0;
        parse_parts(date, &['Y', 'M', 'W', 'D'], |unit, number| match unit {
            'Y' => duration.years = number,
            'M' => duration.months = number,
            'W' => weeks = number,
            _ => days = number,
        })?;
        if [duration.years, duration.months, weeks, days]
            .iter()
            .any(|part| *part > MAX_DURATION_PART)
        {
            return None;
        }
        duration.days = weeks.checked_mul(7)?.checked_add(days)?;
        if let Some(time) = time {
            parse_parts(time, &['H', 'M', 'S'], |unit, number| match unit {
                'H' => duration.hours = number,
                'M' => duration.minutes = number,
                _ => duration.seconds = number,
            })?;
            if [duration.hours, duration.minutes, duration.seconds]
                .iter()
                .any(|part| *part > MAX_DURATION_PART)
            {
                return None;
            }
        }
        Some(duration)
    }

    /// The length in seconds, months as 30 days and years as 365 (the config range checks).
    #[must_use]
    pub fn total_seconds(&self) -> i64 {
        let total = self
            .years
            .saturating_mul(365 * 86_400)
            .saturating_add(self.months.saturating_mul(30 * 86_400))
            .saturating_add(self.days.saturating_mul(86_400))
            .saturating_add(self.hours.saturating_mul(3600))
            .saturating_add(self.minutes.saturating_mul(60))
            .saturating_add(self.seconds);
        if self.negative { -total } else { total }
    }

    /// Longer than zero.
    #[must_use]
    pub fn is_positive(&self) -> bool {
        !self.negative && self.total_seconds() > 0
    }

    /// `from` plus the interval in `zone`: calendar parts on the wall clock without month
    /// overflow (Jan 31 + `P1M` = Feb 28/29), then exact hours, minutes and seconds. A result past
    /// the representable range is the far future (or past), never `from`: PHP's Carbon lands on a
    /// far date too.
    #[must_use]
    pub fn add_to(&self, from: Timestamp, zone: &TimeZone) -> Timestamp {
        let sign = if self.negative { -1 } else { 1 };
        let start = from.to_zoned_datetime(zone.clone());
        let result = (|| {
            let parts = [
                Span::new().try_years(sign * self.years),
                Span::new().try_months(sign * self.months),
                Span::new().try_days(sign * self.days),
                Span::new().try_hours(sign * self.hours),
                Span::new().try_minutes(sign * self.minutes),
                Span::new().try_seconds(sign * self.seconds),
            ];
            let mut local = start;
            for part in parts {
                local = local.checked_add(part.ok()?).ok()?;
            }
            Some(second(local.timestamp()))
        })();
        result.unwrap_or_else(|| beyond(sign))
    }

    /// `from` plus the interval in UTC.
    #[must_use]
    pub fn after(&self, from: Timestamp) -> Timestamp {
        self.add_to(from, &TimeZone::UTC)
    }

    /// `from` minus the interval in UTC.
    #[must_use]
    pub fn before(&self, from: Timestamp) -> Timestamp {
        let mut negated = self.clone();
        negated.negative = !self.negative;
        negated.add_to(from, &TimeZone::UTC)
    }

    /// The interval as a std duration (whole seconds, never negative).
    #[must_use]
    pub fn as_std(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.total_seconds().max(0).unsigned_abs())
    }
}

fn parse_parts(text: &str, units: &[char], mut set: impl FnMut(char, i64)) -> Option<()> {
    let mut digits = String::new();
    let mut allowed = units.iter();
    for character in text.chars() {
        if character.is_ascii_digit() {
            digits.push(character);
            continue;
        }
        if digits.is_empty() {
            return None;
        }
        // Units in order, each at most once.
        loop {
            let unit = allowed.next()?;
            if *unit == character {
                break;
            }
        }
        set(character, digits.parse().ok()?);
        digits.clear();
    }
    digits.is_empty().then_some(())
}

impl FromStr for IsoDuration {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value.trim()).ok_or_else(|| format!("expected an ISO-8601 duration such as PT5M, got [{value}]"))
    }
}

impl From<&str> for IsoDuration {
    /// A default written in code.
    ///
    /// # Panics
    ///
    /// On an invalid default: a bug in the package.
    fn from(value: &str) -> Self {
        value.parse().unwrap_or_else(|error| panic!("{error}"))
    }
}

impl fmt::Display for IsoDuration {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.raw)
    }
}

/// A graph duration: an ISO 8601 interval, or an amount of a unit (business units included),
/// optionally on a named business calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Duration {
    /// The ISO text, when given as one.
    pub iso: Option<String>,
    /// The amount.
    pub amount: i64,
    /// The unit.
    pub unit: DurationUnit,
    /// The business calendar.
    pub calendar: Option<String>,
}

impl Duration {
    /// Parses a graph value: an ISO string, or `{amount: int, unit, calendar?}`.
    #[must_use]
    pub fn parse(value: &Value) -> Option<Self> {
        if let Some(text) = value.as_str() {
            return IsoDuration::parse(text).map(|_| Self {
                iso: Some(text.to_owned()),
                amount: 0,
                unit: DurationUnit::Minutes,
                calendar: None,
            });
        }
        let object = value.as_object()?;
        let amount = object
            .get("amount")
            .filter(|amount| amount.is_i64() || amount.is_u64())?
            .as_i64()
            .filter(|amount| amount.abs() <= MAX_DURATION_PART)?;
        let unit = DurationUnit::from_value(object.get("unit")?.as_str()?)?;
        let calendar = match object.get("calendar") {
            None | Some(Value::Null) => None,
            Some(Value::String(name)) if !name.is_empty() => Some(name.clone()),
            Some(_) => return None,
        };
        Some(Self {
            iso: None,
            amount,
            unit,
            calendar,
        })
    }

    /// Counts business time.
    #[must_use]
    pub fn is_business(&self) -> bool {
        self.iso.is_none() && self.unit.is_business()
    }

    /// Points backwards.
    #[must_use]
    pub fn is_negative(&self) -> bool {
        match &self.iso {
            Some(iso) => iso.starts_with('-'),
            None => self.amount < 0,
        }
    }

    /// Longer than zero.
    #[must_use]
    pub fn is_positive(&self) -> bool {
        match &self.iso {
            None => self.amount > 0,
            Some(iso) => IsoDuration::parse(iso).is_some_and(|interval| interval.is_positive()),
        }
    }

    /// `from` plus a calendar (non-business) duration in `zone`; past the representable range,
    /// the far future (or past).
    #[must_use]
    pub fn add_calendar(&self, from: Timestamp, zone: &TimeZone) -> Timestamp {
        if let Some(iso) = &self.iso {
            return IsoDuration::parse(iso).map_or(from, |interval| interval.add_to(from, zone));
        }
        let local = from.to_zoned_datetime(zone.clone());
        let amount = self.amount;
        let span = match self.unit {
            DurationUnit::Minutes => Span::new().try_minutes(amount),
            DurationUnit::Hours => Span::new().try_hours(amount),
            DurationUnit::Days => Span::new().try_days(amount),
            DurationUnit::Weeks => Span::new().try_weeks(amount),
            _ => Span::new().try_months(amount),
        };
        span.ok()
            .and_then(|span| local.checked_add(span).ok())
            .map_or_else(|| beyond(amount.signum()), |zoned| second(zoned.timestamp()))
    }
}

/// The largest part an ISO duration or an `{amount, unit}` duration may have: the graph schema's
/// cap, applied to every graph duration (escalation `after` and `{relative}` values included).
pub const MAX_DURATION_PART: i64 = 100_000;

/// The far end of time in the direction of `sign` (an out-of-range duration's instant).
fn beyond(sign: i64) -> Timestamp {
    if sign < 0 {
        second(Timestamp::MIN)
    } else {
        second(Timestamp::MAX)
    }
}
