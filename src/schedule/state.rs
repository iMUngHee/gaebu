//! Where each Schedule item stands, judged from the document, the runtime
//! state and the session sightings.

use super::runtime::{dependencies_ready, dependency_complete, master, runtime_duty};
use super::*;
use crate::stage::{self, Stage};
use crate::{authz, store::Store};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemStage {
    Unassigned,
    DependencyWait,
    Ready,
    Dispatching,
    AwaitingAcceptance,
    Working,
    Blocked,
    Vacant,
    Review,
    Complete,
    Cancelled,
    Held,
    Unknown,
}

impl ItemStage {
    pub const ALL: [Self; 13] = [
        Self::Unassigned,
        Self::DependencyWait,
        Self::Ready,
        Self::Dispatching,
        Self::AwaitingAcceptance,
        Self::Working,
        Self::Blocked,
        Self::Vacant,
        Self::Review,
        Self::Complete,
        Self::Cancelled,
        Self::Held,
        Self::Unknown,
    ];

    /// The order in which a manager's next judgement is picked.
    pub const JUDGED_FIRST: [Self; 11] = [
        Self::Unknown,
        Self::Held,
        Self::Blocked,
        Self::Vacant,
        Self::Dispatching,
        Self::Review,
        Self::Ready,
        Self::Unassigned,
        Self::DependencyWait,
        Self::AwaitingAcceptance,
        Self::Working,
    ];

    /// Among an item's current attempts the first of these present is the
    /// item's stage; with no attempt the item is ready.
    const WORST_ATTEMPT_FIRST: [Self; 8] = [
        Self::Unknown,
        Self::Held,
        Self::Blocked,
        Self::Vacant,
        Self::Dispatching,
        Self::AwaitingAcceptance,
        Self::Working,
        Self::Review,
    ];

    /// The name JSON output carries.
    pub fn word(self) -> &'static str {
        match self {
            Self::Unassigned => "unassigned",
            Self::DependencyWait => "dependency_wait",
            Self::Ready => "ready",
            Self::Dispatching => "dispatching",
            Self::AwaitingAcceptance => "awaiting_acceptance",
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Vacant => "vacant",
            Self::Review => "review",
            Self::Complete => "complete",
            Self::Cancelled => "cancelled",
            Self::Held => "held",
            Self::Unknown => "unknown",
        }
    }

    /// Neither completed nor cancelled.
    pub fn is_live(self) -> bool {
        !matches!(self, Self::Complete | Self::Cancelled)
    }
}

/// What one dispatch of an item came to at runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttemptState {
    Duty(String, DutyStatus),
    /// Committed in the document with no runtime duty in the state.
    Unmaterialized,
    /// The document and the state disagree about it.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemState {
    pub id: String,
    pub stage: ItemStage,
    pub reasons: Vec<String>,
    /// The member who commands the owning bu, when it can act.
    pub master: Option<String>,
    /// One per dispatch, in document order.
    pub attempts: Vec<AttemptState>,
}

impl ItemState {
    pub fn has_open_duty(&self) -> bool {
        self.attempts
            .iter()
            .any(|a| matches!(a, AttemptState::Duty(_, status) if status.is_open()))
    }
}

/// The team's items in Schedule order; empty when it registered no Schedule.
pub fn item_states(store: &Store, st: &State, team: &str) -> Result<Vec<ItemState>> {
    let Some(registration) = st.schedules.get(team) else {
        return Ok(Vec::new());
    };
    store.read_current()?;
    let document = read_document(Path::new(&registration.path))?;
    let schedule = &document.schedule;
    if schedule.id != registration.schedule_id {
        return Err(conflict("schedule identity changed"));
    }
    Ok(in_order(schedule)
        .into_iter()
        .map(|item| item_state(store, st, team, schedule, item))
        .collect())
}

/// Items by priority, then id.
pub fn in_order(schedule: &Schedule) -> Vec<&Item> {
    let mut items: Vec<_> = schedule.items.iter().collect();
    items.sort_by(|a, b| (a.priority, &a.id).cmp(&(b.priority, &b.id)));
    items
}

