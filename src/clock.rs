//! The source of the current time.

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp};
use std::sync::{Arc, Mutex, PoisonError};

/// Tells the time, either the real one or one that a simulation moves by hand.
#[derive(Debug, Clone)]
pub enum Clock {
    /// The system clock.
    System,
    /// A clock that only moves when [`Clock::advance_to`] is called. Clones share it.
    Manual(Arc<Mutex<Timestamp>>),
}

impl Clock {
    /// Creates a manual clock that starts at `start`.
    pub fn manual(start: Timestamp) -> Self {
        Self::Manual(Arc::new(Mutex::new(start)))
    }

    /// Returns the current time.
    pub fn now(&self) -> Timestamp {
        match self {
            Self::System => Timestamp::now(),
            Self::Manual(time) => *time.lock().unwrap_or_else(PoisonError::into_inner),
        }
    }

    /// Moves a manual clock forward to `time`. The system clock and earlier times are left alone.
    pub fn advance_to(&self, time: Timestamp) {
        if let Self::Manual(current) = self {
            let mut current = current.lock().unwrap_or_else(PoisonError::into_inner);
            *current = time.max(*current);
        }
    }
}

/// Returns a duration of `minutes`.
pub fn minutes(minutes: u32) -> SignedDuration {
    SignedDuration::from_mins(i64::from(minutes))
}

/// Returns `time` as local time for people.
pub fn local(time: Timestamp) -> String {
    let local = time.to_zoned_datetime(TimeZone::system());
    local.strftime("%Y-%m-%d %H:%M").to_string()
}
