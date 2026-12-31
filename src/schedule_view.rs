//! The Schedule as the CLI, MCP, cards and the board show it.

use crate::model::{MemberStatus, Ms, State, Strength, Verb, now_ms};
use crate::schedule::{
    self, ArchiveHead, AttemptState, Item, ItemStage, ItemState, Schedule, archive, in_order,
    item_state, read_document,
};
use crate::{Error, Reason, Result, authz, ops, stage::presence, store::Store};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

pub fn view(store: &Store, st: &State, team: &str) -> Result<Value> {
    view_mode(store, st, team, false)
}

/// What the Schedule of the session's team shows; reading needs a seat, not
/// authority.
pub fn for_session(store: &Store, session: &str, item: Option<&str>, all: bool) -> Result<Value> {
    if all && item.is_some() {
        return Err(Error::new(
            Reason::InvalidArgument,
            "item and all are mutually exclusive",
        ));
    }
    let st = store.read_current()?;
    let member = authz::member_for_session(&st, session)
        .ok_or_else(|| Error::new(Reason::NotMember, "session has no member"))?;
    show(store, &st, &member.team, item, all)
}

/// One item in full, all history, or the open work.
fn show(store: &Store, st: &State, team: &str, item: Option<&str>, all: bool) -> Result<Value> {
    if let Some(id) = item {
        let reg = st
            .schedules
            .get(team)
            .ok_or_else(|| Error::new(Reason::NotFound, "team has no schedule"))?;
        let document = read_document(Path::new(&reg.path))?;
        return archive::read_with_migration_retry(
            Path::new(&reg.path),
            &document.schedule,
            |schedule| {
                if schedule.id != reg.schedule_id {
                    return Err(identity_changed());
                }
                if let Some(item) = schedule.items.iter().find(|item| item.id == id) {
                    let state = item_state(store, st, team, schedule, item);
                    return Ok(item_view(st, team, item, &state, true, false));
                }
                let item = archive::lookup(Path::new(&reg.path), schedule, id)?;
                let state = item_state(store, st, team, schedule, &item);
                Ok(item_view(st, team, &item, &state, true, true))
            },
        );
    }
    view_mode(store, st, team, all)
}

