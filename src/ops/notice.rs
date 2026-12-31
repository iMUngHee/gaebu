//! The team record of each change and who it interrupts.

use super::*;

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

/// Whether a change interrupts its recipients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notify<'a> {
    /// The recipient must do or stop doing something: a pager notice of the
    /// given kind to the bound session of each affected member.
    Act(NoticeKind),
    /// As `Act`, with the author's note under the line, so the recipient needs
    /// no second message. The team record leaves the note to the
    /// duty, named first, which keeps it whole.
    Report(NoticeKind, &'a str, &'a str),
    /// Visible on the next card; only the team record.
    Record,
    /// This member's seat awaits its session: a pager notice to the seat's
    /// alias, so that session's hook runs and confirms the binding.
    Seat(&'a str),
}

pub(super) fn changed(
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
    let note = match notify {
        Notify::Report(_, duty, note) => note_lines(duty, note),
        _ => String::new(),
    };
    let line = format!("[gaebu {team_name}] {actor_name}: {text}");
    let body = format!("{line} — {id} — gaebu me{note}");
    // As `notice_key`, with the note.
    let key = line + &note;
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
        Notify::Act(_) | Notify::Report(..) => affected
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
        Notify::Act(kind) | Notify::Report(kind, ..) => kind,
        Notify::Record | Notify::Seat(_) => NoticeKind::Update,
    };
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

/// Characters of a note a notice carries. A notice is one argument of
/// `pager send`, and Windows caps a whole command line at 32,767.
const NOTE_LIMIT: usize = 4_000;

/// The note as it follows a notice's own line; nothing for a blank one.
fn note_lines(duty: &str, note: &str) -> String {
    // No program argument can hold a NUL, so the notice would never go out.
    let note = note.replace('\0', "");
    let note = note.trim();
    if note.is_empty() {
        return String::new();
    }
    match note.char_indices().nth(NOTE_LIMIT) {
        None => format!("\n{note}"),
        Some((cut, _)) => format!(
            "\n{}\n({} more characters: gaebu duty show {duty})",
            &note[..cut],
            note[cut..].chars().count()
        ),
    }
}
