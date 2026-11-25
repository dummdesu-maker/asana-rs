//! Due-date interpretation.
//!
//! Asana exposes two mutually exclusive due representations:
//! `due_at` (an instant, UTC) and `due_on` (a date, interpreted in the user's
//! local zone). Overdue is computed here, once, so the UI never needs timezone
//! knowledge of its own.

use chrono::{DateTime, NaiveDate, Utc};

/// Returns whether a task is overdue, given already-parsed inputs.
///
/// `today_local` is the user's local calendar date; `now` is the wall clock in
/// UTC. Tests inject both so the logic is deterministic.
pub fn is_overdue_at(
    completed: bool,
    due_on: Option<&str>,
    due_at: Option<&str>,
    now: DateTime<Utc>,
    today_local: NaiveDate,
) -> bool {
    if completed {
        return false;
    }

    if let Some(raw) = due_at.filter(|value| !value.is_empty())
        && let Ok(instant) = DateTime::parse_from_rfc3339(raw)
    {
        return instant.with_timezone(&Utc) < now;
    }

    if let Some(raw) = due_on.filter(|value| !value.is_empty())
        && let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d")
    {
        return date < today_local;
    }

    false
}

/// Convenience wrapper using the current wall clock.
pub fn is_overdue(completed: bool, due_on: Option<&str>, due_at: Option<&str>) -> bool {
    is_overdue_at(
        completed,
        due_on,
        due_at,
        Utc::now(),
        chrono::Local::now().date_naive(),
    )
}