fn view_mode(store: &Store, st: &State, team: &str, all: bool) -> Result<Value> {
    let Some(reg) = st.schedules.get(team) else {
        return Ok(json!({"registered":false,"items":[]}));
    };
    if let Err(error) = store.read_current() {
        return Ok(
            json!({"registered":true,"schedule_id":reg.schedule_id,"path":reg.path,"items":[],"error":{"reason":error.reason,"message":error.message}}),
        );
    }
    let document = match read_document(Path::new(&reg.path)) {
        Ok(document) if document.schedule.id == reg.schedule_id => document,
        Ok(_) => {
            return Ok(
                json!({"registered":true,"schedule_id":reg.schedule_id,"path":reg.path,"items":[],"error":{"reason":"conflict","message":"schedule identity changed"}}),
            );
        }
        Err(error) => {
            return Ok(
                json!({"registered":true,"schedule_id":reg.schedule_id,"path":reg.path,"items":[],"error":{"reason":error.reason,"message":error.message}}),
            );
        }
    };
    archive::read_with_migration_retry(Path::new(&reg.path), &document.schedule, |schedule| {
        if schedule.id != reg.schedule_id {
            return Err(identity_changed());
        }
        let manager_id = reg
            .manager
            .as_ref()
            .or_else(|| st.teams.get(team).map(|t| &t.commander));
        let manager=manager_id.and_then(|id|st.members.get(id)).map(|m| {
        let state=if m.status!=MemberStatus::Active || authz::bu_cancelled(st,&m.bu)
            || !authz::effective_grants(st,&m.id).iter().any(|g|g.verbs.contains(&Verb::Assign)&&!g.scope.is_empty()) {"unknown"}
            else {presence(m, now_ms(), m.binding.session_id.as_deref().and_then(|id|store.last_seen(id))).word()};
        let evidence = match ops::manager_evidence(st, team) {
            Some(Strength::Explicit) => "explicit",
            Some(Strength::Inferred) => "inferred",
            None => "none",
        };
        json!({"member":m.id,"alias":m.binding.alias,"mode":if reg.manager.is_some(){"delegated"}else{"commander"},"state":state,"evidence":evidence})
    });
        let mut items: Vec<(ItemState, Value)> = in_order(schedule)
            .into_iter()
            .map(|item| staged_view(store, st, team, schedule, item, false))
            .collect();
        let mut counts: BTreeMap<&str, usize> = ItemStage::ALL
            .iter()
            .map(|stage| (stage.word(), 0))
            .collect();
        for (state, _) in &items {
            *counts.entry(state.stage.word()).or_default() += 1;
        }
        counts.insert("queued", counts["unassigned"] + counts["dependency_wait"]);
        counts.insert("total", items.len());
        counts.insert(
            "retired",
            schedule
                .archive
                .as_ref()
                .map_or(schedule.retired.len() as u64, ArchiveHead::retained_rows)
                as usize,
        );
        counts.insert(
            "expired",
            schedule
                .archive
                .as_ref()
                .map_or(0, |head| head.expired_rows) as usize,
        );
        if all {
            let loaded = archive::load(Path::new(&reg.path), schedule)?;
            counts.insert("retired", loaded.items.len());
            counts.insert("expired", loaded.expired_rows as usize);
            for item in loaded.items {
                items.push(staged_view(store, st, team, schedule, &item, true));
            }
        } else {
            // A cancelled item stays while its duties still need cleanup.
            items.retain(|(state, _)| match state.stage {
                ItemStage::Complete => false,
                ItemStage::Cancelled => state.has_open_duty(),
                _ => true,
            });
        }
        let next_action = ItemStage::JUDGED_FIRST
            .into_iter()
            .find(|first| items.iter().any(|(state, _)| state.stage == *first))
            .map_or("지금 필요한 일정 판단이 없습니다", next_step);
        let items: Vec<Value> = items.into_iter().map(|(_, item)| item).collect();
        Ok(
            json!({"registered":true,"schedule_id":reg.schedule_id,"path":reg.path,"revision":schedule.revision,"manager":manager,"items":items,"counts":counts,"next_action":next_action}),
        )
    })
}

/// Work signed off at or after `since`, in the order it was. A finished item
/// moves from the document to the archive on a later command, so both count.
pub fn finished(st: &State, team: &str, since: Ms) -> Result<Vec<Value>> {
    let Some(reg) = st.schedules.get(team) else {
        return Ok(vec![]);
    };
    let path = Path::new(&reg.path);
    let document = read_document(path)?;
    archive::read_with_migration_retry(path, &document.schedule, |schedule| {
        if schedule.id != reg.schedule_id {
            return Err(identity_changed());
        }
        let archived = archive::load(path, schedule)?.items;
        let mut rows: Vec<_> = schedule
            .items
            .iter()
            .chain(&archived)
            .filter_map(|item| Some((item.completion.as_ref()?.at, item)))
            .filter(|(at, _)| *at >= since)
            .collect();
        rows.sort_by_key(|(at, _)| *at);
        Ok(rows
            .into_iter()
            .map(|(at, item)| {
                let mut workers = vec![];
                for d in item.dispatches.iter().filter(|d| d.retired.is_none()) {
                    if schedule::matching_origin(st, team, &d.assignee)
                        && let Some(member) = st.members.get(&d.assignee.id)
                        && !workers.contains(&&member.binding.alias)
                    {
                        workers.push(&member.binding.alias);
                    }
                }
                json!({"id": item.id, "title": item.title, "at": at, "workers": workers})
            })
            .collect())
    })
}

fn identity_changed() -> Error {
    Error::new(Reason::Conflict, "schedule identity changed")
}

fn staged_view(
    store: &Store,
    st: &State,
    team: &str,
    schedule: &Schedule,
    item: &Item,
    archived: bool,
) -> (ItemState, Value) {
    let state = item_state(store, st, team, schedule, item);
    let view = item_view(st, team, item, &state, false, archived);
    (state, view)
}

