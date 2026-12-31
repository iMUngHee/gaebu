//! What each Schedule command asks for. The CLI builds these from its
//! arguments and MCP decodes them from JSON, so the rules see one shape.

use super::{DispatchSpec, PmRef};
use serde::{Deserialize, Deserializer};
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddItem {
    pub title: String,
    pub scope: Vec<String>,
    pub owner_bu: Option<String>,
    pub priority: Option<u16>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    pub pm_ref: Option<PmRef>,
    pub expected_revision: Option<u64>,
}

/// Only the fields present change. For the doubly optional ones the inner
/// `None` clears the value.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateItem {
    pub item: String,
    pub title: Option<String>,
    pub scope: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    pub owner_bu: Option<Option<String>>,
    pub priority: Option<u16>,
    pub depends_on: Option<Vec<String>>,
    #[serde(default, deserialize_with = "present")]
    pub pm_ref: Option<Option<PmRef>>,
    pub expected_revision: Option<u64>,
}

/// Keep `null` apart from an absent field.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Only a new request may omit scope. A stored manifest always carries the
/// exact paths approved at dispatch, even when replayed after a restart.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchBrief {
    intent: String,
    outcome: String,
    #[serde(default, deserialize_with = "present")]
    scope: Option<Vec<String>>,
    decision_rights: String,
    escalate_on: Vec<String>,
    done_criteria: String,
    plan_ref: Option<String>,
    exec_root: Option<String>,
    source_quote: Option<String>,
}

impl DispatchBrief {
    /// Put a paragraph after the intent. The manifest keeps the joined text,
    /// so a blank one changes nothing.
    pub fn add(&mut self, text: &str) {
        let text = text.trim();
        if !text.is_empty() {
            self.intent = format!("{}\n\n{text}", self.intent.trim_end());
        }
    }

    pub(super) fn resolve(&self, item_scope: &[String]) -> crate::Result<DispatchSpec> {
        Ok(DispatchSpec {
            intent: self.intent.clone(),
            outcome: self.outcome.clone(),
            scope: crate::scope::normalize_list(self.scope.as_deref().unwrap_or(item_scope))?,
            decision_rights: self.decision_rights.clone(),
            escalate_on: self.escalate_on.clone(),
            done_criteria: self.done_criteria.clone(),
            plan_ref: self.plan_ref.clone(),
            exec_root: self.exec_root.clone(),
            source_quote: self.source_quote.clone(),
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchItem {
    pub item: String,
    #[serde(default, deserialize_with = "present")]
    pub key: Option<String>,
    pub assignee: String,
    pub spec: DispatchBrief,
    /// The retired attempt this one replaces, by token.
    pub predecessor: Option<String>,
    pub expected_revision: Option<u64>,
}

/// Which committed attempts to materialize; all of them by default.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reconcile {
    pub item: Option<String>,
    pub token: Option<String>,
}

/// Retire or abandon one attempt.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndAttempt {
    pub item: String,
    pub token: String,
    pub reason: String,
    pub expected_revision: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompleteItem {
    pub item: String,
    pub evidence: String,
    pub expected_revision: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CancelItem {
    pub item: String,
    pub reason: String,
    pub expected_revision: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveHistory {
    #[serde(default)]
    pub heal: bool,
    pub expected_revision: Option<u64>,
}

/// Exactly one of `to` and `withdraw`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub to: Option<String>,
    #[serde(default)]
    pub withdraw: bool,
}

/// Exactly one of `team` and `path`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Adopt {
    pub team: Option<String>,
    pub path: Option<PathBuf>,
    pub evidence: Option<String>,
    #[serde(default)]
    pub explicit: bool,
}
