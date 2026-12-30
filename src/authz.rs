//! Authority checks. Grant validity is computed at use time,
//! never stored: a grant counts only while it is active, its grantor is not
//! dismissed, the grantor's own authorizing grant is (recursively) valid and
//! the team is not cancelled.

use crate::error::{Error, Reason, Result, refuse};
use crate::model::{
    Actor, BindingState, BuStatus, Duty, Escalation, Grant, GrantStatus, Hold, Member,
    MemberStatus, State, TeamStatus, Verb,
};
use std::collections::BTreeSet;

/// Grants currently valid for `member` (computed lineage).
pub fn effective_grants<'a>(st: &'a State, member: &str) -> Vec<&'a Grant> {
    st.grants
        .values()
        .filter(|g| g.grantee == member && valid_grant(st, g, &mut BTreeSet::new()))
        .collect()
}

/// Check `member` holds `verb` over every pattern in `scope`.
/// Refuses `no_grant` or `out_of_scope`.
pub fn require(st: &State, member: &str, verb: Verb, scope: &[String]) -> Result<()> {
    let scope = crate::scope::normalize_list(scope)?;
    let grants: Vec<_> = effective_grants(st, member)
        .into_iter()
        .filter(|g| g.verbs.contains(&verb))
        .collect();
    if grants.is_empty() {
        let mut message = format!("missing {verb:?} grant").to_lowercase();
        if !scope.is_empty() {
            message.push_str(&format!(" for {}", scope.join(", ")));
        }
        return refuse(Reason::NoGrant, message);
    }
    let parent: Vec<_> = grants
        .iter()
        .flat_map(|g| g.scope.iter().cloned())
        .collect();
    if !crate::scope::within(&scope, &parent)? {
        return refuse(
            Reason::OutOfScope,
            format!(
                "scope exceeds {} grant: {}",
                format!("{verb:?}").to_lowercase(),
                crate::scope::explain(&scope, &parent)
            ),
        );
    }
    Ok(())
}

/// True when `member` sits below `superior` in the command tree.
pub fn is_below(st: &State, superior: &str, member: &str) -> bool {
    let Some(target) = st.members.get(member) else {
        return false;
    };
    let Some(parent) = st.members.get(superior) else {
        return false;
    };
    if member == superior || target.team != parent.team {
        return false;
    }
    let mut seen = BTreeSet::from([member.to_owned()]);
    let mut next = target.superior.as_deref();
    while let Some(id) = next {
        if !seen.insert(id.to_owned()) {
            return false;
        }
        if id == superior {
            return true;
        }
        next = st
            .members
            .get(id)
            .filter(|m| m.team == target.team)
            .and_then(|m| m.superior.as_deref());
    }
    false
}

/// True when the bu or any ancestor bu, or the team, is cancelled.
pub fn bu_cancelled(st: &State, bu: &str) -> bool {
    let mut next = Some(bu);
    let mut seen = BTreeSet::new();
    while let Some(id) = next {
        if !seen.insert(id) {
            return true;
        }
        let Some(b) = st.bus.get(id) else { return true };
        if b.status != BuStatus::Open
            || st
                .teams
                .get(&b.team)
                .is_none_or(|t| t.status != TeamStatus::Active)
        {
            return true;
        }
        next = b.parent.as_deref();
    }
    false
}

/// Every human hold covering `duty`: its own first, then its bu and the bus
/// above it, nearest first. Holds are independent; any one keeps it held.
pub fn holds<'a>(st: &'a State, duty: &'a Duty) -> Vec<&'a Hold> {
    let mut out: Vec<&Hold> = duty.hold.iter().collect();
    let mut next = Some(duty.bu.as_str());
    let mut seen = BTreeSet::new();
    while let Some(id) = next {
        if !seen.insert(id) {
            break;
        }
        let Some(b) = st.bus.get(id) else { break };
        out.extend(b.hold.iter());
        next = b.parent.as_deref();
    }
    out
}

/// Refuse `held` with the effective release condition when a hold covers
/// `duty`.
pub fn not_held(st: &State, duty: &Duty) -> Result<()> {
    match holds(st, duty).as_slice() {
        [] => Ok(()),
        [first, rest @ ..] => {
            let more = if rest.is_empty() {
                String::new()
            } else {
                format!(" (+{})", rest.len())
            };
            refuse(
                Reason::Held,
                format!("duty {} is held until: {}{more}", duty.id, first.until),
            )
        }
    }
}