fn item_view(
    st: &State,
    team: &str,
    item: &Item,
    state: &ItemState,
    full: bool,
    archived: bool,
) -> Value {
    let owner = item
        .owner_bu
        .as_ref()
        .filter(|r| schedule::matching_origin(st, team, r))
        .and_then(|r| st.bus.get(&r.id));
    let dispatches: Vec<_> = item
        .dispatches
        .iter()
        .zip(&state.attempts)
        .map(|(dispatch, attempt)| {
            let (duty, status) = match attempt {
                AttemptState::Duty(duty, status) => (Some(duty), status.word()),
                AttemptState::Unmaterialized if archived => (None, "archived"),
                AttemptState::Unmaterialized => (None, "dispatching"),
                AttemptState::Unknown => (None, "unknown"),
            };
            let mut value = json!({
                "key": dispatch.key,
                "token": dispatch.token,
                "assignee": dispatch.assignee,
                "duty": duty,
                "status": status,
                "retired": dispatch.retired,
                "manifest_hash": dispatch.manifest_hash,
            });
            if full {
                value["spec"] = json!(dispatch.spec);
                value["source"] = json!(dispatch.source);
            }
            value
        })
        .collect();
    let master = state
        .master
        .as_ref()
        .and_then(|id| st.members.get(id))
        .map(|m| json!({"member": m.id, "alias": m.binding.alias}));
    json!({
        "id": item.id,
        "title": item.title,
        "stage": state.stage.word(),
        "stage_label": label(state.stage),
        "reasons": state.reasons,
        "priority": item.priority,
        "scope": item.scope,
        "depends_on": item.depends_on,
        "owner_bu": item.owner_bu,
        "owner_display": owner.map(|b| b.name.clone()),
        "master": master,
        "pm_ref": item.pm_ref,
        "pm_ref_status": if item.pm_ref.is_some() { "unresolved" } else { "unlinked" },
        "hold": item.hold,
        "cancellation": item.cancellation,
        "completion": item.completion,
        "dispatches": dispatches,
        "next_action": next_step(state.stage),
    })
}

fn label(stage: ItemStage) -> &'static str {
    match stage {
        ItemStage::Unassigned => "미배정",
        ItemStage::DependencyWait => "선행 대기",
        ItemStage::Ready => "실행 가능",
        ItemStage::Dispatching => "배정 복구",
        ItemStage::AwaitingAcceptance => "수락 대기",
        ItemStage::Working => "진행",
        ItemStage::Blocked => "막힘",
        ItemStage::Vacant => "자리 비움",
        ItemStage::Review => "검수 대기",
        ItemStage::Complete => "완료",
        ItemStage::Cancelled => "취소",
        ItemStage::Held => "보류",
        ItemStage::Unknown => "확인 필요",
    }
}

/// What the stage asks for next, and of whom.
fn next_step(stage: ItemStage) -> &'static str {
    match stage {
        ItemStage::Unassigned => "일정 담당자가 책임 부를 정한다",
        ItemStage::DependencyWait => "선행 과업 검수 완료를 기다린다",
        ItemStage::Ready => "과업 책임자가 실행하거나 워커에게 배분한다",
        ItemStage::Dispatching => "동일 token으로 reconcile한다",
        ItemStage::AwaitingAcceptance => "배정된 워커가 소임을 수락한다",
        ItemStage::Working => "담당자가 결과를 수행한다",
        ItemStage::Blocked => "과업 책임자가 막힌 결정을 해결한다",
        ItemStage::Vacant => "책임자가 세션 바인딩을 확인한다",
        ItemStage::Review => "과업 책임자가 근거를 검토하고 complete한다",
        ItemStage::Complete => "후속 실행 가능 항목을 확인한다",
        ItemStage::Cancelled => "남은 소임과 자원을 정리한다",
        ItemStage::Held => "사람의 명시적인 재개를 기다린다",
        ItemStage::Unknown => "불명확한 연결을 확인한다",
    }
}
