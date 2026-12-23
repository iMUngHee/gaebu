//! Domain operations. Each runs on `&mut State` inside one `Store::transact`,
//! so every check and write is serialized (Decision 12). Notices for other
//! members are pushed to `st.outbox`; `cli`/`mcp` flush them after commit.
//!
//! Root directives take an `Evidence` already verified by `evidence`.

use crate::error::{Error, Reason, Result, refuse};
use crate::model::*;
use crate::{authz, scope, titles};
use serde::{Deserialize, Serialize};

/// What an operation did, for CLI/MCP output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub summary: String,
    pub ids: Vec<String>,
}

// ----- root directives (from the user, via evidence) -----

/// Give 가절월 to `alias`: creates the team, the root bu named after the
/// commander's title, the commander member (pending binding) and the root
/// grant (all verbs, scopes `**` and `res:**`). Idempotent on
/// (session id, prompt sequence, action, target). Explicit evidence for an
/// alias that already commands an active team confirms that appointment.
pub fn root_appoint(
    st: &mut State,
    now: Ms,
    ev: &Evidence,
    alias: &str,
    team: Option<&str>,
    project: &str,
    title: Option<&str>,
) -> Result<Outcome> {
    require_root_evidence(st, ev)?;
    let key = root_key(ev, "appoint", alias);
    if let Some(action) = st.root_actions.get(&key) {
        let appointed = &st.teams[&action.team];
        if team.is_some_and(|name| name != appointed.name) {
            return refuse(
                Reason::Conflict,
                format!(
                    "these words already appointed {alias} to team {}",
                    appointed.name
                ),
            );
        }
        let seat = &st.members[&appointed.commander];
        if !authz::live_seat(st, seat) || seat.binding.alias != alias {
            return refuse(
                Reason::Conflict,
                format!(
                    "these words already appointed {alias} to team {}, and that seat has since \
                     ended or moved; ask the human again",
                    appointed.name
                ),
            );
        }
        if title.is_some_and(|title| title != seat.title) {
            return refuse(
                Reason::Conflict,
                format!("these words already appointed {alias} as {}", seat.title),
            );
        }
        let confirms = ev.strength == Strength::Explicit
            && action
                .evidence
                .as_ref()
                .is_some_and(|e| e.strength == Strength::Inferred);
        if !confirms {
            return Ok(out(
                "already appointed",
                vec![appointed.commander.clone(), action.team.clone()],
            ));
        }
    }
    // The user later confirms, in words naming both the action and the
    // target, a seat appointed from inferred words: the seat stays as it is
    // and its root grant takes the explicit evidence. The inferred quote it
    // replaces stays in the team record. Inferred words never downgrade.
    if ev.strength == Strength::Explicit {
        let seat = st
            .members
            .values()
            .find(|m| {
                m.status == MemberStatus::Active
                    && m.binding.alias == alias
                    && st
                        .teams
                        .get(&m.team)
                        .is_some_and(|t| t.commander == m.id && t.status == TeamStatus::Active)
            })
            .map(|m| (m.id.clone(), m.team.clone()));
        if let Some((mid, tid)) = seat {
            if team.is_some_and(|n| n != st.teams[&tid].name) {
                return refuse(Reason::Conflict, "alias already commands another team");
            }
            let Some(gid) = st
                .grants
                .values()
                .find(|g| {
                    g.grantor.is_none() && g.grantee == mid && g.status == GrantStatus::Active
                })
                .map(|g| g.id.clone())
            else {
                return refuse(Reason::NoGrant, "commander has no active root grant");
            };
            let old = st.grants[&gid].evidence.clone();
            if old
                .as_ref()
                .is_some_and(|e| e.strength == Strength::Explicit)
            {
                return Ok(out("already appointed explicitly", vec![mid, tid]));
            }
            // The prompt that appointed the seat may also confirm it.
            if let Some(o) = &old
                && !same_prompt(o, ev)
            {
                newer(ev, o.at)?;
            }
            if let Some(g) = st.grants.get_mut(&gid) {
                g.evidence = Some(ev.clone());
            }
            root_done(st, now, ev, key, &tid);
            let was = old.map(|o| o.quote).unwrap_or_default();
            changed(
                st,
                now,
                &mid,
                std::slice::from_ref(&mid),
                &format!("root appointment confirmed explicitly (was inferred: {was})"),
                Notify::Record,
            );
            return Ok(out("appointment confirmed explicitly", vec![mid, tid]));
        }
    }
    if alias.trim().is_empty() || authz::alias_holder(st, alias).is_some() {
        return refuse(Reason::Conflict, "alias already assigned or empty");
    }
    refuse_overruled(st, ev, "dismiss", alias)?;
    refuse_cancelled_since(st, ev, alias)?;
    let name = team.unwrap_or(alias);
    if st.teams.values().any(|t| t.name == name) {
        return refuse(Reason::Conflict, "team name already exists");
    }
    let tid = st.mint("t");
    let bid = st.mint("b");
    let mid = st.mint("m");
    let gid = st.mint("g");
    let title = title
        .map(str::to_owned)
        .unwrap_or_else(|| titles::pick(titles::Seat::Commander, &[], &format!("{tid}:{mid}")));
    st.teams.insert(
        tid.clone(),
        Team {
            id: tid.clone(),
            name: name.into(),
            project: project.into(),
            commander: mid.clone(),
            root_bu: bid.clone(),
            status: TeamStatus::Active,
            created_at: now,
            cancelled_at: None,
        },
    );
    st.bus.insert(
        bid.clone(),
        Bu {
            id: bid.clone(),
            team: tid.clone(),
            parent: None,
            name: titles::bu_name(&title),
            head: mid.clone(),
            status: BuStatus::Open,
            created_at: now,
            hold: None,
        },
    );
    st.members.insert(
        mid.clone(),
        Member {
            id: mid.clone(),
            team: tid.clone(),
            bu: bid,
            superior: None,
            title,
            status: MemberStatus::Active,
            binding: pending(alias, now),
            created_at: now,
        },
    );
    st.grants.insert(
        gid.clone(),
        Grant {
            id: gid,
            team: tid.clone(),
            grantor: None,
            grantee: mid.clone(),
            verbs: Verb::ALL.into_iter().collect(),
            scope: vec!["**".into(), "res:**".into()],
            status: GrantStatus::Active,
            evidence: Some(ev.clone()),
            created_at: now,
        },
    );
    root_done(st, now, ev, key, &tid);
    changed(
        st,
        now,
        &mid,
        std::slice::from_ref(&mid),
        "root appointed",
        Notify::Seat(&mid),
    );
    Ok(out("appointed; awaiting target hook", vec![mid, tid]))
}

/// Put `aliases` under the commander held by `to_alias`, as 속관 of its root bu.
pub fn root_assign(
    st: &mut State,
    now: Ms,
    ev: &Evidence,
    aliases: &[String],
    to_alias: &str,
) -> Result<Outcome> {
    require_root_evidence(st, ev)?;
    let commander = alias_member(st, to_alias)?.clone();
    if st.teams[&commander.team].commander != commander.id || authz::bu_cancelled(st, &commander.bu)
    {
        return refuse(Reason::NoGrant, "target is not an active commander");
    }
    let mut ids = Vec::new();
    for alias in aliases {
        let key = root_key(ev, "assign", alias);
        let holder = authz::alias_holder(st, alias);
        if st.root_actions.contains_key(&key)
            && let Some(seat) = holder.filter(|m| m.team == commander.team)
        {
            // Report the seat holding this alias, so a repeat can still bind
            // a caller's own pending seat.
            ids.push(seat.id.clone());
            continue;
        }
        if alias == to_alias {
            return refuse(Reason::Conflict, "superior cycle");
        }
        if holder.is_some() {
            return refuse(
                Reason::Conflict,
                "alias already assigned; use move or rebind",
            );
        }
        if st.root_actions.contains_key(&key) {
            return refuse(
                Reason::Conflict,
                format!(
                    "these words already assigned {alias}, and that seat has since ended or \
                     moved; ask the human again"
                ),
            );
        }
        refuse_overruled(st, ev, "dismiss", alias)?;
        refuse_cancelled_since(st, ev, to_alias)?;
        let id = add_member(
            st,
            now,
            &commander.team,
            &commander.bu,
            &commander.id,
            alias,
            None,
        );
        root_done(st, now, ev, key, &commander.team);
        changed(
            st,
            now,
            &commander.id,
            &[id.clone(), commander.id.clone()],
            &format!("member {id} ({alias}) assigned; confirmation pending"),
            Notify::Seat(&id),
        );
        ids.push(id);
    }
    Ok(out("assigned; awaiting target hooks", ids))
}

/// Dismiss the member held by `alias`; revokes everything delegated below it.
/// The evidence prompt must be newer than the member's appointment.
pub fn root_dismiss(st: &mut State, now: Ms, ev: &Evidence, alias: &str) -> Result<Outcome> {
    require_root_evidence(st, ev)?;
    let key = root_key(ev, "dismiss", alias);
    if st.root_actions.contains_key(&key) {
        return Ok(out("already dismissed", vec![]));
    }
    let m = alias_member(st, alias)?.clone();
    newer(ev, m.created_at)?;
    st.members.get_mut(&m.id).unwrap().status = MemberStatus::Dismissed;
    let affected: Vec<_> = st
        .members
        .values()
        .filter(|c| c.id == m.id || authz::is_below(st, &m.id, &c.id))
        .map(|m| m.id.clone())
        .collect();
    st.leases.retain(|_, l| !affected.contains(&l.holder));
    for d in st
        .duties
        .values_mut()
        .filter(|d| affected.contains(&d.assignee) && duty_open(d.status))
    {
        d.status = DutyStatus::Cancelled;
        d.wait = None;
        d.version += 1;
        d.updated_at = now;
    }
    root_done(st, now, ev, key, &m.team);
    let author = authz::member_for_session(st, &ev.session_id)
        .filter(|actor| actor.team == m.team)
        .map(|actor| actor.id.clone())
        .unwrap_or_else(|| st.teams[&m.team].commander.clone());
    changed(
        st,
        now,
        &author,
        &affected,
        &format!(
            "member {} ({alias}) dismissed; downstream grants revoked",
            m.id
        ),
        Notify::Act(NoticeKind::Release),
    );
    Ok(out("dismissed", vec![m.id]))
}