/// Resolve the acting member and check it may act now: active member, bound
/// binding whose session matches, team active. Refuses `not_member`,
/// `pending`, `stale_binding` or `cancelled`.
pub fn check_actor<'a>(st: &'a State, actor: &Actor) -> Result<&'a Member> {
    let Some(member) = st
        .members
        .get(&actor.member)
        .filter(|m| m.status == MemberStatus::Active)
    else {
        return refuse(Reason::NotMember, "member is absent or dismissed");
    };
    if bu_cancelled(st, &member.bu) {
        return refuse(
            Reason::Cancelled,
            "team or ancestor bu is cancelled or closed",
        );
    }
    match member.binding.state {
        BindingState::Pending => refuse(Reason::Pending, "target hook must confirm binding"),
        BindingState::Vacant => refuse(Reason::StaleBinding, "member binding is vacant"),
        BindingState::Bound if member.binding.session_id.as_deref() != Some(&actor.session_id) => {
            refuse(Reason::StaleBinding, "session does not match binding")
        }
        BindingState::Bound => Ok(member),
    }
}

/// A pending appointment already reserves the seat for scheduling.
pub(crate) fn is_designated_manager(st: &State, member: &Member) -> bool {
    st.schedules
        .get(&member.team)
        .is_some_and(|registration| registration.manager.as_deref() == Some(&member.id))
}

/// The commander continues scheduling until the designated session confirms.
/// A missing or vacant seat still needs an explicit repair.
pub(crate) fn acting_manager<'a>(
    st: &'a State,
    team: &str,
    reg: &'a crate::model::ScheduleRegistration,
) -> &'a str {
    reg.manager
        .as_deref()
        .filter(|id| {
            !st.members
                .get(*id)
                .is_some_and(|m| m.binding.state == BindingState::Pending)
        })
        .unwrap_or(&st.teams[team].commander)
}

/// A seat that can still be acted from: its member is not dismissed and
/// neither its bu, a bu above it nor its team is cancelled. Only live seats
/// occupy their alias and session, so whoever sat in cancelled work can be
/// seated again.
pub fn live_seat(st: &State, member: &Member) -> bool {
    member.status == MemberStatus::Active && !bu_cancelled(st, &member.bu)
}

/// Whether the seat that asked still exists. A vacant or pending one does:
/// whoever sits there next still wants the answer.
pub fn asker_seated(st: &State, question: &Escalation) -> bool {
    st.members
        .get(&question.from)
        .is_some_and(|m| live_seat(st, m))
}

/// The member whose binding names `session_id`, if any (any binding state).
/// A live seat comes before a cancelled one, and that before a dismissed one.
pub fn member_for_session<'a>(st: &'a State, session_id: &str) -> Option<&'a Member> {
    st.members
        .values()
        .filter(|m| m.binding.session_id.as_deref() == Some(session_id))
        .min_by_key(|m| {
            (
                m.status != MemberStatus::Active,
                !live_seat(st, m),
                m.binding.state != BindingState::Bound,
            )
        })
}

/// The undismissed seat `session_id` is bound to. A cancelled seat is found
/// only when the session holds no live one: it can still be told what was
/// cancelled, and `check_actor` refuses it.
pub fn bound_seat<'a>(st: &'a State, session_id: &str) -> Option<&'a Member> {
    st.members
        .values()
        .filter(|m| {
            m.status == MemberStatus::Active
                && m.binding.state == BindingState::Bound
                && m.binding.session_id.as_deref() == Some(session_id)
        })
        .min_by_key(|m| !live_seat(st, m))
}

/// The undismissed seat designated for `alias`, a live one first.
pub fn seat_for_alias<'a>(st: &'a State, alias: &str) -> Option<&'a Member> {
    st.members
        .values()
        .filter(|m| m.status == MemberStatus::Active && m.binding.alias == alias)
        .min_by_key(|m| !live_seat(st, m))
}

/// The live seat that keeps `alias` from being designated again.
pub fn alias_holder<'a>(st: &'a State, alias: &str) -> Option<&'a Member> {
    seat_for_alias(st, alias).filter(|m| live_seat(st, m))
}

