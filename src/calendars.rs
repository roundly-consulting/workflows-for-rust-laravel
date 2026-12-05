//! Business calendars and business-time arithmetic (the PHP `BusinessCalendar`,
//! `CountsBusinessTime`, `WeekdayCalendar`, `BusinessClock` and `CalendarRegistry`).

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use laravel::time::Timestamp;
use laravel::time::civil::Date;
use laravel::time::tz::TimeZone;
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::config::WorkflowsConfig;
use crate::error::WorkflowsError;
use crate::time::{self, Duration};

/// A boxed, sendable future.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Business time for delays and escalations ("2 business days"). Open intervals are
/// half-open: an instant exactly at a close counts as closed.
pub trait BusinessCalendar: Send + Sync {
    /// The calendar's zone.
    fn timezone(&self) -> TimeZone;

    /// Whether the local date is a business day.
    fn is_business_day(&self, date: Date) -> bool;

    /// Whether the calendar is open at the instant.
    fn is_open_at(&self, instant: Timestamp) -> bool;

    /// The next open instant at or after `instant` (`instant` itself when open), `None` when
    /// none follows within the calendar's search window.
    fn next_open(&self, instant: Timestamp) -> Option<Timestamp>;

    /// The next close strictly after `instant` while it is open, `None` for "never closes".
    fn next_close(&self, instant: Timestamp) -> Option<Timestamp>;

    /// The calendar's own business-time arithmetic, when it counts it itself (opening hours);
    /// `None` lets the package's [`BusinessClock`] walk its open intervals.
    fn counts_business_time(&self) -> Option<&dyn CountsBusinessTime> {
        None
    }
}

/// Business-time arithmetic a calendar does itself.
pub trait CountsBusinessTime: Send + Sync {
    /// The same local wall-clock time on the n-th business date strictly after `from`'s local
    /// date (Fri 15:00 + 2 → Tue 15:00); a repeated time takes its first occurrence.
    fn add_business_days(&self, from: Timestamp, days: i64) -> Result<Timestamp, WorkflowsError>;

    /// The instant `seconds` of open time after `from`, jumping over closed time.
    fn add_business_time(&self, from: Timestamp, seconds: i64) -> Result<Timestamp, WorkflowsError>;
}

/// The built-in `weekdays` calendar: every configured weekday is open all day, in the version's
/// zone. No holidays.
#[derive(Debug, Clone)]
pub struct WeekdayCalendar {
    zone: TimeZone,
    weekdays: Vec<i8>,
    search_days: i64,
}

impl WeekdayCalendar {
    /// A calendar open on the ISO `weekdays` (1 = Monday) in `zone`.
    #[must_use]
    pub fn new(zone: &str, weekdays: Vec<i8>, search_days: i64) -> Self {
        Self {
            zone: time::zone(zone),
            weekdays,
            search_days,
        }
    }

    fn local_date(&self, instant: Timestamp) -> Date {
        instant.to_zoned_datetime(self.zone.clone()).date()
    }

    fn start_of(&self, date: Date) -> Option<Timestamp> {
        date.to_zoned_datetime(self.zone.clone())
            .ok()
            .map(|zoned| zoned.timestamp())
    }
}

impl BusinessCalendar for WeekdayCalendar {
    fn timezone(&self) -> TimeZone {
        self.zone.clone()
    }

    fn is_business_day(&self, date: Date) -> bool {
        self.weekdays.contains(&date.weekday().to_monday_one_offset())
    }

    fn is_open_at(&self, instant: Timestamp) -> bool {
        self.is_business_day(self.local_date(instant))
    }

    fn next_open(&self, instant: Timestamp) -> Option<Timestamp> {
        if self.is_open_at(instant) {
            return Some(instant);
        }
        let mut day = self.local_date(instant);
        for _ in 0..self.search_days {
            day = day.tomorrow().ok()?;
            if self.is_business_day(day) {
                return self.start_of(day);
            }
        }
        None
    }

    fn next_close(&self, instant: Timestamp) -> Option<Timestamp> {
        if !self.is_open_at(instant) {
            return None;
        }
        self.start_of(self.local_date(instant).tomorrow().ok()?)
    }
}

/// Business-time arithmetic over any [`BusinessCalendar`], bounded by
/// `WORKFLOWS_BUSINESS_TIME_MAX_SEARCH_DAYS`.
pub struct BusinessClock<'a> {
    calendar: &'a dyn BusinessCalendar,
}

impl fmt::Debug for BusinessClock<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("BusinessClock").finish_non_exhaustive()
    }
}

impl<'a> BusinessClock<'a> {
    /// A clock over `calendar`.
    #[must_use]
    pub fn new(calendar: &'a dyn BusinessCalendar) -> Self {
        Self { calendar }
    }
}