pub fn root_cancel_team(st: &mut State, now: Ms, ev: &Evidence, team: &str) -> Result<Outcome> {
    require_root_evidence(st, ev)?;
    let t = st
        .teams
        .values()
        .find(|t| t.id == team || t.name == team)
        .cloned()
        .ok_or_else(|| Error::new(Reason::NotFound, "team not found"))?;
    let key = root_key(ev, "cancel-team", &t.id);
    if st.root_actions.contains_key(&key) {
        return Ok(out("already cancelled", vec![t.id]));
    }
    let latest = st
        .members
        .values()
        .filter(|m| m.team == t.id)
        .map(|m| m.created_at)
        .max()
        .unwrap_or(t.created_at);
    newer(ev, latest)?;
    let team = st.teams.get_mut(&t.id).unwrap();
    team.status = TeamStatus::Cancelled;
    team.cancelled_at = Some(now);
    let affected = cancel_bu(st, now, &t.root_bu);
    let author = authz::member_for_session(st, &ev.session_id)
        .filter(|actor| actor.team == t.id)
        .map(|m| m.id.clone())
        .unwrap_or_else(|| t.commander.clone());
    changed(
        st,
        now,
        &author,
        &affected,
        &format!("team {} cancelled", t.id),
        Notify::Act(NoticeKind::Release),
    );
    root_done(st, now, ev, key, &t.id);
    Ok(out("team cancelled", vec![t.id]))
}

/// Re-point a member at a new alias (pending until that session's hook confirms).
pub fn root_rebind(
    st: &mut State,
    now: Ms,
    ev: &Evidence,
    member: &str,
    new_alias: &str,
) -> Result<Outcome> {
    require_root_evidence(st, ev)?;
    let m = find_member(st, member)?.clone();
    let key = root_key(ev, "rebind", &m.id);
    if st.root_actions.contains_key(&key) {
        if m.binding.alias != new_alias {
            return refuse(
                Reason::Conflict,
                format!(
                    "these words already rebound {}; its alias is {}",
                    m.id, m.binding.alias
                ),
            );
        }
        return Ok(out("already rebound", vec![m.id]));
    }
    refuse_overruled(st, ev, "rebind", &m.id)?;
    newer(ev, m.created_at)?;
    let author = authz::member_for_session(st, &ev.session_id)
        .filter(|actor| actor.team == m.team)
        .map(|actor| actor.id.clone())
        .unwrap_or_else(|| st.teams[&m.team].commander.clone());
    rebind(st, now, &author, &m.id, new_alias)?;
    root_done(st, now, ev, key, &m.team);
    Ok(out("rebound; awaiting target hook", vec![m.id]))
}

// ----- binding lifecycle (hook / observers) -----

/// Root directive: hold a duty (`d-…`) or a bu (`b-…`) and everything in it
/// until the human lifts it. The caller's session must belong to the team.
pub fn root_hold(
    st: &mut State,
    now: Ms,
    ev: &Evidence,
    target: &str,
    until: &str,
) -> Result<Outcome> {
    require_root_evidence(st, ev)?;
    // One line on the card: control characters and runs of whitespace collapse.
    let until = until
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let until = until.as_str();
    if until.is_empty() || until.chars().count() > 120 {
        return refuse(Reason::InvalidArgument, "until must be 1-120 characters");
    }
    let key = root_key(ev, "hold", target);
    let (team, author) = hold_target(st, ev, target)?;
    if let Some(duty) = st.duties.get(target)
        && !duty_open(duty.status)
    {
        return refuse(
            Reason::Conflict,
            format!(
                "duty {target} already ended ({}); there is no work to hold",
                duty.status.word()
            ),
        );
    }
    let bu = st.duties.get(target).map_or(target, |duty| &duty.bu);
    if authz::bu_cancelled(st, bu) {
        return refuse(
            Reason::Cancelled,
            format!("bu {bu} is cancelled or closed; there is no work to hold"),
        );
    }
    refuse_overruled(st, ev, "release", target)?;
    let hold = Hold {
        evidence: ev.clone(),
        until: until.into(),
        at: now,
    };
    let slot = hold_slot(st, target)?;
    if let Some(held) = slot {
        // A retry of the same directive. A new condition is a new directive.
        if held.until == until && same_prompt(&held.evidence, ev) {
            return Ok(out("already held", vec![target.into()]));
        }
        return refuse(
            Reason::Conflict,
            format!("already held until: {}; release it first", held.until),
        );
    }
    *slot = Some(hold);
    root_done(st, now, ev, key, &team);
    let affected = held_assignees(st, target);
    changed(
        st,
        now,
        &author,
        &affected,
        &format!("{target} held until: {until}"),
        Notify::Act(NoticeKind::Release),
    );
    Ok(out("held", vec![target.into()]))
}

/// Root directive: lift the human hold on a duty or bu. Holds above or below
/// it stay.
pub fn root_release(st: &mut State, now: Ms, ev: &Evidence, target: &str) -> Result<Outcome> {
    require_root_evidence(st, ev)?;
    let key = root_key(ev, "release", target);
    let (team, author) = hold_target(st, ev, target)?;
    let released = st.root_actions.contains_key(&key);
    let slot = hold_slot(st, target)?;
    if let Some(hold) = slot {
        if released {
            return refuse(
                Reason::NoUserEvidence,
                format!(
                    "these words already released {target}, and it was held again until: {}",
                    hold.until
                ),
            );
        }
        may_release(hold, ev)?;
    }
    let Some(old) = slot.take() else {
        if released {
            return Ok(out("already released", vec![target.into()]));
        }
        return refuse(Reason::NotFound, "no hold on target");
    };
    root_done(st, now, ev, key, &team);
    let affected = held_assignees(st, target);
    changed(
        st,
        now,
        &author,
        &affected,
        &format!(
            "{target} released (held for '{}', released for '{}')",
            old.evidence.quote, ev.quote
        ),
        Notify::Act(NoticeKind::Update),
    );
    if let Some(r) = st.records.last_mut() {
        r.kind = RecordKind::Decision;
    }
    Ok(out("released", vec![target.into()]))
}

/// Words the human said before the hold was placed do not lift it, so a
/// retried release cannot undo a newer hold.
pub(crate) fn may_release(hold: &Hold, ev: &Evidence) -> Result<()> {
    if !same_prompt(&hold.evidence, ev) && ev.at < hold.evidence.at {
        return refuse(
            Reason::NoUserEvidence,
            format!(
                "these words are older than the hold ('{}'); ask the human to release it",
                hold.evidence.quote
            ),
        );
    }
    Ok(())
}

/// The team of a hold target and the caller's member in it.
fn hold_target(st: &State, ev: &Evidence, target: &str) -> Result<(String, String)> {
    let team = if let Some(d) = st.duties.get(target) {
        d.team.clone()
    } else if let Some(b) = st.bus.get(target) {
        b.team.clone()
    } else {
        return refuse(Reason::NotFound, "hold target must be a duty or bu id");
    };
    let caller = authz::bound_seat(st, &ev.session_id)
        .filter(|m| m.team == team)
        .ok_or_else(|| Error::new(Reason::NotMember, "caller session is not in that team"))?;
    Ok((team, caller.id.clone()))
}

fn hold_slot<'a>(st: &'a mut State, target: &str) -> Result<&'a mut Option<Hold>> {
    if let Some(d) = st.duties.get_mut(target) {
        return Ok(&mut d.hold);
    }
    match st.bus.get_mut(target) {
        Some(b) => Ok(&mut b.hold),
        None => refuse(Reason::NotFound, "hold target must be a duty or bu id"),
    }
}

/// Assignees of open duties the target covers (the duty, or every duty in
/// the bu and the bus below it).
fn held_assignees(st: &State, target: &str) -> Vec<String> {
    let covered = |d: &Duty| {
        if d.id == target {
            return true;
        }
        let mut next = Some(d.bu.as_str());
        let mut seen = std::collections::BTreeSet::new();
        while let Some(id) = next {
            if id == target {
                return true;
            }
            if !seen.insert(id) {
                return false;
            }
            next = st.bus.get(id).and_then(|b| b.parent.as_deref());
        }
        false
    };
    let mut out: Vec<String> = st
        .duties
        .values()
        .filter(|d| duty_open(d.status) && covered(d))
        .map(|d| d.assignee.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}

fn live_bound_seat<'a>(st: &'a State, session_id: &str) -> Option<&'a Member> {
    authz::bound_seat(st, session_id).filter(|m| authz::live_seat(st, m))
}

/// Called from the target session's hook: confirm a pending binding when the
/// alias pager reports for `session_id` matches. Returns the member confirmed.
pub fn confirm_binding(
    st: &mut State,
    now: Ms,
    session_id: &str,
    tool: Tool,
    reported_alias: &str,
) -> Result<Option<String>> {
    if live_bound_seat(st, session_id).is_some() {
        return Ok(None);
    }
    let id = st
        .members
        .values()
        .find(|m| {
            m.status == MemberStatus::Active
                && m.binding.state == BindingState::Pending
                && m.binding.alias == reported_alias
                && !authz::bu_cancelled(st, &m.bu)
        })
        .map(|m| m.id.clone());
    if let Some(id) = &id {
        let m = st.members.get_mut(id).unwrap();
        m.binding.state = BindingState::Bound;
        m.binding.session_id = Some(session_id.into());
        m.binding.tool = Some(tool);
        m.binding.bound_at = Some(now);
        let superior = m.superior.clone();
        // The seat has its session: a page still queued for its alias would
        // only wake it again.
        st.outbox
            .retain(|n| !(n.to_member == *id && n.target == reported_alias));
        let mut affected = vec![id.clone()];
        affected.extend(superior);
        changed(
            st,
            now,
            id,
            &affected,
            &format!("binding confirmed for {id}"),
            Notify::Record,
        );
    }
    Ok(id)
}

