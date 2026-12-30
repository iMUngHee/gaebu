//! Which session speaks for a member: confirming, moving and vacating seats.

use super::*;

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

/// A reservation names the pending occupant. A different alias must not inherit it.
pub(super) fn cancel_pending_manager(st: &mut State, member: &str) {
    let seat = &st.members[member];
    if seat.binding.state == BindingState::Pending
        && let Some(reg) = st.schedules.get_mut(&seat.team)
        && reg.manager.as_deref() == Some(member)
    {
        reg.manager = None;
        move_liaison_title(st, Some(member), None);
    }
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
    rebind(st, now, &a.id, &m.id, new_alias, None)?;
    Ok(out("rebind pending", vec![m.id]))
}

pub(super) fn pending(alias: &str, now: Ms) -> Binding {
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

pub(super) fn rebind(
    st: &mut State,
    now: Ms,
    author: &str,
    member: &str,
    alias: &str,
    ev: Option<&Evidence>,
) -> Result<()> {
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
    if left != alias {
        cancel_pending_manager(st, member);
        let team = st.members[member].team.clone();
        freed(st, now, ev, &left, &team);
    }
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