impl CountsBusinessTime for BusinessClock<'_> {
    fn add_business_days(&self, from: Timestamp, days: i64) -> Result<Timestamp, WorkflowsError> {
        if days <= 0 {
            return Ok(from);
        }
        let zone = self.calendar.timezone();
        let local = from.to_zoned_datetime(zone.clone());
        let mut date = local.date();
        let max = WorkflowsConfig::current().business_max_search_days.get();
        let mut found = 0;
        for _ in 0..max {
            date = date
                .tomorrow()
                .map_err(|_| WorkflowsError::BusinessCalendarNeverOpen { days: max })?;
            if self.calendar.is_business_day(date) {
                found += 1;
                if found == days {
                    let target = date.to_datetime(local.time());
                    return time::local(target, &zone)
                        .map(|zoned| time::second(zoned.timestamp()))
                        .ok_or(WorkflowsError::BusinessCalendarNeverOpen { days: max });
                }
            }
        }
        Err(WorkflowsError::BusinessCalendarNeverOpen { days: max })
    }

    fn add_business_time(&self, from: Timestamp, seconds: i64) -> Result<Timestamp, WorkflowsError> {
        if seconds <= 0 {
            return Ok(from);
        }
        let max = WorkflowsConfig::current().business_max_search_days.get();
        let never = || WorkflowsError::BusinessCalendarNeverOpen { days: max };
        let limit = add_seconds(from, max.saturating_mul(86_400));
        let mut cursor = time::second(from);
        let mut remaining = seconds;
        while remaining > 0 {
            if cursor > limit {
                return Err(never());
            }
            if !self.calendar.is_open_at(cursor) {
                let next = self.calendar.next_open(cursor).ok_or_else(never)?;
                if next <= cursor && !self.calendar.is_open_at(next) {
                    return Err(never());
                }
                cursor = time::second(next);
                continue;
            }
            let Some(close) = self.calendar.next_close(cursor) else {
                return Ok(add_seconds(cursor, remaining));
            };
            let available = (close.as_second() - cursor.as_second()).max(0);
            if available == 0 {
                cursor = add_seconds(cursor, 1);
                continue;
            }
            let chunk = remaining.min(available);
            cursor = add_seconds(cursor, chunk);
            remaining -= chunk;
        }
        Ok(cursor)
    }
}

fn add_seconds(instant: Timestamp, seconds: i64) -> Timestamp {
    instant
        .checked_add(laravel::time::SignedDuration::from_secs(seconds))
        .unwrap_or(Timestamp::MAX)
}

/// Resolves a host calendar for an owner and the version zone.
pub type CalendarResolver = Arc<
    dyn Fn(Option<ModelRef>, String) -> BoxFuture<'static, Result<Arc<dyn BusinessCalendar>, WorkflowsError>>
        + Send
        + Sync,
>;

/// Resolves a prefixed calendar (`opening_hours:<name>`) for an owner and zone.
pub type PrefixResolver = Arc<
    dyn Fn(
            String,
            Option<ModelRef>,
            String,
        ) -> BoxFuture<'static, Result<Option<Arc<dyn BusinessCalendar>>, WorkflowsError>>
        + Send
        + Sync,
>;

/// Whether a prefixed calendar exists for an owner.
pub type PrefixExists = Arc<dyn Fn(String, Option<ModelRef>) -> BoxFuture<'static, bool> + Send + Sync>;

#[derive(Default)]
struct CalendarEntries {
    calendars: BTreeMap<String, CalendarResolver>,
    order: Vec<String>,
    prefixes: Vec<(String, PrefixResolver, PrefixExists)>,
}

/// The business calendars a graph may name: `weekdays`, host calendars registered by name and
/// prefix resolvers bridges add (`opening_hours:<name>`).
#[derive(Clone, Default)]
pub struct CalendarRegistry {
    entries: Arc<RwLock<CalendarEntries>>,
}

impl fmt::Debug for CalendarRegistry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CalendarRegistry")
            .field("names", &self.names())
            .finish()
    }
}

