//! Status-only outbox for explicitly watched requests. No user content.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Copy, Clone, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Task,
    Session,
    Live,
}
impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Session => "session",
            Self::Live => "live",
        }
    }
}

#[derive(Debug, Copy, Clone, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Subscribe {
        kind: Kind,
        request_id: Uuid,
    },
    Unsubscribe {
        kind: Kind,
        request_id: Uuid,
    },
    List {
        #[serde(default)]
        after: u64,
    },
    Ack {
        event_id: Uuid,
    },
}
impl Command {
    pub fn validate(self) -> crate::Result<()> {
        let valid = match self {
            Self::Subscribe { request_id, .. } | Self::Unsubscribe { request_id, .. } => {
                !request_id.is_nil()
            }
            Self::Ack { event_id } => !event_id.is_nil(),
            Self::List { after } => after <= i64::MAX as u64,
        };
        if valid {
            Ok(())
        } else {
            Err(crate::MeshError::input(
                "invalid event identifier or cursor",
            ))
        }
    }
}
