//! Where a duty and a seat stand, judged from the state alone.

use crate::authz;
use crate::model::{BindingState, Duty, DutyStatus, EscalationStatus, Member, Ms, State};
use serde::{Deserialize, Serialize};

/// A bound session unseen by the hook for this long (or longer) is quiet.
pub const QUIET_AFTER_MS: Ms = 2 * 60 * 60 * 1000;

/// Where a duty stands, decided by the first matching row. Every view and the
/// stall check read it from `stage`, so they never disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// 1. Done, declined, cancelled, handed off, or its bu is cancelled.
    Ended,
    /// 2. A human hold covers it.
    Held,
    /// 3. Its assignee has an open escalation on it.
    AwaitingAnswer,
    /// 4. Proposed, not yet accepted.
    AwaitingAcceptance,
    /// 5. Blocked.
    Blocked,
    /// 6. Accepted, but the assignee's seat cannot answer (vacant, pending
    ///    or quiet).
    Vacant,
    /// 7. Accepted and being worked.
    Working,
}

impl Stage {
    pub fn label(self) -> &'static str {
        match self {
            Stage::Ended => "종료",
            Stage::Held => "보류",
            Stage::AwaitingAnswer => "답변 대기",
            Stage::AwaitingAcceptance => "수락 대기",
            Stage::Blocked => "막힘",
            Stage::Vacant => "자리 빔",
            Stage::Working => "진행",
        }
    }
    /// Panel order: what needs a person first, ended last.
    pub fn rank(self) -> u8 {
        match self {
            Stage::Held => 0,
            Stage::AwaitingAnswer => 1,
            Stage::AwaitingAcceptance => 2,
            Stage::Blocked => 3,
            Stage::Vacant => 4,
            Stage::Working => 5,
            Stage::Ended => 6,
        }
    }
}

/// The stage of `duty`; `assignee_seen` is the assignee session's last hook
/// sighting, when known.
pub fn stage(st: &State, duty: &Duty, now: Ms, assignee_seen: Option<Ms>) -> Stage {
    if !duty.status.is_open() || authz::bu_cancelled(st, &duty.bu) {
        return Stage::Ended;
    }
    if !authz::holds(st, duty).is_empty() {
        return Stage::Held;
    }
    if st.escalations.values().any(|e| {
        e.status == EscalationStatus::Open
            && e.from == duty.assignee
            && e.duty.as_deref() == Some(&duty.id)
    }) {
        return Stage::AwaitingAnswer;
    }
    match duty.status {
        DutyStatus::Proposed => Stage::AwaitingAcceptance,
        DutyStatus::Blocked => Stage::Blocked,
        _ => match st.members.get(&duty.assignee) {
            Some(m) if presence(m, now, assignee_seen) == Presence::Bound => Stage::Working,
            _ => Stage::Vacant,
        },
    }
}

/// How a member's seat stands. `Quiet` is bound but unseen for a while.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Pending,
    Vacant,
    Quiet,
    Bound,
}

impl Presence {
    /// The name cards, the board and JSON output carry.
    pub fn word(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Vacant => "vacant",
            Self::Quiet => "quiet",
            Self::Bound => "bound",
        }
    }
}

pub fn presence(m: &Member, now: Ms, last_seen: Option<Ms>) -> Presence {
    match m.binding.state {
        BindingState::Pending => Presence::Pending,
        BindingState::Vacant => Presence::Vacant,
        BindingState::Bound => match last_seen {
            Some(t) if now.saturating_sub(t) >= QUIET_AFTER_MS => Presence::Quiet,
            _ => Presence::Bound,
        },
    }
}