/// Bind the seat a root directive just created or re-pointed when it is the
/// caller's own. That seat's session is the one running the directive, so no
/// later hook would be woken to confirm it and the seat would stay pending.
pub fn bind_own_seat(
    st: &mut State,
    now: Ms,
    session_id: &str,
    tool: Tool,
    alias: &str,
    outcome: &mut Outcome,
) -> Result<()> {
    let own = outcome.ids.iter().any(|id| {
        st.members.get(id).is_some_and(|m| {
            m.status == MemberStatus::Active
                && m.binding.state == BindingState::Pending
                && m.binding.alias == alias
                && !authz::bu_cancelled(st, &m.bu)
        })
    });
    if !own {
        return Ok(());
    }
    // `confirm_binding` leaves the seat pending for a session bound elsewhere,
    // and the hook skips pending checks for a session it already knows.
    if let Some(held) = live_bound_seat(st, session_id) {
        return refuse(
            Reason::Conflict,
            format!(
                "this session already holds seat {}; dismiss or rebind it first",
                held.id
            ),
        );
    }
    if confirm_binding(st, now, session_id, tool, alias)?.is_none() {
        return Ok(());
    }
    // The directive's own summary says its seats await their hooks; say
    // instead what is true of them after this.
    let all_bound = outcome
        .ids
        .iter()
        .filter_map(|id| st.members.get(id))
        .all(|m| m.binding.state == BindingState::Bound);
    if all_bound {
        let done = outcome.summary.split(';').next().unwrap_or_default();
        outcome.summary = format!("{done}; bound to this session");
    } else {
        outcome
            .summary
            .push_str("; this session's own seat is bound");
    }
    Ok(())
}

/// Mark a member vacant (`pager_gone`, `alias_moved`, ...); releases its
/// exclusive leases.
pub fn mark_vacant(st: &mut State, now: Ms, member: &str, reason: &str) -> Result<()> {
    let m = st
        .members
        .get_mut(member)
        .ok_or_else(|| Error::new(Reason::NotFound, "member not found"))?;
    m.binding.state = BindingState::Vacant;
    m.binding.vacated_at = Some(now);
    m.binding.vacated_reason = Some(reason.into());
    let superior = m.superior.clone();
    st.leases
        .retain(|_, l| l.holder != member || l.mode != LeaseMode::Exclusive);
    let affected: Vec<_> = superior.into_iter().collect();
    changed(
        st,
        now,
        member,
        &affected,
        &format!("member {member} vacant: {reason}"),
        Notify::Record,
    );
    Ok(())
}

// ----- organization (by members holding verbs) -----

/// 개부: open a bu below the actor's bu, headed by `head` (a member below the
/// actor), and delegate `verbs`/`scope` to the head (attenuated). The bu
/// name defaults to the head's title + 부.
pub fn bu_open(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    head: &str,
    name: Option<&str>,
    verbs: &[Verb],
    scope: &[String],
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    scope_for_verbs(verbs, scope)?;
    authz::require(st, &a.id, Verb::Open, scope)?;
    // The new bu goes below the actor's own, so only the commander's bu,
    // which has no parent, can take one.
    if st.bus.get(&a.bu).is_some_and(|b| b.parent.is_some()) {
        return refuse(
            Reason::DepthLimit,
            "a bu below the commander's cannot open another; recruit into it instead",
        );
    }
    let h = find_member(st, head)?.clone();
    below(st, &a, &h)?;
    if st
        .bus
        .values()
        .any(|b| b.head == h.id && b.status == BuStatus::Open)
    {
        return refuse(
            Reason::Conflict,
            "close or hand over headed bu before opening another",
        );
    }
    for verb in verbs {
        authz::require(st, &a.id, *verb, scope)?;
    }
    let scope = scope::normalize_list(scope)?;
    let bid = st.mint("b");
    let title = pick_title(st, &a.team, &a.bu, titles::Seat::Head, &h.id);
    st.bus.insert(
        bid.clone(),
        Bu {
            id: bid.clone(),
            team: a.team.clone(),
            parent: Some(a.bu.clone()),
            name: name
                .map(str::to_owned)
                .unwrap_or_else(|| titles::bu_name(&title)),
            head: h.id.clone(),
            status: BuStatus::Open,
            created_at: now,
            hold: None,
        },
    );
    let is_liaison = holds_liaison_title(st, &h);
    let m = st.members.get_mut(&h.id).unwrap();
    m.bu = bid.clone();
    m.superior = Some(a.id.clone());
    if !is_liaison {
        m.title = title;
    }
    if !verbs.is_empty() {
        grant(st, now, actor, &h.id, verbs, &scope)?;
    }
    changed(
        st,
        now,
        &a.id,
        &[h.id],
        &format!("bu {bid} opened"),
        Notify::Act(NoticeKind::Update),
    );
    Ok(out("bu opened", vec![bid]))
}

/// A new subordinate unit and the existing seats to organize under its head.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BuFormSpec {
    pub head: String,
    pub members: Vec<String>,
    pub name: Option<String>,
    pub verbs: Vec<Verb>,
    pub scope: Vec<String>,
}

/// Form a unit with checked head promotion, grants and worker moves. A failed
/// step leaves the entire input state unchanged, including ids and notices.
/// Existing duties retain their original unit and human holds.
pub fn bu_form(st: &mut State, now: Ms, actor: &Actor, spec: &BuFormSpec) -> Result<Outcome> {
    authz::check_actor(st, actor)?;
    let head = find_member(st, &spec.head)?.id.clone();
    let mut seen = std::collections::BTreeSet::from([head.clone()]);
    let mut members = Vec::with_capacity(spec.members.len());
    for target in &spec.members {
        let member = find_member(st, target)?.id.clone();
        if !seen.insert(member.clone()) {
            return refuse(
                Reason::InvalidArgument,
                "workers must be distinct seats and cannot include the head",
            );
        }
        members.push(member);
    }
    let mut draft = st.clone();
    let opened = bu_open(
        &mut draft,
        now,
        actor,
        &head,
        spec.name.as_deref(),
        &spec.verbs,
        &spec.scope,
    )?;
    let bu = &opened.ids[0];
    for member in &members {
        member_move(&mut draft, now, actor, member, bu)?;
    }
    *st = draft;
    Ok(out(
        &format!(
            "bu formed; {} workers moved; original duty origins preserved",
            members.len()
        ),
        opened.ids,
    ))
}

/// Close a clean subordinate bu and return its active seats to the parent bu.
/// Preserve the command and grant chains; only the former head reports to the
/// parent head. Repeating this recovers seats stranded by older closed bus.
pub fn bu_close(st: &mut State, now: Ms, actor: &Actor, bu: &str) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let b = st
        .bus
        .get(bu)
        .cloned()
        .ok_or_else(|| Error::new(Reason::NotFound, "bu not found"))?;
    if b.team != a.team || !authz::is_below(st, &a.id, &b.head) {
        return refuse(Reason::NoGrant, "not a subordinate bu");
    }
    authz::require(st, &a.id, Verb::Open, &[])?;
    if b.status == BuStatus::Cancelled {
        return refuse(Reason::Cancelled, "cancel is sticky");
    }
    let parent_id = b
        .parent
        .as_deref()
        .ok_or_else(|| Error::new(Reason::NoGrant, "root bu cannot be closed"))?;
    let parent = st
        .bus
        .get(parent_id)
        .filter(|parent| parent.team == a.team)
        .cloned()
        .ok_or_else(|| Error::new(Reason::NotFound, "parent bu not found"))?;
    if authz::bu_cancelled(st, &parent.id) {
        return refuse(Reason::Cancelled, "parent bu is not open");
    }
    if st
        .bus
        .values()
        .any(|child| child.parent.as_deref() == Some(bu) && child.status == BuStatus::Open)
        || st
            .duties
            .values()
            .any(|d| d.bu == bu && duty_open(d.status))
        || st
            .leases
            .values()
            .any(|l| l.expires_at > now && st.members.get(&l.holder).is_some_and(|m| m.bu == bu))
    {
        return refuse(Reason::Conflict, "open duties, leases or child bus remain");
    }
    // Whoever sat in a bu closed earlier may have been seated again since; the
    // old seat then stays behind, or one alias or session would hold two.
    let replaced = |member: &Member| {
        let other = |seat: Option<&Member>| {
            seat.is_some_and(|seat| seat.id != member.id && authz::live_seat(st, seat))
        };
        other(authz::alias_holder(st, &member.binding.alias))
            || other(
                member
                    .binding
                    .session_id
                    .as_deref()
                    .and_then(|session| authz::bound_seat(st, session)),
            )
    };
    let returning: Vec<_> = st
        .members
        .values()
        .filter(|m| m.bu == bu && m.status == MemberStatus::Active && !replaced(m))
        .map(|m| m.id.clone())
        .collect();
    let returned: Vec<_> = st
        .members
        .values_mut()
        .filter(|member| returning.contains(&member.id))
        .map(|member| {
            member.bu = parent.id.clone();
            // Workers follow a head that stays behind to the parent head too.
            if member.id == b.head
                || (!returning.contains(&b.head) && member.superior.as_ref() == Some(&b.head))
            {
                member.superior = Some(parent.head.clone());
            }
            member.id.clone()
        })
        .collect();
    st.bus.get_mut(bu).unwrap().status = BuStatus::Closed;
    for id in &returned {
        retitle(st, id);
    }
    if returned.is_empty() && b.status == BuStatus::Closed {
        return Ok(out("already closed", vec![bu.into()]));
    }
    changed(
        st,
        now,
        &a.id,
        &returned,
        &format!("bu {bu} closed; active members returned to {}", parent.id),
        Notify::Act(NoticeKind::Update),
    );
    Ok(out("bu closed", vec![bu.into()]))
}

/// Sticky cancel of a bu and everything below (verb `cancel`).
pub fn bu_cancel(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    bu: &str,
    reason: &str,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let b = st
        .bus
        .get(bu)
        .cloned()
        .ok_or_else(|| Error::new(Reason::NotFound, "bu not found"))?;
    if b.team != a.team || !authz::is_below(st, &a.id, &b.head) {
        return refuse(Reason::NoGrant, "not a subordinate bu");
    }
    let bus = bu_descendants(st, bu);
    let scopes: Vec<_> = st
        .duties
        .values()
        .filter(|d| bus.contains(&d.bu) && duty_open(d.status))
        .flat_map(|d| d.scope.iter().cloned())
        .collect();
    authz::require(st, &a.id, Verb::Cancel, &scopes)?;
    let reason = if reason.trim().is_empty() {
        "사유 없음"
    } else {
        reason
    };
    let affected = cancel_bu(st, now, bu);
    changed(
        st,
        now,
        &a.id,
        &affected,
        &format!("bu {bu} cancelled: {reason}"),
        Notify::Act(NoticeKind::Release),
    );
    Ok(out("bu cancelled", vec![bu.into()]))
}