pub fn item_state(
    store: &Store,
    st: &State,
    team: &str,
    schedule: &Schedule,
    item: &Item,
) -> ItemState {
    let master = master(st, team, item);
    let mut reasons = vec![];
    let stage = if item.cancellation.is_some() {
        ItemStage::Cancelled
    } else if item.completion.is_some() {
        ItemStage::Complete
    } else if let Some(hold) = &item.hold {
        reasons.push(hold.until.clone());
        ItemStage::Held
    } else if item.owner_bu.is_none() {
        reasons.push("choose an owner unit".into());
        ItemStage::Unassigned
    } else if let Err(error) = &master {
        reasons.push(error.message.clone());
        ItemStage::Unknown
    } else if !dependencies_ready(schedule, item) {
        reasons.extend(
            item.depends_on
                .iter()
                .filter(|id| !dependency_complete(schedule, id))
                .map(|id| format!("waiting for {id} acceptance")),
        );
        ItemStage::DependencyWait
    } else {
        attempted_stage(store, st, schedule, item, &mut reasons)
    };
    let attempts = item
        .dispatches
        .iter()
        .map(|dispatch| {
            if !matching_origin(st, team, &dispatch.assignee) {
                return AttemptState::Unknown;
            }
            match runtime_duty(st, schedule, item, dispatch) {
                Ok(Some(duty)) => AttemptState::Duty(duty.id.clone(), duty.status),
                Ok(None) => AttemptState::Unmaterialized,
                Err(_) => AttemptState::Unknown,
            }
        })
        .collect();
    ItemState {
        id: item.id.clone(),
        stage,
        reasons,
        master: master.ok().map(|m| m.id.clone()),
        attempts,
    }
}

/// The stage of an item that may run, from its unretired latest attempts.
fn attempted_stage(
    store: &Store,
    st: &State,
    schedule: &Schedule,
    item: &Item,
    reasons: &mut Vec<String>,
) -> ItemStage {
    let mut stages = vec![];
    for dispatch in latest_dispatches(item)
        .into_iter()
        .filter(|d| d.retired.is_none())
    {
        stages.push(match runtime_duty(st, schedule, item, dispatch) {
            Err(_) => ItemStage::Unknown,
            Ok(None) => ItemStage::Dispatching,
            Ok(Some(duty)) if duty.status == DutyStatus::Done => ItemStage::Review,
            Ok(Some(duty)) => duty_stage(store, st, duty, reasons),
        });
    }
    let stage = ItemStage::WORST_ATTEMPT_FIRST
        .into_iter()
        .find(|stage| stages.contains(stage))
        .unwrap_or(ItemStage::Ready);
    let reason = match stage {
        ItemStage::Blocked => Some("a worker attempt needs a decision or replacement"),
        ItemStage::Dispatching => Some("assignment is committed; reconcile its runtime duty"),
        ItemStage::Unknown => Some("runtime join could not be established"),
        _ => None,
    };
    reasons.extend(reason.map(str::to_owned));
    stage
}

fn duty_stage(store: &Store, st: &State, duty: &Duty, reasons: &mut Vec<String>) -> ItemStage {
    let seen = st
        .members
        .get(&duty.assignee)
        .and_then(|m| m.binding.session_id.as_deref())
        .and_then(|id| store.last_seen(id));
    match stage::stage(st, duty, now_ms(), seen) {
        Stage::Held => {
            reasons.extend(
                authz::holds(st, duty)
                    .iter()
                    .map(|hold| format!("{} is held until: {}", duty.id, hold.until)),
            );
            ItemStage::Held
        }
        Stage::AwaitingAcceptance => ItemStage::AwaitingAcceptance,
        Stage::Vacant => ItemStage::Vacant,
        Stage::Working => ItemStage::Working,
        Stage::AwaitingAnswer | Stage::Blocked | Stage::Ended => ItemStage::Blocked,
    }
}