impl CalendarRegistry {
    /// Registers a host calendar: `resolver` receives the owner and the version zone.
    pub fn register<F, Fut>(&self, name: &str, resolver: F) -> &Self
    where
        F: Fn(Option<ModelRef>, String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Arc<dyn BusinessCalendar>, WorkflowsError>> + Send + 'static,
    {
        let resolver: CalendarResolver = Arc::new(move |owner, zone| Box::pin(resolver(owner, zone)));
        if let Ok(mut entries) = self.entries.write() {
            if !entries.calendars.contains_key(name) {
                entries.order.push(name.to_owned());
            }
            entries.calendars.insert(name.to_owned(), resolver);
        }
        self
    }

    /// Registers a prefix resolver (bridges).
    #[doc(hidden)]
    pub fn register_prefix(&self, prefix: &str, resolve: PrefixResolver, exists: PrefixExists) -> &Self {
        if let Ok(mut entries) = self.entries.write() {
            entries.prefixes.retain(|(known, _, _)| known != prefix);
            entries.prefixes.push((prefix.to_owned(), resolve, exists));
        }
        self
    }

    /// The calendar `name` for `owner` in `zone`.
    pub async fn find(
        &self,
        name: &str,
        owner: Option<&ModelRef>,
        zone: &str,
    ) -> Result<Arc<dyn BusinessCalendar>, WorkflowsError> {
        if name == "weekdays" {
            let config = WorkflowsConfig::current();
            return Ok(Arc::new(WeekdayCalendar::new(
                zone,
                config.business_weekdays.0.clone(),
                config.business_max_search_days.get(),
            )));
        }
        let (calendar, prefixes) = {
            let entries = self
                .entries
                .read()
                .map_err(|_| WorkflowsError::usage("calendar registry poisoned"))?;
            (entries.calendars.get(name).cloned(), entries.prefixes.clone())
        };
        if let Some(resolver) = calendar {
            return resolver(owner.cloned(), zone.to_owned()).await;
        }
        for (prefix, resolve, _) in &prefixes {
            if let Some(rest) = name.strip_prefix(&format!("{prefix}:"))
                && let Some(calendar) = resolve(rest.to_owned(), owner.cloned(), zone.to_owned()).await?
            {
                return Ok(calendar);
            }
        }
        let known: Vec<String> = std::iter::once("weekdays".to_owned())
            .chain(self.registered())
            .collect();
        Err(WorkflowsError::UnknownCalendar {
            calendar: name.to_owned(),
            suggestion: crate::support::closest(name, known.iter().map(String::as_str)),
        })
    }

    /// Whether `name` resolves for `owner` (publish validation).
    pub async fn has(&self, name: &str, owner: Option<&ModelRef>) -> bool {
        if name == "weekdays" {
            return true;
        }
        let prefixes = match self.entries.read() {
            Ok(entries) if entries.calendars.contains_key(name) => return true,
            Ok(entries) => entries.prefixes.clone(),
            Err(_) => return false,
        };
        for (prefix, _, exists) in &prefixes {
            if let Some(rest) = name.strip_prefix(&format!("{prefix}:")) {
                return exists(rest.to_owned(), owner.cloned()).await;
            }
        }
        false
    }

    /// Whether the name is owner-specific (cleared on template import).
    #[must_use]
    pub fn is_owner_specific(&self, name: &str) -> bool {
        self.entries.read().is_ok_and(|entries| {
            entries
                .prefixes
                .iter()
                .any(|(prefix, _, _)| name.starts_with(&format!("{prefix}:")))
        })
    }

    fn registered(&self) -> Vec<String> {
        self.entries
            .read()
            .map(|entries| entries.order.clone())
            .unwrap_or_default()
    }

    /// Every name: `weekdays`, host names, then `<prefix>:*`.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        let mut names = vec!["weekdays".to_owned()];
        if let Ok(entries) = self.entries.read() {
            names.extend(entries.order.iter().cloned());
            names.extend(entries.prefixes.iter().map(|(prefix, _, _)| format!("{prefix}:*")));
        }
        names
    }
}

/// The instant a duration after `from` lands on: calendar units on the wall clock in `zone`,
/// business units through the named calendar (`default_calendar`, else `weekdays`).
pub async fn add_duration(
    duration: &Duration,
    from: Timestamp,
    zone: &str,
    default_calendar: Option<&str>,
    owner: Option<&ModelRef>,
) -> Result<Timestamp, WorkflowsError> {
    if !duration.is_business() {
        return Ok(duration.add_calendar(from, &time::zone(zone)));
    }
    let name = duration.calendar.as_deref().or(default_calendar).unwrap_or("weekdays");
    let calendar = crate::registry::calendars().await.find(name, owner, zone).await?;
    let fallback = BusinessClock::new(calendar.as_ref());
    let clock: &dyn CountsBusinessTime = calendar.counts_business_time().unwrap_or(&fallback);
    match duration.unit {
        crate::enums::DurationUnit::BusinessDays => clock.add_business_days(from, duration.amount),
        crate::enums::DurationUnit::BusinessHours => {
            clock.add_business_time(from, duration.amount.saturating_mul(3600))
        }
        _ => clock.add_business_time(from, duration.amount.saturating_mul(60)),
    }
}