/// Recruit `alias` into `bu` (verb `open` over that bu) as a pending member.
pub fn member_add(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    bu: &str,
    alias: &str,
    title: Option<&str>,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    authz::require(st, &a.id, Verb::Open, &[])?;
    let b = st
        .bus
        .get(bu)
        .cloned()
        .ok_or_else(|| Error::new(Reason::NotFound, "bu not found"))?;
    if b.team != a.team || !(b.head == a.id || authz::is_below(st, &a.id, &b.head)) {
        return refuse(Reason::NoGrant, "not a subordinate bu");
    }
    if authz::bu_cancelled(st, bu) {
        return refuse(Reason::Cancelled, "bu cancelled");
    }
    if authz::alias_holder(st, alias).is_some() {
        return refuse(Reason::Conflict, "alias already assigned");
    }
    let id = add_member(st, now, &a.team, bu, &b.head, alias, title);
    changed(
        st,
        now,
        &a.id,
        &[b.head],
        &format!("member {id} ({alias}) added; confirmation pending"),
        Notify::Seat(&id),
    );
    Ok(out("member pending", vec![id]))
}

/// Move a member to another bu below the actor (verb `reassign`).
pub fn member_move(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    member: &str,
    bu: &str,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    authz::require(st, &a.id, Verb::Reassign, &[])?;
    let m = find_member(st, member)?.clone();
    let b = st
        .bus
        .get(bu)
        .cloned()
        .ok_or_else(|| Error::new(Reason::NotFound, "bu not found"))?;
    if b.head == m.id || authz::is_below(st, &m.id, &b.head) {
        return refuse(Reason::Conflict, "superior cycle");
    }
    below(st, &a, &m)?;
    if b.team != a.team || !(b.head == a.id || authz::is_below(st, &a.id, &b.head)) {
        return refuse(Reason::NoGrant, "target bu is outside command");
    }
    if authz::bu_cancelled(st, bu) {
        return refuse(Reason::Cancelled, "target bu cancelled");
    }
    if st
        .bus
        .values()
        .any(|b| b.head == m.id && b.status == BuStatus::Open)
    {
        return refuse(
            Reason::Conflict,
            "close or hand over headed bu before moving",
        );
    }
    let m = st.members.get_mut(&m.id).unwrap();
    m.bu = bu.into();
    m.superior = Some(b.head);
    let id = m.id.clone();
    retitle(st, &id);
    changed(
        st,
        now,
        &a.id,
        std::slice::from_ref(&id),
        &format!("member {id} moved to bu {bu}"),
        Notify::Act(NoticeKind::Update),
    );
    Ok(out("member moved", vec![id]))
}

/// Re-point a member below the actor at a new alias (verb `reassign`).
pub fn member_rebind(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    member: &str,
    new_alias: &str,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    authz::require(st, &a.id, Verb::Reassign, &[])?;
    let m = find_member(st, member)?.clone();
    below(st, &a, &m)?;
    rebind(st, now, &a.id, &m.id, new_alias)?;
    Ok(out("rebind pending", vec![m.id]))
}

/// Change a display title (commander, or superior of the member).
pub fn title_set(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    member: &str,
    title: &str,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let m = find_member(st, member)?.clone();
    if !(st.teams[&a.team].commander == a.id && m.team == a.team
        || authz::is_below(st, &a.id, &m.id))
    {
        return refuse(
            Reason::NoGrant,
            "only commander or superior may change title",
        );
    }
    if title.trim().is_empty() {
        return refuse(Reason::InvalidArgument, "empty title");
    }
    st.members.get_mut(&m.id).unwrap().title = title.into();
    changed(
        st,
        now,
        &a.id,
        std::slice::from_ref(&m.id),
        &format!("member {} title changed to '{title}'", m.id),
        Notify::Record,
    );
    Ok(out("title changed", vec![m.id]))
}

/// Delegate `verbs`/`scope` to a member below (attenuated: must be within the
/// actor's own effective grants; `open` only if the actor holds it).
pub fn grant(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    grantee: &str,
    verbs: &[Verb],
    scope: &[String],
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let m = find_member(st, grantee)?.clone();
    below(st, &a, &m)?;
    if verbs.is_empty() {
        return refuse(Reason::InvalidArgument, "empty grant verbs");
    }
    let scope = scope::normalize_list(scope)?;
    scope_for_verbs(verbs, &scope)?;
    for verb in verbs {
        authz::require(st, &a.id, *verb, &scope)?;
    }
    let id = st.mint("g");
    st.grants.insert(
        id.clone(),
        Grant {
            id: id.clone(),
            team: a.team,
            grantor: Some(a.id.clone()),
            grantee: m.id.clone(),
            verbs: verbs.iter().copied().collect(),
            scope,
            status: GrantStatus::Active,
            evidence: None,
            created_at: now,
        },
    );
    changed(
        st,
        now,
        &a.id,
        &[m.id],
        &format!("grant {id} delegated"),
        Notify::Record,
    );
    Ok(out("delegated", vec![id]))
}

pub fn revoke(st: &mut State, now: Ms, actor: &Actor, grant: &str) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let g = st
        .grants
        .get(grant)
        .cloned()
        .ok_or_else(|| Error::new(Reason::NotFound, "grant not found"))?;
    if g.grantor.is_none() {
        return refuse(
            Reason::NoGrant,
            "root grant can only be removed by a user root directive",
        );
    }
    if g.team != a.team
        || g.grantor.as_deref() != Some(&a.id) && st.teams[&a.team].commander != a.id
    {
        return refuse(Reason::NoGrant, "not grant issuer or commander");
    }
    st.grants.get_mut(grant).unwrap().status = GrantStatus::Revoked;
    changed(
        st,
        now,
        &a.id,
        &[g.grantee],
        &format!("grant {grant} revoked"),
        Notify::Act(NoticeKind::Update),
    );
    Ok(out("revoked", vec![grant.into()]))
}

// ----- duties (소임) -----

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DutySpec {
    pub intent: String,
    pub outcome: String,
    pub scope: Vec<String>,
    pub decision_rights: String,
    pub escalate_on: Vec<String>,
    pub done_criteria: String,
    pub plan_ref: Option<String>,
    pub exec_root: Option<String>,
    /// The user's words this duty answers; the caller resolves it into
    /// `source` against its own session log before the transaction.
    #[serde(default)]
    pub source_quote: Option<String>,
    #[serde(skip)]
    pub source: Option<Source>,
}

impl DutySpec {
    /// A duty says what is owed and how to check it.
    fn require_terms(&self) -> Result<()> {
        for (term, text) in [
            ("an outcome", &self.outcome),
            ("done criteria", &self.done_criteria),
        ] {
            if text.trim().is_empty() {
                return refuse(Reason::InvalidArgument, format!("a duty needs {term}"));
            }
        }
        Ok(())
    }

    /// A quote that was not resolved into a verified source is refused.
    fn verified_source(&self) -> Result<Option<Source>> {
        match (&self.source_quote, &self.source) {
            (Some(_), None) => refuse(Reason::NoUserEvidence, "source quote was not verified"),
            (_, source) => Ok(source.clone()),
        }
    }
}

/// Issue a duty to a member below (verb `assign`, scope within grant).
pub fn duty_issue(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    assignee: &str,
    spec: DutySpec,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let m = find_member(st, assignee)?.clone();
    below(st, &a, &m)?;
    authz::require(st, &a.id, Verb::Assign, &spec.scope)?;
    spec.require_terms()?;
    let scope = scope::normalize_list(&spec.scope)?;
    let source = spec.verified_source()?;
    let id = st.mint("d");
    st.duties.insert(
        id.clone(),
        Duty {
            id: id.clone(),
            team: a.team,
            bu: m.bu,
            assignee: m.id.clone(),
            issuer: a.id.clone(),
            intent: spec.intent,
            outcome: spec.outcome,
            scope,
            decision_rights: spec.decision_rights,
            escalate_on: spec.escalate_on,
            done_criteria: spec.done_criteria,
            plan_ref: spec.plan_ref,
            exec_root: spec.exec_root,
            status: DutyStatus::Proposed,
            version: 1,
            note: None,
            created_at: now,
            updated_at: now,
            hold: None,
            source,
            schedule_ref: None,
            wait: None,
        },
    );
    let message = format!("new duty {id} '{}' proposed", st.duties[&id].outcome);
    changed(
        st,
        now,
        &a.id,
        &[m.id],
        &message,
        Notify::Act(NoticeKind::Update),
    );
    Ok(out(
        if st.duties[&id].scope.is_empty() {
            "duty issued (no scope: the assignee can take no lease)"
        } else {
            "duty issued"
        },
        vec![id],
    ))
}

/// Assignee accepts (`accept = true`) or declines with a reason.
pub fn duty_respond(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    duty: &str,
    version: Option<u64>,
    accept: bool,
    note: Option<&str>,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let d = find_duty(st, duty)?.clone();
    if d.assignee != a.id {
        return refuse(Reason::NoGrant, "only assignee may respond");
    }
    if d.status == DutyStatus::Cancelled || authz::bu_cancelled(st, &d.bu) {
        return refuse(Reason::Cancelled, "duty cancelled");
    }
    if version.is_some_and(|v| v != d.version) || d.status != DutyStatus::Proposed {
        return refuse(Reason::Conflict, "duty version or status changed");
    }
    if !accept && note.is_none_or(|n| n.trim().is_empty()) {
        return refuse(Reason::InvalidArgument, "decline requires reason");
    }
    if accept {
        authz::not_held(st, &d)?;
    }
    let d = st.duties.get_mut(duty).unwrap();
    d.status = if accept {
        DutyStatus::Accepted
    } else {
        DutyStatus::Declined
    };
    d.note = note.map(str::to_owned);
    d.version += 1;
    d.updated_at = now;
    let issuer = d.issuer.clone();
    changed(
        st,
        now,
        &a.id,
        &[issuer],
        &format!(
            "duty {duty} {}",
            if accept { "accepted" } else { "declined" }
        ),
        if accept {
            Notify::Record
        } else {
            Notify::Act(NoticeKind::Update)
        },
    );
    Ok(out("duty response recorded", vec![duty.into()]))
}

