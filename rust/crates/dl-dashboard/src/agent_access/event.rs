use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(super) const ISSUER: &str = "issuer";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Issue,
    Redeem,
    RedeemRejected,
    ValidateRejected,
    Finish,
    Expire,
    Kill,
    SwitchOn,
    Write,
    Reject,
    Reset,
}

impl Kind {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Issue => "issue",
            Self::Redeem => "redeem",
            Self::RedeemRejected => "redeem_rejected",
            Self::ValidateRejected => "validate_rejected",
            Self::Finish => "finish",
            Self::Expire => "expire",
            Self::Kill => "kill",
            Self::SwitchOn => "switch_on",
            Self::Write => "write",
            Self::Reject => "reject",
            Self::Reset => "reset",
        }
    }

    pub(super) fn parse(raw: &str) -> Option<Self> {
        serde_json::from_value(Value::String(raw.to_string())).ok()
    }

    pub(super) fn sent_by_services(self) -> bool {
        matches!(self, Self::Write | Self::Reject | Self::Reset)
    }
}

fn default_occurrences() -> i32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Event {
    pub event_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub agent_label: Option<String>,
    #[serde(default)]
    pub service: String,
    pub kind: Kind,
    pub at: DateTime<Utc>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub route: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub setting: Option<String>,
    #[serde(default)]
    pub old_value: Option<Value>,
    #[serde(default)]
    pub new_value: Option<Value>,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub entry_id: Option<String>,
    #[serde(default = "default_occurrences")]
    pub occurrences: i32,
}

impl Event {
    pub(super) fn issuer(kind: Kind, session_id: Option<&str>, at: DateTime<Utc>) -> Self {
        Self {
            event_id: uuid::Uuid::new_v4().to_string(),
            session_id: session_id.map(str::to_string),
            agent_label: None,
            service: ISSUER.to_string(),
            kind,
            at,
            method: None,
            route: None,
            target: None,
            setting: None,
            old_value: None,
            new_value: None,
            result: None,
            category: None,
            entry_id: None,
            occurrences: 1,
        }
    }
}
