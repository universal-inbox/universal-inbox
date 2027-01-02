//! What a write did: whether it created, changed or left a value as it was.

use universal_inbox::notification::Notification;

/// The outcome of an update.
#[derive(Debug, PartialEq)]
pub struct UpdateStatus<T> {
    /// Whether the update changed the value.
    pub updated: bool,
    /// The value after the update, or `None` when there was nothing to update.
    pub result: Option<T>,
}

impl<T> UpdateStatus<T> {
    /// The value, when the update changed it.
    pub fn changed_value(&self) -> Option<&T> {
        self.result.as_ref().filter(|_| self.updated)
    }
}

/// The outcome of an upsert.
#[derive(Debug, Clone)]
pub enum UpsertStatus<T: Clone> {
    /// The value did not exist.
    Created(T),
    /// The value existed and changed.
    Updated {
        /// The value before the upsert.
        old: T,
        /// The value after the upsert.
        new: T,
    },
    /// The value existed and is the same.
    Untouched(T),
}

impl<T: Clone> UpsertStatus<T> {
    /// The value, when the upsert created or updated it.
    pub fn changed_value(&self) -> Option<&T> {
        match self {
            UpsertStatus::Created(inner) | UpsertStatus::Updated { new: inner, .. } => Some(inner),
            UpsertStatus::Untouched(_) => None,
        }
    }

    /// The value after the upsert.
    pub fn value(self: UpsertStatus<T>) -> T {
        match self {
            UpsertStatus::Created(inner)
            | UpsertStatus::Updated { new: inner, .. }
            | UpsertStatus::Untouched(inner) => inner,
        }
    }

    /// The value after the upsert, by reference.
    pub fn value_ref(self: &UpsertStatus<T>) -> &T {
        match self {
            UpsertStatus::Created(inner)
            | UpsertStatus::Updated { new: inner, .. }
            | UpsertStatus::Untouched(inner) => inner,
        }
    }

    /// The value, when the upsert created or updated it.
    pub fn modified_value(self: UpsertStatus<T>) -> Option<T> {
        match self {
            UpsertStatus::Created(inner) | UpsertStatus::Updated { new: inner, .. } => Some(inner),
            UpsertStatus::Untouched(_) => None,
        }
    }

    /// The value by reference, when the upsert created or updated it.
    pub fn modified_value_ref(self: &UpsertStatus<T>) -> Option<&T> {
        match self {
            UpsertStatus::Created(inner) | UpsertStatus::Updated { new: inner, .. } => Some(inner),
            UpsertStatus::Untouched(_) => None,
        }
    }

    /// Whether the upsert created or updated the value.
    pub fn is_modified(&self) -> bool {
        matches!(
            self,
            UpsertStatus::Created(_) | UpsertStatus::Updated { .. }
        )
    }
}

/// What saving a notification from an event did.
#[derive(Debug)]
pub enum NotificationEventOutcome {
    /// The event is about nothing to notify (eg. a thread the user cannot see), with a
    /// low-cardinality reason.
    Skipped(&'static str),
    /// The item the event is about did not change: the notification was left as is.
    ItemUnchanged,
    /// The notification was upserted.
    Saved(UpsertStatus<Box<Notification>>),
}