/// Assignee marks blocked (with note) or unblocked, or declares done.
pub fn duty_progress(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    duty: &str,
    status: crate::model::DutyStatus,
    note: Option<&str>,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let d = find_duty(st, duty)?.clone();
    if d.assignee != a.id {
        return refuse(Reason::NoGrant, "only assignee may declare progress");
    }
    if d.status == DutyStatus::Cancelled || authz::bu_cancelled(st, &d.bu) {
        return refuse(Reason::Cancelled, "duty cancelled");
    }
    if !matches!(d.status, DutyStatus::Accepted | DutyStatus::Blocked)
        || !matches!(
            status,
            DutyStatus::Accepted | DutyStatus::Blocked | DutyStatus::Done | DutyStatus::HandedOff
        )
    {
        return refuse(Reason::Conflict, "invalid duty transition");
    }
    if matches!(status, DutyStatus::Blocked | DutyStatus::HandedOff)
        && note.is_none_or(|n| n.trim().is_empty())
    {
        return refuse(Reason::InvalidArgument, "blocked/handoff requires note");
    }
    authz::not_held(st, &d)?;
    let d = st.duties.get_mut(duty).unwrap();
    d.status = status;
    d.wait = None;
    d.note = note.map(str::to_owned);
    d.version += 1;
    d.updated_at = now;
    let issuer = d.issuer.clone();
    changed(
        st,
        now,
        &a.id,
        &[issuer],
        &format!("duty {duty} progress: {status:?}"),
        if status == DutyStatus::Accepted {
            Notify::Record
        } else {
            Notify::Act(NoticeKind::Update)
        },
    );
    Ok(out("duty progress recorded", vec![duty.into()]))
}

/// Issuer or a holder of `amend` above changes a duty (bumps version).
pub fn duty_amend(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    duty: &str,
    version: u64,
    spec: DutySpec,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let d = find_duty(st, duty)?.clone();
    if a.team != d.team || !(a.id == d.issuer || authz::is_below(st, &a.id, &d.assignee)) {
        return refuse(Reason::NoGrant, "duty outside command");
    }
    if d.status == DutyStatus::Cancelled || authz::bu_cancelled(st, &d.bu) {
        return refuse(Reason::Cancelled, "duty cancelled");
    }
    if version != d.version || !duty_open(d.status) {
        return refuse(Reason::Conflict, "duty version or status changed");
    }
    spec.require_terms()?;
    let scope = scope::normalize_list(&spec.scope)?;
    let source = spec.verified_source()?;
    let mut required = d.scope.clone();
    required.extend(scope.iter().cloned());
    authz::require(st, &a.id, Verb::Amend, &required)?;
    let d = st.duties.get_mut(duty).unwrap();
    d.intent = spec.intent;
    d.outcome = spec.outcome;
    d.scope = scope;
    d.decision_rights = spec.decision_rights;
    d.escalate_on = spec.escalate_on;
    d.done_criteria = spec.done_criteria;
    d.plan_ref = spec.plan_ref;
    d.exec_root = spec.exec_root;
    if source.is_some() {
        d.source = source;
    }
    d.version += 1;
    d.updated_at = now;
    d.status = DutyStatus::Proposed;
    d.wait = None;
    let assignee = d.assignee.clone();
    changed(
        st,
        now,
        &a.id,
        &[assignee],
        &format!("duty {duty} amended; acceptance required"),
        Notify::Act(NoticeKind::Update),
    );
    Ok(out("duty amended", vec![duty.into()]))
}

/// Cancel a duty (verb `cancel` over its assignee).
pub fn duty_cancel(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    duty: &str,
    reason: &str,
) -> Result<Outcome> {
    let reason = if reason.trim().is_empty() {
        "사유 없음"
    } else {
        reason
    };
    let a = authz::check_actor(st, actor)?.clone();
    let d = find_duty(st, duty)?.clone();
    let m = find_member(st, &d.assignee)?;
    below(st, &a, m)?;
    authz::require(st, &a.id, Verb::Cancel, &d.scope)?;
    if !duty_open(d.status) {
        return refuse(Reason::Conflict, "duty already terminal");
    }
    let d = st.duties.get_mut(duty).unwrap();
    d.status = DutyStatus::Cancelled;
    d.wait = None;
    d.note = Some(reason.into());
    d.version += 1;
    d.updated_at = now;
    let assignee = d.assignee.clone();
    changed(
        st,
        now,
        &a.id,
        &[assignee],
        &format!("duty {duty} cancelled: {reason}"),
        Notify::Act(NoticeKind::Release),
    );
    Ok(out("duty cancelled", vec![duty.into()]))
}

/// What a wait names, before it is resolved against the state.
#[derive(Debug, Clone)]
pub enum WaitFor {
    /// A lease key inside the duty's own scope.
    Lease(String),
    /// A member of the duty's team, by alias, title or id.
    Member(String),
}

#[derive(Debug, Clone)]
pub struct WaitSpec {
    pub on: WaitFor,
    /// 30 minutes when absent; capped at 8 hours, as a lease's is.
    pub ttl_ms: Option<Ms>,
    pub note: String,
}

/// The assignee records what an accepted duty waits on, or clears it with
/// `None`. Stall detection leaves the duty alone while the wait holds, so
/// waiting on purpose is not reported as resting.
pub fn duty_wait(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    duty: &str,
    wait: Option<WaitSpec>,
    version: Option<u64>,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let d = find_duty(st, duty)?.clone();
    if d.assignee != a.id {
        return refuse(Reason::NoGrant, "only assignee may record a wait");
    }
    if d.status == DutyStatus::Cancelled || authz::bu_cancelled(st, &d.bu) {
        return refuse(Reason::Cancelled, "duty cancelled");
    }
    if version.is_some_and(|v| v != d.version) || d.status != DutyStatus::Accepted {
        return refuse(Reason::Conflict, "duty version or status changed");
    }
    authz::not_held(st, &d)?;
    let (wait, text) = match wait {
        None if d.wait.is_none() => return refuse(Reason::Conflict, "duty has no wait"),
        None => (None, format!("duty {duty} no longer waits")),
        Some(spec) => {
            let (on, named) = match spec.on {
                WaitFor::Lease(raw) => {
                    let key = scope::parse(&raw)?.as_string();
                    // Another duty's scope would let a wide lease hide this one.
                    if !scope::within(std::slice::from_ref(&key), &d.scope)? {
                        return refuse(
                            Reason::OutOfScope,
                            format!("{key} lies outside the scope of duty {duty}"),
                        );
                    }
                    (WaitOn::Lease { key: key.clone() }, key)
                }
                WaitFor::Member(raw) => {
                    let id = authz::resolve_member(st, Some(&d.team), &raw)?;
                    let m = &st.members[&id];
                    if m.team != d.team || m.status != MemberStatus::Active {
                        return refuse(
                            Reason::NotMember,
                            format!("{raw} is not an active member of the duty's team"),
                        );
                    }
                    if id == a.id {
                        return refuse(
                            Reason::InvalidArgument,
                            "a duty cannot wait on its assignee",
                        );
                    }
                    let alias = m.binding.alias.clone();
                    (WaitOn::Member { id }, alias)
                }
            };
            let wait = Wait {
                on,
                note: spec.note,
                at: now,
                until: now.saturating_add(ttl(spec.ttl_ms)?),
            };
            (Some(wait), format!("duty {duty} waits on {named}"))
        }
    };
    let d = st.duties.get_mut(duty).unwrap();
    d.wait = wait;
    d.version += 1;
    d.updated_at = now;
    let issuer = d.issuer.clone();
    changed(st, now, &a.id, &[issuer], &text, Notify::Record);
    Ok(out("duty wait recorded", vec![duty.into()]))
}

// ----- leases -----

/// Acquire a lease; the key must sit inside one of the actor's accepted
/// duty scopes. `ttl` capped at 8 h. Refuses `leased_by` on conflict.
pub fn lease_acquire(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    key: &str,
    mode: LeaseMode,
    ttl_ms: Option<Ms>,
    reason: &str,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let key = scope::parse(key)?;
    let key_text = key.as_string();
    lease_scope(st, &a.id, &key_text, "lease requires accepted duty scope")?;
    let ttl = ttl(ttl_ms)?;
    expire_leases(st, now);
    if let Some(l) = conflicting_leases(st, &a.team, &key, mode, now)?.first() {
        return refuse(
            Reason::LeasedBy,
            format!(
                "{} holds {} ({}) in team {} ({})",
                l.holder, l.key, l.id, st.teams[&l.team].name, l.team,
            ),
        );
    }
    let id = st.mint("l");
    st.leases.insert(
        id.clone(),
        Lease {
            id: id.clone(),
            team: a.team,
            key: key_text,
            mode,
            holder: a.id.clone(),
            holder_session: a.binding.session_id.unwrap(),
            reason: reason.into(),
            acquired_at: now,
            expires_at: now.saturating_add(ttl),
        },
    );
    changed(st, now, &a.id, &[], "lease acquired", Notify::Record);
    Ok(out("lease acquired", vec![id]))
}

/// A lease key must sit inside an accepted duty of `member` that no hold
/// covers. Inside only held duties it is refused `held`; elsewhere
/// `out_of_scope`.
fn lease_scope(st: &State, member: &str, key: &str, missing: &str) -> Result<()> {
    let accepted: Vec<_> = st
        .duties
        .values()
        .filter(|d| {
            d.assignee == member
                && d.status == DutyStatus::Accepted
                && !authz::bu_cancelled(st, &d.bu)
        })
        .collect();
    let (held, free): (Vec<_>, Vec<_>) = accepted
        .into_iter()
        .partition(|d| !authz::holds(st, d).is_empty());
    let scopes =
        |ds: &[&Duty]| -> Vec<String> { ds.iter().flat_map(|d| d.scope.iter().cloned()).collect() };
    let key = std::slice::from_ref(&key.to_owned()).to_vec();
    if scope::within(&key, &scopes(&free))? {
        return Ok(());
    }
    for d in &held {
        if scope::within(&key, &d.scope)? {
            return authz::not_held(st, d);
        }
    }
    if scope::within(&key, &scopes(&held))? {
        return refuse(Reason::Held, "lease scope lies in held duties");
    }
    if free.is_empty() && held.is_empty() {
        return refuse(
            Reason::OutOfScope,
            format!(
                "{missing}: no accepted duty; accept one whose scope covers {}",
                key[0]
            ),
        );
    }
    refuse(
        Reason::OutOfScope,
        format!("{missing}: {}", scope::explain(&key, &scopes(&free))),
    )
}

