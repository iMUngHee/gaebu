//! Domain operations. Each runs on `&mut State` inside one `Store::transact`,
//! so every check and write is serialized. Notices for other
//! members are pushed to `st.outbox`, which `outbox::flush` delivers after
//! the commit.
//!
//! Root directives take an `Evidence` already verified by `evidence`.

use crate::error::{Error, Reason, Result, refuse};
use crate::model::*;
use crate::{authz, scope, titles};
use serde::{Deserialize, Serialize};

mod duty;
mod escalation;
mod hold;
mod lease;
mod notice;
mod org;
mod root;
mod seat;
mod seed;
mod title;

pub use duty::{
    DutySpec, WaitFor, WaitSpec, duty_amend, duty_cancel, duty_issue, duty_progress, duty_respond,
    duty_wait,
};
pub use escalation::{
    escalate, escalation_answer, escalation_withdraw, root_answer, settle_escalations,
};
pub use hold::{ShownHold, root_hold, root_release, shown_hold};
pub(crate) use hold::{may_release, show_hold};
pub(crate) use lease::conflicting_leases;
pub use lease::{expire_leases, lease_acquire, lease_force_release, lease_release, lease_renew};
pub(crate) use notice::record_change;
pub use notice::{Notify, record_add};
pub use org::{
    BuFormSpec, bu_cancel, bu_close, bu_form, bu_open, grant, member_add, member_move, revoke,
};
pub(crate) use root::{
    Names, refuse_moved, refuse_overruled, require_root_evidence, root_done, root_key,
};
pub use root::{root_appoint, root_assign, root_cancel_team, root_dismiss, root_rebind};
pub use seat::{bind_own_seat, confirm_binding, mark_vacant, member_rebind};
pub use seed::{SeedSpec, dev_seed};
pub use title::title_set;
pub(crate) use title::{manager_evidence, move_liaison_title};

// Shared between the operations only.
use duty::find_duty;
use lease::ttl;
use notice::changed;
use org::{add_member, below, cancel_bu};
use root::{freed, same_prompt};
use seat::{pending, rebind};
use title::{holds_liaison_title, pick_title, retitle, staff_seat};

/// What an operation did, for CLI/MCP output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub summary: String,
    pub ids: Vec<String>,
}

fn out(summary: &str, ids: Vec<String>) -> Outcome {
    Outcome {
        summary: summary.into(),
        ids,
    }
}

fn find_member<'a>(st: &'a State, id: &str) -> Result<&'a Member> {
    st.members
        .get(id)
        .or_else(|| authz::seat_for_alias(st, id))
        .ok_or_else(|| Error::new(Reason::NotFound, "member not found"))
}
