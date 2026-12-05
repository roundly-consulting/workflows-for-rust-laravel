//! The opening-hours bridge (`opening-hours` feature, the PHP `Bridges\OpeningHours`): the
//! `opening_hours:<name>` calendars count business time against an owner's opening hours.

use std::sync::Arc;

use laravel::time::civil::Date;
use laravel::time::tz::TimeZone;
use laravel::time::{SignedDuration, Timestamp};
use opening_hours_for_rust_laravel::values::LocalDate;
use opening_hours_for_rust_laravel::{OpeningHours, OpeningHoursError, opening_hours};
use package_toolkit_for_rust_laravel::reference::ModelRef;

use crate::calendars::{BusinessCalendar, CalendarRegistry, CountsBusinessTime};
use crate::error::WorkflowsError;

/// A business calendar backed by opening hours (the PHP `OpeningHoursCalendar`).
#[derive(Debug, Clone)]
pub struct OpeningHoursCalendar {
    hours: OpeningHours,
}

impl OpeningHoursCalendar {
    /// The calendar over `hours`.
    #[must_use]
    pub const fn new(hours: OpeningHours) -> Self {
        Self { hours }
    }
}

fn never_open(error: OpeningHoursError) -> WorkflowsError {
    match error {
        OpeningHoursError::OpenTimeNotFound { search_days } => {
            WorkflowsError::BusinessCalendarNeverOpen { days: search_days }
        }
        other => WorkflowsError::Framework(other.into()),
    }
}

impl BusinessCalendar for OpeningHoursCalendar {
    fn timezone(&self) -> TimeZone {
        self.hours.timezone().clone()
    }

    fn is_business_day(&self, date: Date) -> bool {
        self.hours.is_open_on_date(LocalDate::from_civil(date))
    }

    fn is_open_at(&self, instant: Timestamp) -> bool {
        self.hours.is_open_at(instant)
    }

    fn next_open(&self, instant: Timestamp) -> Option<Timestamp> {
        if self.is_open_at(instant) {
            return Some(instant);
        }
        self.hours.next_open(Some(instant), None).map(|at| at.timestamp())
    }

    fn next_close(&self, instant: Timestamp) -> Option<Timestamp> {
        self.hours.next_close(Some(instant), None).map(|at| at.timestamp())
    }

    fn counts_business_time(&self) -> Option<&dyn CountsBusinessTime> {
        Some(self)
    }
}

impl CountsBusinessTime for OpeningHoursCalendar {
    fn add_business_days(&self, from: Timestamp, days: i64) -> Result<Timestamp, WorkflowsError> {
        self.hours
            .add_open_days(from, days)
            .map(|at| at.timestamp())
            .map_err(never_open)
    }

    fn add_business_time(&self, from: Timestamp, seconds: i64) -> Result<Timestamp, WorkflowsError> {
        self.hours
            .add_open_time(from, SignedDuration::from_secs(seconds))
            .map(|at| at.timestamp())
            .map_err(never_open)
    }
}

/// The owner a calendar reads: the definition's, else the bound
/// [`ResolvesCalendarOwner`](crate::contracts::ResolvesCalendarOwner)'s.
async fn owner(owner: Option<ModelRef>) -> Option<ModelRef> {
    match owner {
        Some(owner) => Some(owner),
        None => match crate::contracts::calendar_owner().await {
            Some(resolver) => resolver.calendar_owner().await,
            None => None,
        },
    }
}

/// Whether `owner` has the calendar `name`; a lookup failure is an error (PHP lets it throw), so
/// a step retries it instead of failing for good with `calendar_missing`.
async fn has(name: &str, owner: Option<&ModelRef>) -> Result<bool, WorkflowsError> {
    let Some(owner) = owner else {
        return Ok(false);
    };
    let api = opening_hours().await.map_err(WorkflowsError::Framework)?;
    api.has(owner, Some(name))
        .await
        .map_err(|error| WorkflowsError::Framework(error.into()))
}

/// Registers the `opening_hours:` prefix.
pub(crate) fn register(calendars: &CalendarRegistry) {
    calendars.register_prefix(
        "opening_hours",
        Arc::new(|name, owner_ref, _zone| {
            Box::pin(async move {
                let owner = owner(owner_ref).await;
                let unknown = || WorkflowsError::UnknownCalendar {
                    calendar: format!("opening_hours:{name}"),
                    suggestion: None,
                };
                let Some(owner) = owner else {
                    return Err(unknown());
                };
                if !has(&name, Some(&owner)).await? {
                    return Err(unknown());
                }
                let api = opening_hours().await.map_err(WorkflowsError::Framework)?;
                let hours = api
                    .hours(&owner, Some(&name))
                    .await
                    .map_err(|error| WorkflowsError::Framework(error.into()))?;
                Ok(Some(
                    Arc::new(OpeningHoursCalendar::new(hours)) as Arc<dyn BusinessCalendar>
                ))
            })
        }),
        Arc::new(|name, owner_ref| {
            Box::pin(async move {
                let owner = owner(owner_ref).await;
                // Publish-time existence: a failed lookup reads as missing.
                has(&name, owner.as_ref()).await.unwrap_or(false)
            })
        }),
    );
}