pub fn lease_renew(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    lease: &str,
    ttl_ms: Option<Ms>,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let ttl = ttl(ttl_ms)?;
    let l = st
        .leases
        .get(lease)
        .cloned()
        .ok_or_else(|| Error::new(Reason::NotFound, "lease not found"))?;
    if l.holder != a.id || l.holder_session != actor.session_id {
        return refuse(Reason::NoGrant, "not lease holder");
    }
    if l.expires_at <= now {
        return refuse(Reason::Conflict, "lease expired");
    }
    lease_scope(st, &a.id, &l.key, "accepted duty no longer covers lease")?;
    st.leases.get_mut(lease).unwrap().expires_at = now.saturating_add(ttl);
    changed(st, now, &a.id, &[], "lease renewed", Notify::Record);
    Ok(out("lease renewed", vec![lease.into()]))
}

pub fn lease_release(st: &mut State, now: Ms, actor: &Actor, lease: &str) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let l = st
        .leases
        .get(lease)
        .ok_or_else(|| Error::new(Reason::NotFound, "lease not found"))?;
    if l.holder != a.id || l.holder_session != actor.session_id {
        return refuse(Reason::NoGrant, "not lease holder");
    }
    st.leases.remove(lease);
    changed(st, now, &a.id, &[], "lease released", Notify::Record);
    Ok(out("lease released", vec![lease.into()]))
}

/// Force release by a holder of `arbitrate` above the lease holder.
pub fn lease_force_release(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    lease: &str,
    reason: &str,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let l = st
        .leases
        .get(lease)
        .cloned()
        .ok_or_else(|| Error::new(Reason::NotFound, "lease not found"))?;
    authz::require(st, &a.id, Verb::Arbitrate, std::slice::from_ref(&l.key))?;
    below(st, &a, find_member(st, &l.holder)?)?;
    st.leases.remove(lease);
    changed(
        st,
        now,
        &a.id,
        &[l.holder],
        &format!("lease {lease} force released: {reason}"),
        Notify::Act(NoticeKind::Update),
    );
    Ok(out("lease force released", vec![lease.into()]))
}

/// Drop expired leases (called at the start of every transaction).
pub fn expire_leases(st: &mut State, now: Ms) {
    st.leases
        .retain(|_, lease| lease_live(&st.members, lease, now));
}

/// Whether a lease still binds: unexpired, and held by an active member
/// through the session that took it. `expire_leases` drops every other one;
/// a reader that cannot write applies the same test instead.
pub(crate) fn lease_live(
    members: &std::collections::BTreeMap<String, Member>,
    lease: &Lease,
    now: Ms,
) -> bool {
    lease.expires_at > now
        && members.get(&lease.holder).is_some_and(|m| {
            m.binding.state == BindingState::Bound
                && m.binding.session_id.as_deref() == Some(&lease.holder_session)
                && m.status == MemberStatus::Active
        })
}

/// The live leases that `key`, taken in `mode` by a member of `team`, would
/// collide with: held in that team or in an active team of the same
/// non-empty project, overlapping it, and exclusive on either side.
pub(crate) fn conflicting_leases<'a>(
    st: &'a State,
    team: &str,
    key: &scope::Pattern,
    mode: LeaseMode,
    now: Ms,
) -> Result<Vec<&'a Lease>> {
    let project = st.teams.get(team).map_or("", |team| team.project.as_str());
    let mut hits = Vec::new();
    for l in st.leases.values().filter(|l| {
        lease_live(&st.members, l, now)
            && (l.team == team
                || (!project.is_empty()
                    && st.teams.get(&l.team).is_some_and(|other| {
                        other.status == TeamStatus::Active && other.project == project
                    })))
    }) {
        if (mode == LeaseMode::Exclusive || l.mode == LeaseMode::Exclusive)
            && scope::parse(&l.key)?.overlaps(key)
        {
            hits.push(l);
        }
    }
    Ok(hits)
}

// ----- escalations and records -----

/// Raise to the superior; if vacant, the nearest live ancestor; if none,
/// the user's queue (`to = None`).
pub fn escalate(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    duty: Option<&str>,
    question: &str,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    if let Some(duty) = duty {
        let d = find_duty(st, duty)?;
        if d.assignee != a.id {
            return refuse(Reason::NoGrant, "not duty assignee");
        }
    }
    if question.trim().is_empty() {
        return refuse(Reason::InvalidArgument, "empty escalation");
    }
    let to = live_superior(st, &a.id);
    // One open question per asker and duty: the same question is reused
    // (rerouted if its recipient can no longer answer), a different one
    // replaces it.
    let open = st
        .escalations
        .values()
        .find(|e| e.status == EscalationStatus::Open && e.from == a.id && e.duty.as_deref() == duty)
        .cloned();
    let mut replaced = None;
    if let Some(e) = open {
        if same_question(&e.question, question) {
            if e.to == to {
                return Ok(out("escalation reused", vec![e.id]));
            }
            st.escalations.get_mut(&e.id).unwrap().to = to.clone();
            changed(
                st,
                now,
                &a.id,
                &to.into_iter().collect::<Vec<_>>(),
                &format!("escalation {} rerouted: {}", e.id, e.question),
                Notify::Act(NoticeKind::Update),
            );
            return Ok(out("escalation rerouted", vec![e.id]));
        }
        replaced = Some(e.id);
    }
    let id = st.mint("e");
    if let Some(old) = &replaced {
        let e = st.escalations.get_mut(old).unwrap();
        e.status = EscalationStatus::Superseded;
        e.closed_at = Some(now);
        e.superseded_by = Some(id.clone());
    }
    st.escalations.insert(
        id.clone(),
        Escalation {
            id: id.clone(),
            team: a.team,
            from: a.id.clone(),
            to: to.clone(),
            duty: duty.map(str::to_owned),
            question: question.into(),
            status: EscalationStatus::Open,
            answer: None,
            created_at: now,
            answered_at: None,
            closed_at: None,
            superseded_by: None,
        },
    );
    let text = match &replaced {
        Some(old) => format!("escalation {id} raised (replaces {old}): {question}"),
        None => format!("escalation {id} raised: {question}"),
    };
    changed(
        st,
        now,
        &a.id,
        &to.into_iter().collect::<Vec<_>>(),
        &text,
        Notify::Act(NoticeKind::Update),
    );
    match replaced {
        Some(old) => Ok(out(
            &format!("escalation raised; superseded {old}"),
            vec![id, old],
        )),
        None => Ok(out("escalation raised", vec![id])),
    }
}

fn same_question(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    norm(a) == norm(b)
}

/// The asker clears an open escalation; later progress never clears one.
pub fn escalation_withdraw(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    escalation: &str,
    note: Option<&str>,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let e = st.escalations.get(escalation).cloned().ok_or_else(|| {
        Error::new(
            Reason::NotFound,
            "escalation not found; closed history may be in the archive",
        )
    })?;
    if e.from != a.id || e.team != a.team {
        return refuse(Reason::NoGrant, "only the asker may withdraw");
    }
    if e.status != EscalationStatus::Open {
        return refuse(Reason::Conflict, "escalation is not open");
    }
    let closed = st.escalations.get_mut(escalation).unwrap();
    closed.status = EscalationStatus::Withdrawn;
    closed.closed_at = Some(now);
    let why = note
        .filter(|n| !n.trim().is_empty())
        .map(|n| format!(": {n}"))
        .unwrap_or_default();
    changed(
        st,
        now,
        &a.id,
        &e.to.into_iter().collect::<Vec<_>>(),
        &format!("escalation {escalation} withdrawn{why}"),
        Notify::Act(NoticeKind::Update),
    );
    Ok(out("escalation withdrawn", vec![escalation.into()]))
}

/// The nearest superior of `member` that can answer: active, bound and not in
/// a cancelled bu. `None` is the user's queue.
fn live_superior(st: &State, member: &str) -> Option<String> {
    let mut to = st.members.get(member).and_then(|m| m.superior.clone());
    let mut seen = std::collections::BTreeSet::new();
    while let Some(id) = &to {
        if !seen.insert(id.clone()) {
            return None;
        }
        let m = st.members.get(id)?;
        if live_recipient(st, m) {
            return to;
        }
        to = m.superior.clone();
    }
    None
}

fn live_recipient(st: &State, m: &crate::model::Member) -> bool {
    m.status == MemberStatus::Active
        && m.binding.state == BindingState::Bound
        && !authz::bu_cancelled(st, &m.bu)
}

/// Run after every committed change: an open escalation whose recipient can
/// no longer answer moves to the asker's nearest live superior (or the
/// user's queue), so a vacancy, dismissal, cancel or rebind never strands it.
pub fn reroute_escalations(st: &mut State, now: Ms) {
    let stranded: Vec<(String, String, Option<String>)> = st
        .escalations
        .values()
        .filter(|e| e.status == EscalationStatus::Open)
        .filter_map(|e| {
            let to = e.to.as_ref()?;
            let live = st.members.get(to).is_some_and(|m| live_recipient(st, m));
            // An asker that can no longer act on an answer interrupts nobody.
            let asker_live = st
                .members
                .get(&e.from)
                .is_some_and(|m| live_recipient(st, m));
            let next = if asker_live {
                live_superior(st, &e.from)
            } else {
                None
            };
            (!live).then(|| (e.id.clone(), e.from.clone(), next))
        })
        .collect();
    for (id, from, to) in stranded {
        let e = st.escalations.get_mut(&id).unwrap();
        e.to = to.clone();
        let question = e.question.clone();
        changed(
            st,
            now,
            &from,
            &to.into_iter().collect::<Vec<_>>(),
            &format!("escalation {id} rerouted: {question}"),
            Notify::Act(NoticeKind::Update),
        );
    }
}

pub fn escalation_answer(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    escalation: &str,
    answer: &str,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let e = st.escalations.get(escalation).cloned().ok_or_else(|| {
        Error::new(
            Reason::NotFound,
            "escalation not found; closed history may be in the archive",
        )
    })?;
    if e.to.as_deref() != Some(&a.id) || e.team != a.team {
        return refuse(Reason::NoGrant, "not escalation recipient");
    }
    if e.status != EscalationStatus::Open {
        return refuse(Reason::Conflict, "already answered");
    }
    let e = st.escalations.get_mut(escalation).unwrap();
    e.status = EscalationStatus::Answered;
    e.answer = Some(answer.into());
    e.answered_at = Some(now);
    e.closed_at = Some(now);
    let from = e.from.clone();
    changed(
        st,
        now,
        &a.id,
        &[from],
        &format!("escalation {escalation} answered: {answer}"),
        Notify::Act(NoticeKind::Update),
    );
    Ok(out("escalation answered", vec![escalation.into()]))
}

