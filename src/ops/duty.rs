//! Duties: issue, answer, progress, amend, cancel and deliberate waits.

use super::*;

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
    if authz::is_designated_manager(st, &m) {
        return refuse(
            Reason::Conflict,
            "황문시랑 manages the Schedule and relays messages. Assign this duty to another worker.",
        );
    }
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
    let told = if accept {
        ""
    } else {
        note_told(st, &issuer, &a.id, note.unwrap_or_default())
    };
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
            Notify::Report(NoticeKind::Update, duty, note.unwrap_or_default())
        },
    );
    let summary = format!("duty response recorded{told}");
    Ok(out(&summary, vec![duty.into()]))
}

/// What the assignee learns about a note: whether a second message is needed.
fn note_told(st: &State, issuer: &str, assignee: &str, note: &str) -> &'static str {
    if note.trim().is_empty() || issuer == assignee {
        return "";
    }
    match st.members.get(issuer).map(|m| m.binding.state) {
        Some(BindingState::Bound) => "; the issuer's notice carries your note",
        _ => "; no session holds the issuer's seat, so your note may stay unread",
    }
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
    let note = note.unwrap_or_default();
    d.version += 1;
    d.updated_at = now;
    let issuer = d.issuer.clone();
    let told = note_told(st, &issuer, &a.id, note);
    changed(
        st,
        now,
        &a.id,
        &[issuer],
        &format!("duty {duty} progress: {status:?}"),
        if status == DutyStatus::Accepted {
            Notify::Record
        } else {
            Notify::Report(NoticeKind::Update, duty, note)
        },
    );
    let told = if status == DutyStatus::Accepted {
        ""
    } else {
        told
    };
    let summary = format!("duty progress recorded{told}");
    Ok(out(&summary, vec![duty.into()]))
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
    if version != d.version || !d.status.is_open() {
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
    if !d.status.is_open() {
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

pub(super) fn find_duty<'a>(st: &'a State, id: &str) -> Result<&'a Duty> {
    st.duties.get(id).ok_or_else(|| {
        Error::new(
            Reason::NotFound,
            "duty not found; try duty show for archived contracts",
        )
    })
}
