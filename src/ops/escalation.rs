//! Questions that climb the command chain, and their answers.

use super::*;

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
    let e = find_escalation(st, escalation)?.clone();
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

/// Run after every committed change. An open escalation is closed once its
/// asker's seat ended: nobody could withdraw it or use the answer. One whose
/// recipient can no longer answer moves to the asker's nearest live superior
/// (or the user's queue), so a vacancy, dismissal, cancel or rebind never
/// strands it.
pub fn settle_escalations(st: &mut State, now: Ms) {
    let open: Vec<Escalation> = st
        .escalations
        .values()
        .filter(|e| e.status == EscalationStatus::Open)
        .cloned()
        .collect();
    for e in open {
        if !authz::asker_seated(st, &e) {
            let closed = st.escalations.get_mut(&e.id).unwrap();
            closed.status = EscalationStatus::Withdrawn;
            closed.closed_at = Some(now);
            changed(
                st,
                now,
                &e.from,
                &e.to.into_iter().collect::<Vec<_>>(),
                &format!("escalation {} closed: the asker's seat ended", e.id),
                Notify::Record,
            );
            continue;
        }
        let Some(to) = &e.to else { continue };
        if st.members.get(to).is_some_and(|m| live_recipient(st, m)) {
            continue;
        }
        // An asker whose seat waits for a session interrupts nobody.
        let next = st
            .members
            .get(&e.from)
            .filter(|m| live_recipient(st, m))
            .and_then(|_| live_superior(st, &e.from));
        st.escalations.get_mut(&e.id).unwrap().to = next.clone();
        changed(
            st,
            now,
            &e.from,
            &next.into_iter().collect::<Vec<_>>(),
            &format!("escalation {} rerouted: {}", e.id, e.question),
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
    let e = find_escalation(st, escalation)?.clone();
    if e.to.as_deref() != Some(&a.id) || e.team != a.team {
        return refuse(
            Reason::NoGrant,
            if e.to.is_none() && e.from == a.id && e.status == EscalationStatus::Open {
                format!(
                    "{escalation} waits for the human; record their reply in the turn they give \
                     it with: gaebu answer {escalation} --evidence \"<their words>\""
                )
            } else {
                "not escalation recipient".into()
            },
        );
    }
    require_open(&e)?;
    record_answer(st, now, e.clone(), answer);
    changed(
        st,
        now,
        &a.id,
        &[e.from],
        &format!("escalation {escalation} answered: {answer}"),
        Notify::Act(NoticeKind::Update),
    );
    Ok(out("escalation answered", vec![escalation.into()]))
}

/// Root directive: the human's reply to a question in their queue, recorded in
/// their own words by the member who asked. `words` is the whole prompt `ev`
/// quotes. It answers and nothing more: no grant or hold changes. An answered
/// question with no recipient is therefore always the human's.
pub fn root_answer(
    st: &mut State,
    now: Ms,
    ev: &Evidence,
    escalation: &str,
    words: &str,
) -> Result<Outcome> {
    require_root_evidence(st, ev)?;
    let key = root_key(ev, "answer", escalation);
    if st.root_actions.contains_key(&key) {
        return Ok(out("already answered", vec![escalation.into()]));
    }
    let e = find_escalation(st, escalation)?.clone();
    if authz::bound_seat(st, &ev.session_id).is_none_or(|m| m.id != e.from) {
        return refuse(
            Reason::NoGrant,
            "only the member who asked records the human's reply",
        );
    }
    let asker = Actor {
        member: e.from.clone(),
        session_id: ev.session_id.clone(),
    };
    authz::check_actor(st, &asker)?;
    require_open(&e)?;
    if let Some(to) = &e.to {
        return refuse(
            Reason::NoGrant,
            format!(
                "{escalation} waits for {to}, not for the human; withdraw it if the human \
                 settled it"
            ),
        );
    }
    if ev.at <= e.created_at {
        return refuse(
            Reason::NoUserEvidence,
            format!("these words came before {escalation} was raised; ask the human again"),
        );
    }
    record_answer(st, now, e.clone(), words);
    root_done(st, now, ev, key, &e.team);
    changed(
        st,
        now,
        &e.from,
        &[],
        &format!(
            "escalation {escalation} answered by the human: {words}{}",
            super::hold::by_mail(ev)
        ),
        Notify::Record,
    );
    Ok(out("the human's reply recorded", vec![escalation.into()]))
}

fn find_escalation<'a>(st: &'a State, escalation: &str) -> Result<&'a Escalation> {
    st.escalations.get(escalation).ok_or_else(|| {
        Error::new(
            Reason::NotFound,
            "escalation not found; closed history may be in the archive",
        )
    })
}

fn require_open(e: &Escalation) -> Result<()> {
    if e.status == EscalationStatus::Open {
        return Ok(());
    }
    refuse(
        Reason::Conflict,
        format!("escalation is already {:?}", e.status).to_lowercase(),
    )
}

fn record_answer(st: &mut State, now: Ms, mut e: Escalation, answer: &str) {
    e.status = EscalationStatus::Answered;
    e.answer = Some(answer.into());
    e.answered_at = Some(now);
    e.closed_at = Some(now);
    st.escalations.insert(e.id.clone(), e);
}
