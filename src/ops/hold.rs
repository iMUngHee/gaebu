//! The human's stop on a duty or a bu, and its release.

use super::*;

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
    let (team, author) = hold_target(st, &ev.session_id, target)?;
    if let Some(duty) = st.duties.get(target)
        && !duty.status.is_open()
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
    refuse_overruled(st, ev, "release", target, target)?;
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
        &format!("{target} held until: {until}{}", by_mail(ev)),
        Notify::Act(NoticeKind::Release),
    );
    Ok(out("held", vec![target.into()]))
}

/// A hold as a card shows it to the human who lifts it.
pub struct ShownHold {
    /// Its id, name and release condition.
    pub label: String,
    /// When the human said the words that set it. A yes from before is not about
    /// this hold.
    pub since: Ms,
}

/// The hold on a duty or bu, for a card. A session reads it only for its own team.
pub fn shown_hold(st: &State, session: &str, target: &str) -> Option<ShownHold> {
    hold_target(st, session, target).ok()?;
    let (name, hold) = match st.duties.get(target) {
        Some(duty) => (&duty.outcome, &duty.hold),
        None => st.bus.get(target).map(|bu| (&bu.name, &bu.hold))?,
    };
    hold.as_ref().map(|hold| show_hold(target, name, hold))
}

/// The label is one line of what a person can see, because meolli refuses a card
/// that shows a target otherwise.
pub(crate) fn show_hold(id: &str, name: &str, hold: &Hold) -> ShownHold {
    let seen = |text: &str| {
        let text: String = text.chars().filter(|c| !is_unseen(*c)).collect();
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let mut name = seen(name);
    if let Some((end, _)) = name.char_indices().nth(100) {
        name.truncate(end);
        name.push('…');
    }
    ShownHold {
        label: format!("{id} · {name} · {}", seen(&hold.until)),
        since: hold.evidence.at,
    }
}

/// The marks that a card's target may not hold: a backtick ends it, and the
/// others hide, join or reorder text.
fn is_unseen(c: char) -> bool {
    (c.is_control() && !c.is_whitespace())
        || matches!(c,
            '`' | '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}'
            | '\u{17b5}' | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}'
            | '\u{1bca0}'..='\u{1bca3}' | '\u{1d159}' | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}')
}

/// Names the mail that brought the words, so the record leads back to it.
pub(super) fn by_mail(ev: &Evidence) -> String {
    ev.mail()
        .map_or_else(String::new, |id| format!(" (Discord mail #{id})"))
}

/// Root directive: lift the human hold on a duty or bu. Holds above or below
/// it stay.
pub fn root_release(st: &mut State, now: Ms, ev: &Evidence, target: &str) -> Result<Outcome> {
    require_root_evidence(st, ev)?;
    let key = root_key(ev, "release", target);
    let (team, author) = hold_target(st, &ev.session_id, target)?;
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
            "{target} released (held for '{}', released for '{}'){}",
            old.evidence.quote,
            ev.quote,
            by_mail(ev)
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
fn hold_target(st: &State, session: &str, target: &str) -> Result<(String, String)> {
    let team = if let Some(d) = st.duties.get(target) {
        d.team.clone()
    } else if let Some(b) = st.bus.get(target) {
        b.team.clone()
    } else {
        return refuse(Reason::NotFound, "hold target must be a duty or bu id");
    };
    let caller = authz::bound_seat(st, session)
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
        .filter(|d| d.status.is_open() && covered(d))
        .map(|d| d.assignee.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}
