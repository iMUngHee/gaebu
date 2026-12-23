//! Display titles of seats. They carry no authority.

use super::*;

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

/// The seat a member holds now, which decides the pool its title comes from.
fn seat_of(st: &State, member: &Member) -> titles::Seat {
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

pub(super) fn staff_seat(st: &State, bu: &str) -> titles::Seat {
    if st.bus.get(bu).is_some_and(|b| b.parent.is_some()) {
        titles::Seat::SubStaff
    } else {
        titles::Seat::RootStaff
    }
}

/// A title for `member` in `seat`. Heads do not repeat within the team and
/// 속관 do not repeat within `bu`; the same staff title may appear in two bus.
pub(super) fn pick_title(
    st: &State,
    team: &str,
    bu: &str,
    seat: titles::Seat,
    member: &str,
) -> String {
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
pub(super) fn holds_liaison_title(st: &State, member: &Member) -> bool {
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
pub(super) fn retitle(st: &mut State, member: &str) {
    let m = &st.members[member];
    if !titles::follows_seat(&m.title) || holds_liaison_title(st, m) {
        return;
    }
    let title = pick_title(st, &m.team, &m.bu, seat_of(st, m), member);
    st.members.get_mut(member).unwrap().title = title;
}
