use serde_json::{Value, json};

/// What one wake pass did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WakeReport {
    /// Timers fired.
    pub timers: i64,
    /// Retries released.
    pub retries: i64,
    /// Timeouts fired.
    pub timeouts: i64,
    /// Condition polls.
    pub polls: i64,
    /// Escalations fired.
    pub escalations: i64,
    /// Scheduled instances started.
    pub schedules: i64,
    /// Stale claims and expired leases reclaimed.
    pub reclaimed: i64,
    /// Lost work requeued.
    pub requeued: i64,
}

impl WakeReport {
    /// The PHP twin's `toArray()` shape.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "timers": self.timers,
            "retries": self.retries,
            "timeouts": self.timeouts,
            "polls": self.polls,
            "escalations": self.escalations,
            "schedules": self.schedules,
            "reclaimed": self.reclaimed,
            "requeued": self.requeued,
        })
    }
}

/// What a reclaim pass did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReclaimReport {
    /// Stale wait and escalation claims released.
    pub claims: i64,
    /// Expired step leases failed.
    pub leases: i64,
    /// Lost work requeued.
    pub requeued: i64,
}
