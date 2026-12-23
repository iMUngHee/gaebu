//! Leases on paths and named resources.

use super::*;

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
fn lease_live(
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

pub(super) fn ttl(ms: Option<Ms>) -> Result<Ms> {
    let ms = ms.unwrap_or(30 * 60 * 1000);
    if ms == 0 {
        return refuse(Reason::InvalidArgument, "TTL must be positive");
    }
    Ok(ms.min(8 * 60 * 60 * 1000))
}