pub fn record_add(
    st: &mut State,
    now: Ms,
    actor: &Actor,
    kind: RecordKind,
    refs: &[String],
    text: &str,
) -> Result<Outcome> {
    let a = authz::check_actor(st, actor)?.clone();
    let id = st.mint("r");
    st.records.push(Record {
        id: id.clone(),
        team: a.team,
        kind,
        author: a.id,
        refs: refs.to_vec(),
        text: text.into(),
        at: now,
    });
    Ok(out("record added", vec![id]))
}

// ----- dev fixture -----

/// Seed spec for `gaebu dev seed` (non-default home only).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SeedSpec {
    pub team: String,
    pub project: String,
    pub commander_alias: String,
    pub commander_session: Option<String>,
    pub commander_tool: Option<Tool>,
    /// Members as (alias, session id, tool); bound immediately when a session id is given.
    pub members: Vec<(String, Option<String>, Option<Tool>)>,
}

/// Build a fixture team with `Attest::Fixture` evidence. The caller (CLI)
/// must have refused on the default home already.
pub fn dev_seed(st: &mut State, now: Ms, spec: &SeedSpec) -> Result<Outcome> {
    let ev = Evidence {
        session_id: "fixture".into(),
        prompt_seq: now,
        sha256: format!("fixture-{}-{now}", spec.team),
        attest: Attest::Fixture,
        quote: "development fixture".into(),
        at: now,
        strength: crate::model::Strength::Explicit,
    };
    let appointed = root_appoint(
        st,
        now,
        &ev,
        &spec.commander_alias,
        Some(&spec.team),
        &spec.project,
        None,
    )?;
    if let Some(session) = &spec.commander_session {
        confirm_binding(
            st,
            now,
            session,
            spec.commander_tool.unwrap_or(Tool::Codex),
            &spec.commander_alias,
        )?;
    }
    let aliases: Vec<_> = spec.members.iter().map(|(a, _, _)| a.clone()).collect();
    root_assign(st, now, &ev, &aliases, &spec.commander_alias)?;
    for (alias, session, tool) in &spec.members {
        if let Some(session) = session {
            confirm_binding(st, now, session, tool.unwrap_or(Tool::Codex), alias)?;
        }
    }
    Ok(appointed)
}

fn out(summary: &str, ids: Vec<String>) -> Outcome {
    Outcome {
        summary: summary.into(),
        ids,
    }
}
pub(crate) fn require_root_evidence(st: &State, ev: &Evidence) -> Result<()> {
    if ev.at <= st.root_evidence_floor {
        return refuse(
            Reason::NoUserEvidence,
            "evidence predates purged history; restate the instruction",
        );
    }
    Ok(())
}

/// Refuse words older than a later directive that took `action` on `target`:
/// a command retried late must not undo what the human said since.
fn refuse_overruled(st: &State, ev: &Evidence, action: &str, target: &str) -> Result<()> {
    let suffix = format!(":{action}:{target}");
    let overruled = st.root_actions.iter().any(|(key, done)| {
        key.ends_with(&suffix) && done.evidence.as_ref().is_some_and(|e| e.at > ev.at)
    });
    if overruled {
        return refuse(
            Reason::NoUserEvidence,
            format!("the human ordered {action} of {target} after these words; ask again"),
        );
    }
    Ok(())
}

/// Refuse words older than the cancellation of a team `alias` commanded.
fn refuse_cancelled_since(st: &State, ev: &Evidence, alias: &str) -> Result<()> {
    for team in st.teams.values().filter(|team| {
        st.members
            .get(&team.commander)
            .is_some_and(|m| m.binding.alias == alias)
    }) {
        refuse_overruled(st, ev, "cancel-team", &team.id)?;
    }
    Ok(())
}

pub(crate) fn root_key(ev: &Evidence, action: &str, target: &str) -> String {
    format!("{}:{}:{action}:{target}", ev.session_id, ev.prompt_seq)
}
pub(crate) fn root_done(st: &mut State, now: Ms, ev: &Evidence, key: String, team: &str) {
    st.root_actions.insert(
        key,
        RootAction {
            team: team.into(),
            rev: st.rev.saturating_add(1),
            at: now,
            evidence: Some(ev.clone()),
        },
    );
}
/// Assign, amend, cancel and arbitrate are checked against the grant's scope
/// at every use, so delegating them over no scope would only leave a grant
/// that refuses everything later. Reassign and open also work unscoped.
fn scope_for_verbs(verbs: &[Verb], scope: &[String]) -> Result<()> {
    let scoped: Vec<String> = verbs
        .iter()
        .filter(|v| {
            matches!(
                v,
                Verb::Assign | Verb::Amend | Verb::Cancel | Verb::Arbitrate
            )
        })
        .map(|v| format!("{v:?}").to_lowercase())
        .collect();
    if scope.is_empty() && !scoped.is_empty() {
        return refuse(
            Reason::InvalidArgument,
            format!(
                "{} need a scope: pass --scope, e.g. src/** or res:<name>",
                scoped.join(", ")
            ),
        );
    }
    Ok(())
}
fn same_prompt(a: &Evidence, b: &Evidence) -> bool {
    a.session_id == b.session_id && a.prompt_seq == b.prompt_seq
}
fn newer(ev: &Evidence, at: Ms) -> Result<()> {
    if ev.at <= at {
        refuse(
            Reason::NoUserEvidence,
            "evidence must be recorded after designation",
        )
    } else {
        Ok(())
    }
}
fn pending(alias: &str, now: Ms) -> Binding {
    Binding {
        state: BindingState::Pending,
        alias: alias.into(),
        tool: None,
        session_id: None,
        designated_at: now,
        bound_at: None,
        vacated_at: None,
        vacated_reason: None,
    }
}
fn find_member<'a>(st: &'a State, id: &str) -> Result<&'a Member> {
    st.members
        .get(id)
        .or_else(|| authz::seat_for_alias(st, id))
        .ok_or_else(|| Error::new(Reason::NotFound, "member not found"))
}
fn alias_member<'a>(st: &'a State, alias: &str) -> Result<&'a Member> {
    authz::seat_for_alias(st, alias)
        .ok_or_else(|| Error::new(Reason::NotFound, "alias not assigned"))
}
fn find_duty<'a>(st: &'a State, id: &str) -> Result<&'a Duty> {
    st.duties.get(id).ok_or_else(|| {
        Error::new(
            Reason::NotFound,
            "duty not found; try duty show for archived contracts",
        )
    })
}
fn below(st: &State, a: &Member, m: &Member) -> Result<()> {
    if a.team != m.team || !authz::is_below(st, &a.id, &m.id) {
        return refuse(Reason::NoGrant, "target is outside command subtree");
    }
    if m.status != MemberStatus::Active {
        return refuse(Reason::NotMember, "target dismissed");
    }
    if authz::bu_cancelled(st, &m.bu) {
        return refuse(Reason::Cancelled, "target bu cancelled");
    }
    Ok(())
}
/// The seat a member holds now, which decides the pool its title comes from.
pub(crate) fn seat_of(st: &State, member: &Member) -> titles::Seat {
    if st
        .teams
        .get(&member.team)
        .is_some_and(|t| t.commander == member.id)
    {
        titles::Seat::Commander
    } else if st
        .bus
        .values()
        .any(|b| b.head == member.id && b.status == BuStatus::Open)
    {
        titles::Seat::Head
    } else {
        staff_seat(st, &member.bu)
    }
}
fn staff_seat(st: &State, bu: &str) -> titles::Seat {
    if st.bus.get(bu).is_some_and(|b| b.parent.is_some()) {
        titles::Seat::SubStaff
    } else {
        titles::Seat::RootStaff
    }
}
/// A title for `member` in `seat`. Heads do not repeat within the team and
/// 속관 do not repeat within `bu`; the same staff title may appear in two bus.
fn pick_title(st: &State, team: &str, bu: &str, seat: titles::Seat, member: &str) -> String {
    let taken: Vec<_> = st
        .members
        .values()
        .filter(|m| m.id != member && m.status == MemberStatus::Active)
        .filter(|m| match seat {
            titles::Seat::Commander => false,
            titles::Seat::Head => m.team == team,
            titles::Seat::RootStaff | titles::Seat::SubStaff => m.bu == bu,
        })
        .map(|m| m.title.as_str())
        .collect();
    titles::pick(seat, &taken, &format!("{team}:{member}"))
}
/// The team's seated Schedule manager keeps 황문시랑 whatever seat it holds.
fn holds_liaison_title(st: &State, member: &Member) -> bool {
    member.title == titles::LIAISON
        && st
            .schedules
            .get(&member.team)
            .is_some_and(|registration| registration.manager.as_deref() == Some(&member.id))
}
/// The Schedule manager's title goes to `to`; `from`, if it still carries
/// it, gets a title for the seat it holds.
pub(crate) fn move_liaison_title(st: &mut State, from: Option<&str>, to: Option<&str>) {
    if let Some(from) = from.filter(|from| Some(*from) != to)
        && st
            .members
            .get(from)
            .is_some_and(|m| m.title == titles::LIAISON)
    {
        retitle(st, from);
    }
    if let Some(member) = to.and_then(|to| st.members.get_mut(to)) {
        member.title = titles::LIAISON.into();
    }
}
/// How firmly the human's words named the directive that seated the team's
/// separate Schedule manager; `None` in commander mode and for a manager
/// seated before directives were recorded.
pub(crate) fn manager_evidence(st: &State, team: &str) -> Option<Strength> {
    let manager = st.schedules.get(team)?.manager.as_deref()?;
    let suffix = format!(":schedule-manager:{manager}");
    st.root_actions
        .iter()
        .filter(|(key, action)| action.team == team && key.ends_with(&suffix))
        .max_by_key(|(_, action)| action.rev)
        .and_then(|(_, action)| action.evidence.as_ref())
        .map(|evidence| evidence.strength)
}
/// Draw a new title for a member whose seat changed, unless its title is one
/// the pools do not hand out.
fn retitle(st: &mut State, member: &str) {
    let m = &st.members[member];
    if !titles::follows_seat(&m.title) || holds_liaison_title(st, m) {
        return;
    }
    let title = pick_title(st, &m.team, &m.bu, seat_of(st, m), member);
    st.members.get_mut(member).unwrap().title = title;
}
fn add_member(
    st: &mut State,
    now: Ms,
    team: &str,
    bu: &str,
    superior: &str,
    alias: &str,
    title: Option<&str>,
) -> String {
    let id = st.mint("m");
    let title = title
        .map(str::to_owned)
        .unwrap_or_else(|| pick_title(st, team, bu, staff_seat(st, bu), &id));
    st.members.insert(
        id.clone(),
        Member {
            id: id.clone(),
            team: team.into(),
            bu: bu.into(),
            superior: Some(superior.into()),
            title,
            status: MemberStatus::Active,
            binding: pending(alias, now),
            created_at: now,
        },
    );
    id
}
fn rebind(st: &mut State, now: Ms, author: &str, member: &str, alias: &str) -> Result<()> {
    if authz::alias_holder(st, alias).is_some_and(|m| m.id != member) {
        return refuse(Reason::Conflict, "alias already assigned");
    }
    let mut affected = vec![member.to_owned()];
    affected.extend(st.members[member].superior.clone());
    st.leases.retain(|_, l| l.holder != member);
    // A page still queued for the alias this seat is leaving has no one to wake.
    let left = st.members[member].binding.alias.clone();
    st.outbox
        .retain(|n| !(n.to_member == member && n.target == left));
    st.members.get_mut(member).unwrap().binding = pending(alias, now);
    changed(
        st,
        now,
        author,
        &affected,
        &format!("member {member} binding replaced; awaiting confirmation as {alias}"),
        Notify::Seat(member),
    );
    Ok(())
}
fn duty_open(s: DutyStatus) -> bool {
    matches!(
        s,
        DutyStatus::Proposed | DutyStatus::Accepted | DutyStatus::Blocked
    )
}
fn ttl(ms: Option<Ms>) -> Result<Ms> {
    let ms = ms.unwrap_or(30 * 60 * 1000);
    if ms == 0 {
        return refuse(Reason::InvalidArgument, "TTL must be positive");
    }
    Ok(ms.min(8 * 60 * 60 * 1000))
}
fn bu_descendants(st: &State, bu: &str) -> std::collections::BTreeSet<String> {
    let mut bus = std::collections::BTreeSet::from([bu.to_owned()]);
    loop {
        let n = bus.len();
        for b in st.bus.values() {
            if b.parent.as_ref().is_some_and(|p| bus.contains(p)) {
                bus.insert(b.id.clone());
            }
        }
        if n == bus.len() {
            break;
        }
    }
    bus
}
fn cancel_bu(st: &mut State, now: Ms, bu: &str) -> Vec<String> {
    let bus = bu_descendants(st, bu);
    for b in st.bus.values_mut().filter(|b| bus.contains(&b.id)) {
        b.status = BuStatus::Cancelled;
    }
    for d in st
        .duties
        .values_mut()
        .filter(|d| bus.contains(&d.bu) && duty_open(d.status))
    {
        d.status = DutyStatus::Cancelled;
        d.wait = None;
        d.version += 1;
        d.updated_at = now;
    }
    let members: Vec<_> = st
        .members
        .values()
        .filter(|m| bus.contains(&m.bu))
        .map(|m| m.id.clone())
        .collect();
    st.leases.retain(|_, l| !members.contains(&l.holder));
    members
}
/// Whether a change interrupts its recipients (plan gaebu-v0-2, Decision 13).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notify<'a> {
    /// The recipient must do or stop doing something: a pager notice of the
    /// given kind to the bound session of each affected member.
    Act(NoticeKind),
    /// Visible on the next card; only the team record.
    Record,
    /// This member's seat awaits its session: a pager notice to the seat's
    /// alias, so that session's hook runs and confirms the binding.
    Seat(&'a str),
}

