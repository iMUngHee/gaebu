//! Bus, their members and the grants delegated inside a team.

use super::*;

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
        || st.duties.values().any(|d| d.bu == bu && d.status.is_open())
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
        .filter(|d| bus.contains(&d.bu) && d.status.is_open())
        .flat_map(|d| d.scope.iter().cloned())
        .collect();
    authz::require(st, &a.id, Verb::Cancel, &scopes)?;
    let reason = if reason.trim().is_empty() {
        "사유 없음"
    } else {
        reason
    };
    let affected = cancel_bu(st, now, bu, None);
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

pub(super) fn below(st: &State, a: &Member, m: &Member) -> Result<()> {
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

pub(super) fn add_member(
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

pub(super) fn cancel_bu(st: &mut State, now: Ms, bu: &str, ev: Option<&Evidence>) -> Vec<String> {
    let bus = bu_descendants(st, bu);
    let left: Vec<_> = st
        .members
        .values()
        .filter(|m| bus.contains(&m.bu) && authz::live_seat(st, m))
        .map(|m| (m.binding.alias.clone(), m.team.clone()))
        .collect();
    for (alias, team) in left {
        freed(st, now, ev, &alias, &team);
    }
    for b in st.bus.values_mut().filter(|b| bus.contains(&b.id)) {
        b.status = BuStatus::Cancelled;
    }
    for d in st
        .duties
        .values_mut()
        .filter(|d| bus.contains(&d.bu) && d.status.is_open())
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
    for member in &members {
        seat::cancel_pending_manager(st, member);
    }
    st.leases.retain(|_, l| !members.contains(&l.holder));
    members
}
