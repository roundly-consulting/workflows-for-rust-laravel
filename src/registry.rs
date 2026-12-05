//! Container lookups that fall back to an empty default outside an app (a config read or API
//! use outside an app context never panics).

use crate::calendars::CalendarRegistry;

/// A registered container instance, or the default.
pub(crate) async fn instance<T: Clone + Default + Send + Sync + 'static>() -> T {
    if laravel::context::Context::current().is_none() {
        return T::default();
    }
    laravel::resolve::<T>()
        .await
        .map(|found| T::clone(&found))
        .unwrap_or_default()
}

/// The business calendars.
pub(crate) async fn calendars() -> CalendarRegistry {
    instance::<CalendarRegistry>().await
}