fn changed(
    st: &mut State,
    now: Ms,
    author: &str,
    affected: &[String],
    text: &str,
    notify: Notify<'_>,
) {
    let Some(actor) = st.members.get(author) else {
        return;
    };
    let team = actor.team.clone();
    record_change(
        st,
        now,
        author,
        affected,
        text,
        notify,
        (RecordKind::Change, &team),
    );
}

pub(crate) fn record_change(
    st: &mut State,
    now: Ms,
    author: &str,
    affected: &[String],
    text: &str,
    notify: Notify<'_>,
    record: (RecordKind, &str),
) {
    let Some(actor) = st.members.get(author) else {
        return;
    };
    let (kind, team) = record;
    let team = team.to_owned();
    let actor_session = actor.binding.session_id.clone();
    let actor_name = titles::display(st, actor);
    let team_name = st
        .teams
        .get(&team)
        .map(|t| t.name.clone())
        .unwrap_or_else(|| team.clone());
    let id = st.mint("r");
    let body = format!("[gaebu {team_name}] {actor_name}: {text} — {id} — gaebu me");
    st.records.push(Record {
        id,
        team,
        kind,
        author: author.into(),
        refs: affected.to_vec(),
        text: text.into(),
        at: now,
    });
    let recipients: Vec<(String, String)> = match notify {
        Notify::Record => return,
        Notify::Act(_) => affected
            .iter()
            .filter_map(|id| Some((id.clone(), st.members.get(id)?.binding.session_id.clone()?)))
            .collect(),
        Notify::Seat(id) => st
            .members
            .get(id)
            .filter(|m| m.binding.state == BindingState::Pending)
            .map(|m| (m.id.clone(), m.binding.alias.clone()))
            .into_iter()
            .collect(),
    };
    let kind = match notify {
        Notify::Act(kind) => kind,
        Notify::Record | Notify::Seat(_) => NoticeKind::Update,
    };
    let key = notice_key(&body);
    for (member, target) in recipients {
        if actor_session.as_deref() == Some(&target) {
            continue;
        }
        // The same change still waiting for this target: one notice. Only
        // the newest queued one counts, so a change that flips back and
        // forth (held, released, held) still arrives in order.
        if st
            .outbox
            .iter()
            .rev()
            .find(|n| n.target == target)
            .is_some_and(|n| n.text == key)
        {
            continue;
        }
        let id = st.mint("n");
        st.outbox.push(Notice {
            id,
            to_member: member,
            target,
            body: body.clone(),
            text: key.clone(),
            created_at: now,
            attempts: 0,
            claimed_at: None,
            kind,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every public operation that asks for a seat page has just made the
    /// seat pending, so the other binding states are reached only from here.
    #[test]
    fn seat_page_reaches_only_a_pending_seat() {
        let mut st = State::default();
        let ev = Evidence {
            session_id: "user".into(),
            prompt_seq: 10,
            sha256: "hash".into(),
            attest: Attest::Fixture,
            quote: "user instruction".into(),
            at: 10,
            strength: crate::model::Strength::default(),
        };
        let id = root_appoint(&mut st, 10, &ev, "boss", Some("t"), "p", None)
            .unwrap()
            .ids[0]
            .clone();
        let mut pages = |state| {
            st.outbox.clear();
            st.members.get_mut(&id).unwrap().binding.state = state;
            let seat = std::slice::from_ref(&id);
            changed(&mut st, 11, &id, seat, "seat checked", Notify::Seat(&id));
            st.outbox
                .iter()
                .map(|n| n.target.clone())
                .collect::<Vec<_>>()
        };
        assert!(pages(BindingState::Bound).is_empty());
        assert!(pages(BindingState::Vacant).is_empty());
        assert_eq!(pages(BindingState::Pending), ["boss"]);
    }

    fn fixture_evidence(seq: u64) -> Evidence {
        Evidence {
            session_id: "user".into(),
            prompt_seq: seq,
            sha256: "hash".into(),
            attest: Attest::Fixture,
            quote: "user instruction".into(),
            at: seq,
            strength: crate::model::Strength::default(),
        }
    }

    #[test]
    fn own_seat_summary_says_what_is_bound() {
        let mut st = State::default();
        let mut made = root_appoint(
            &mut st,
            10,
            &fixture_evidence(10),
            "boss",
            Some("t"),
            "p",
            None,
        )
        .unwrap();
        bind_own_seat(&mut st, 11, "s-boss", Tool::Claude, "boss", &mut made).unwrap();
        assert_eq!(made.summary, "appointed; bound to this session");

        // One of the two seats still waits for its own session.
        let aliases = ["aide".to_string(), "clerk".to_string()];
        let mut made = root_assign(&mut st, 20, &fixture_evidence(20), &aliases, "boss").unwrap();
        bind_own_seat(&mut st, 21, "s-aide", Tool::Claude, "aide", &mut made).unwrap();
        assert_eq!(
            made.summary,
            "assigned; awaiting target hooks; this session's own seat is bound"
        );
    }

    #[test]
    fn own_seat_refusal_is_a_conflict() {
        let mut st = State::default();
        root_appoint(
            &mut st,
            10,
            &fixture_evidence(10),
            "boss",
            Some("t"),
            "p",
            None,
        )
        .unwrap();
        confirm_binding(&mut st, 11, "s", Tool::Claude, "boss").unwrap();
        let mut made = root_appoint(
            &mut st,
            20,
            &fixture_evidence(20),
            "dori",
            Some("u"),
            "p",
            None,
        )
        .unwrap();
        let refused = bind_own_seat(&mut st, 21, "s", Tool::Claude, "dori", &mut made).unwrap_err();
        assert_eq!(refused.reason, Reason::Conflict);
    }

    /// A seat in a cancelled bu cannot be confirmed, so it is no reason to
    /// refuse a session that holds another seat.
    #[test]
    fn own_seat_in_a_cancelled_bu_is_left_alone() {
        let mut st = State::default();
        root_appoint(
            &mut st,
            10,
            &fixture_evidence(10),
            "boss",
            Some("t"),
            "p",
            None,
        )
        .unwrap();
        confirm_binding(&mut st, 11, "s", Tool::Claude, "boss").unwrap();
        let dori = root_appoint(
            &mut st,
            20,
            &fixture_evidence(20),
            "dori",
            Some("u"),
            "p",
            None,
        )
        .unwrap()
        .ids[0]
            .clone();
        root_cancel_team(&mut st, 30, &fixture_evidence(30), "u").unwrap();
        let mut made = root_rebind(&mut st, 40, &fixture_evidence(40), &dori, "moved").unwrap();
        let before = made.summary.clone();
        bind_own_seat(&mut st, 41, "s", Tool::Claude, "moved", &mut made).unwrap();
        assert_eq!(made.summary, before);
        assert_eq!(st.members[&dori].binding.state, BindingState::Pending);
    }
}
