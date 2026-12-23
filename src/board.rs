//! 명부: the roster of teams, seats, duties and leases, shared by the CLI and
//! MCP.

use crate::authz;
use crate::card::{DutyView, duty_view, root_title};
use crate::model::{BindingState, EscalationStatus, Member, MemberStatus, Ms, State};
use crate::schedule_view;
use crate::stage::{Stage, presence};
use crate::store::Store;
use crate::titles::display;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardView {
    pub rev: u64,
    /// sha256 prefix of this view without the token or `rev`: `board --since`
    /// compares it, so a stage that changes with time alone (quiet) is still
    /// noticed and a commit that changes nothing shown is not.
    pub token: String,
    pub teams: Vec<BoardTeam>,
    pub user_queue: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardTeam {
    pub id: String,
    pub name: String,
    pub status: String,
    pub commander: String,
    pub bus: Vec<BoardBu>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardBu {
    pub id: String,
    pub name: String,
    pub status: String,
    pub head: String,
    pub parent: Option<String>,
    pub depth: usize,
    #[serde(default)]
    pub hold: Option<String>,
    pub members: Vec<BoardMember>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BoardMember {
    pub id: String,
    pub display: String,
    pub alias: String,
    pub title: String,
    pub binding: String,
    /// Open duties in panel order (by stage).
    pub duties: Vec<DutyView>,
    pub leases: Vec<String>,
}

/// The roster of `teams` (all when `None`). `seen` gives a session's last
/// hook sighting.
pub fn board(
    st: &State,
    now: Ms,
    team: Option<&str>,
    seen: &dyn Fn(&str) -> Option<Ms>,
) -> BoardView {
    let seen_of = |m: &Member| m.binding.session_id.as_deref().and_then(seen);
    let mut teams: Vec<BoardTeam> = st
        .teams
        .values()
        .filter(|t| team.is_none_or(|id| t.id == id))
        .map(|t| BoardTeam {
            id: t.id.clone(),
            name: t.name.clone(),
            status: format!("{:?}", t.status).to_lowercase(),
            commander: st
                .members
                .get(&t.commander)
                .map(|m| format!("{}을 받은 {}", root_title(st, &t.commander), display(st, m)))
                .unwrap_or_default(),
            schedule: None,
            bus: st
                .bus
                .values()
                .filter(|b| b.team == t.id)
                .map(|b| BoardBu {
                    id: b.id.clone(),
                    name: b.name.clone(),
                    status: format!("{:?}", b.status).to_lowercase(),
                    head: st
                        .members
                        .get(&b.head)
                        .map(|m| display(st, m))
                        .unwrap_or_default(),
                    parent: b.parent.clone(),
                    depth: 0,
                    hold: b.hold.as_ref().map(|h| h.until.clone()),
                    members: st
                        .members
                        .values()
                        .filter(|m| m.bu == b.id && m.status == MemberStatus::Active)
                        .map(|m| {
                            let mut duties: Vec<DutyView> = st
                                .duties
                                .values()
                                .filter(|d| d.assignee == m.id)
                                .map(|d| duty_view(st, d, now, seen_of(m)))
                                .filter(|d| d.stage != Stage::Ended)
                                .collect();
                            duties.sort_by_key(|d| d.stage.rank());
                            BoardMember {
                                id: m.id.clone(),
                                display: display(st, m),
                                alias: m.binding.alias.clone(),
                                title: m.title.clone(),
                                binding: presence(m, now, seen_of(m)).word().into(),
                                duties,
                                leases: st
                                    .leases
                                    .values()
                                    .filter(|l| l.holder == m.id && l.expires_at > now)
                                    .map(|l| format!("{} {}", l.id, l.key))
                                    .collect(),
                            }
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect();
    for team in &mut teams {
        let mut paths = std::collections::BTreeMap::new();
        for bu in &mut team.bus {
            let mut path = vec![bu.id.clone()];
            let mut parent = bu.parent.as_ref();
            while let Some(id) = parent {
                if path.contains(id) || path.len() > st.bus.len() {
                    break;
                }
                path.push(id.clone());
                parent = st.bus.get(id).and_then(|b| b.parent.as_ref());
            }
            bu.depth = path.len().saturating_sub(1);
            path.reverse();
            paths.insert(bu.id.clone(), path);
        }
        team.bus.sort_by_key(|bu| paths[&bu.id].clone());
    }
    let user_queue = st
        .escalations
        .values()
        .filter(|e| e.to.is_none() && e.status == EscalationStatus::Open)
        .filter(|e| authz::asker_seated(st, e))
        .filter(|e| team.is_none_or(|id| e.team == id))
        .map(|e| {
            // The human replies in the asker's session, when there is one.
            let seat = &st.members[&e.from].binding;
            let state = match seat.state {
                BindingState::Bound => "",
                BindingState::Vacant => " [vacant]",
                BindingState::Pending => " [pending]",
            };
            let team = st.teams.get(&e.team).map_or(e.team.as_str(), |t| &t.name);
            format!("{} {}{state} ({team}): {}", e.id, seat.alias, e.question)
        })
        .collect();
    let mut view = BoardView {
        rev: st.rev,
        token: String::new(),
        teams,
        user_queue,
    };
    // Hash what is shown, not the revision: commits that change nothing on
    // the board keep the token.
    refresh_board_token(&mut view);
    view
}

/// Attach each team's Schedule; one that cannot be read shows its error.
pub fn enrich(store: &Store, st: &State, view: &mut BoardView) {
    for team in &mut view.teams {
        if st.schedules.contains_key(&team.id) {
            team.schedule = Some(schedule_view::view(store, st, &team.id).unwrap_or_else(|e| {
                serde_json::json!({"registered": true, "state": "error", "error": e.message, "reason": e.reason})
            }));
        }
    }
    refresh_board_token(view);
}

fn refresh_board_token(view: &mut BoardView) {
    let rev = view.rev;
    view.rev = 0;
    view.token.clear();
    let bytes = serde_json::to_vec(&view).unwrap_or_default();
    view.token = format!("{:x}", Sha256::digest(&bytes))[..16].to_owned();
    view.rev = rev;
}
