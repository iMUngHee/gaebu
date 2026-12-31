//! Root directives: seats and teams the human appoints, moves and ends in their
//! own words. A repeat of the same words changes nothing.

use super::*;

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
            refuse_moved(st, ev, alias, Names::Holder(&st.members[&mid]))?;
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
    refuse_moved(st, ev, alias, Names::Free)?;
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
    refuse_moved(st, ev, to_alias, Names::Holder(&commander))?;
    let mut ids = Vec::new();
    for alias in aliases {
        let key = root_key(ev, "assign", alias);
        let holder = authz::alias_holder(st, alias);
        // A repeat reports the seat these words made, so it can still bind a
        // caller's own pending seat. That seat got its alias with the directive.
        if let Some(done) = st.root_actions.get(&key)
            && let Some(seat) =
                holder.filter(|m| m.team == commander.team && m.binding.designated_at == done.at)
        {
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
        refuse_moved(st, ev, alias, Names::Free)?;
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
/// The evidence prompt must be newer than the seat's hold on that alias.
pub fn root_dismiss(st: &mut State, now: Ms, ev: &Evidence, alias: &str) -> Result<Outcome> {
    require_root_evidence(st, ev)?;
    let key = root_key(ev, "dismiss", alias);
    if st.root_actions.contains_key(&key) {
        return Ok(out("already dismissed", vec![]));
    }
    let m = alias_member(st, alias)?.clone();
    // The words named whoever held the alias when they were said.
    newer(ev, m.binding.designated_at)?;
    seat::cancel_pending_manager(st, &m.id);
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
        .filter(|d| affected.contains(&d.assignee) && d.status.is_open())
    {
        d.status = DutyStatus::Cancelled;
        d.wait = None;
        d.version += 1;
        d.updated_at = now;
    }
    root_done(st, now, ev, key, &m.team);
    freed(st, now, Some(ev), alias, &m.team);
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
    let affected = cancel_bu(st, now, &t.root_bu, Some(ev));
    let team = st.teams.get_mut(&t.id).unwrap();
    team.status = TeamStatus::Cancelled;
    team.cancelled_at = Some(now);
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

/// Re-point a member, named as the human named it, at a new alias (pending until
/// that session's hook confirms).
pub fn root_rebind(
    st: &mut State,
    now: Ms,
    ev: &Evidence,
    member: &str,
    new_alias: &str,
) -> Result<Outcome> {
    require_root_evidence(st, ev)?;
    let id = authz::resolve_member(st, None, member)?;
    let m = st.members[&id].clone();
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
    refuse_overruled(st, ev, "rebind", &m.id, &m.id)?;
    newer(ev, m.created_at)?;
    if m.binding.alias == member {
        refuse_moved(st, ev, member, Names::Holder(&m))?;
    }
    refuse_moved(st, ev, new_alias, Names::Free)?;
    let author = authz::member_for_session(st, &ev.session_id)
        .filter(|actor| actor.team == m.team)
        .map(|actor| actor.id.clone())
        .unwrap_or_else(|| st.teams[&m.team].commander.clone());
    rebind(st, now, &author, &m.id, new_alias, Some(ev))?;
    root_done(st, now, ev, key, &m.team);
    Ok(out("rebound; awaiting target hook", vec![m.id]))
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
/// a command retried late must not undo what the human said since. `name` is
/// what the caller calls the target.
pub(crate) fn refuse_overruled(
    st: &State,
    ev: &Evidence,
    action: &str,
    target: &str,
    name: &str,
) -> Result<()> {
    let suffix = format!(":{action}:{target}");
    let overruled = st.root_actions.iter().any(|(key, done)| {
        key.ends_with(&suffix) && done.evidence.as_ref().is_some_and(|e| e.at > ev.at)
    });
    if overruled {
        return refuse(
            Reason::NoUserEvidence,
            format!("the human said something newer about {name} ({action}); ask again"),
        );
    }
    Ok(())
}

/// What the words want of the alias they name.
#[derive(Clone, Copy)]
pub(crate) enum Names<'a> {
    /// The seat that holds it.
    Holder(&'a Member),
    /// A free alias to seat.
    Free,
}

/// Refuse words said before the alias they name left its seat: whoever holds it
/// now is not whom they meant. Newer words of the human that freed it always
/// count. Anything else that freed it, a commander or words said earlier and run
/// later, may be a step of what these words asked; it counts only when the alias
/// then went to a seat that already existed.
pub(crate) fn refuse_moved(st: &State, ev: &Evidence, alias: &str, names: Names<'_>) -> Result<()> {
    let handed_over = match names {
        Names::Holder(seat) => seat.binding.designated_at != seat.created_at,
        Names::Free => false,
    };
    let suffix = format!(":freed:{alias}");
    let moved = st.root_actions.iter().any(|(key, freed)| {
        let by = freed.evidence.as_ref();
        key.ends_with(&suffix)
            && (by.is_some_and(|words| words.at > ev.at)
                || handed_over
                    && freed.at > ev.at
                    && !by.is_some_and(|words| same_prompt(words, ev)))
    });
    if moved {
        return refuse(
            Reason::NoUserEvidence,
            format!("{alias} left its seat after these words; ask again"),
        );
    }
    Ok(())
}

/// Record that `alias` left its seat, by the human's words or by a commander's
/// own decision.
pub(super) fn freed(st: &mut State, now: Ms, ev: Option<&Evidence>, alias: &str, team: &str) {
    let by = ev.map_or_else(
        || format!("{team}:{now}"),
        |ev| format!("{}:{}", ev.session_id, ev.prompt_seq),
    );
    let action = RootAction {
        team: team.into(),
        rev: st.rev.saturating_add(1),
        at: now,
        evidence: ev.cloned(),
    };
    st.root_actions
        .insert(format!("{by}:freed:{alias}"), action);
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

pub(super) fn same_prompt(a: &Evidence, b: &Evidence) -> bool {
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

fn alias_member<'a>(st: &'a State, alias: &str) -> Result<&'a Member> {
    authz::seat_for_alias(st, alias)
        .ok_or_else(|| Error::new(Reason::NotFound, "alias not assigned"))
}