fn valid_grant(st: &State, g: &Grant, seen: &mut BTreeSet<String>) -> bool {
    if g.verbs.is_empty() || g.status != GrantStatus::Active || !seen.insert(g.id.clone()) {
        return false;
    }
    let result = (|| {
        let Some(m) = st.members.get(&g.grantee) else {
            return false;
        };
        let Some(team) = st.teams.get(&g.team) else {
            return false;
        };
        if team.status != TeamStatus::Active
            || m.team != g.team
            || m.status != MemberStatus::Active
            || bu_cancelled(st, &m.bu)
        {
            return false;
        }
        let Some(issuer) = &g.grantor else {
            return team.commander == g.grantee && g.evidence.is_some();
        };
        // A valid authorizing grant below also validates its grantee (the issuer).
        if !is_below(st, issuer, &g.grantee) {
            return false;
        }
        let parents: Vec<_> = st
            .grants
            .values()
            .filter(|p| &p.grantee == issuer && valid_grant(st, p, seen))
            .collect();
        g.verbs.iter().all(|v| {
            let scopes: Vec<_> = parents
                .iter()
                .filter(|p| p.verbs.contains(v))
                .flat_map(|p| p.scope.iter().cloned())
                .collect();
            parents.iter().any(|p| p.verbs.contains(v))
                && crate::scope::within(&g.scope, &scopes).unwrap_or(false)
        })
    })();
    seen.remove(&g.id);
    result
}

/// Resolve a member reference: id (`m-3`), pager alias, or title, among
/// active members (the caller's team first).
pub fn resolve_member(st: &State, team: Option<&str>, reference: &str) -> Result<String> {
    if let Some(m) = st.members.get(reference) {
        return Ok(m.id.clone());
    }
    let active = || {
        st.members
            .values()
            .filter(|m| m.status == MemberStatus::Active)
    };
    let pick = |hits: Vec<&crate::model::Member>| -> Option<String> {
        let in_team: Vec<_> = hits
            .iter()
            .filter(|m| team.map(|t| m.team == t).unwrap_or(true))
            .collect();
        if in_team.len() == 1 {
            Some(in_team[0].id.clone())
        } else if hits.len() == 1 {
            Some(hits[0].id.clone())
        } else {
            None
        }
    };
    let by_alias: Vec<_> = active().filter(|m| m.binding.alias == reference).collect();
    let live = by_alias.iter().copied().filter(|m| live_seat(st, m));
    if let Some(id) = pick(live.collect()).or_else(|| pick(by_alias)) {
        return Ok(id);
    }
    if let Some(id) = pick(active().filter(|m| m.title == reference).collect()) {
        return Ok(id);
    }
    Err(Error::new(
        Reason::NotFound,
        format!("no single active member matches '{reference}'"),
    ))
}

/// Resolve a bu reference: id (`b-2`) or name.
pub fn resolve_bu(st: &State, team: Option<&str>, reference: &str) -> Result<String> {
    if st.bus.contains_key(reference) {
        return Ok(reference.to_string());
    }
    let hits: Vec<_> = st
        .bus
        .values()
        .filter(|b| b.name == reference && team.map(|t| b.team == t).unwrap_or(true))
        .collect();
    match hits.as_slice() {
        [one] => Ok(one.id.clone()),
        _ => Err(Error::new(
            Reason::NotFound,
            format!("no single bu matches '{reference}'"),
        )),
    }
}

/// The full contract of a duty still in the state, ended ones included, for a
/// session of its team or of the team that took its Schedule over.
pub fn readable_duty<'a>(st: &'a State, session: &str, duty: &str) -> Result<&'a Duty> {
    let member = member_for_session(st, session)
        .ok_or_else(|| Error::new(Reason::NotMember, "session has no active seat"))?;
    let duty = st
        .duties
        .get(duty)
        .ok_or_else(|| Error::new(Reason::NotFound, "duty not found"))?;
    if member.team != duty.team && !predecessor_duty(st, &member.team, duty) {
        return Err(Error::new(Reason::NoGrant, "duty belongs to another team"));
    }
    Ok(duty)
}

/// Whether `duty` came from a team whose Schedule `team` took over.
pub fn predecessor_duty(st: &State, team: &str, duty: &Duty) -> bool {
    st.schedules.get(team).is_some_and(|registration| {
        registration.predecessors.contains(&duty.team)
            && duty
                .schedule_ref
                .as_ref()
                .is_some_and(|reference| reference.schedule_id == registration.schedule_id)
    })
}
