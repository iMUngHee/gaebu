use super::operations::ensure_ready;
use super::request::{DispatchItem, Reconcile};
use super::runtime::{authorize_master, lock_document, operate, runtime_duty, transaction};
use super::*;
use crate::{
    evidence::Directive,
    identity::{self, Caller},
    ops,
    store::{CLI_DEADLINE, Store},
};
use serde_json::{Value, json};

/// An assignment committed in the document, with no runtime duty yet.
#[derive(Debug, Clone, Serialize)]
pub struct Reserved {
    pub item: String,
    pub token: String,
}

/// Commit an assignment without materializing it. After a runtime write
/// failure the caller resumes with the returned token.
pub fn reserve(store: &Store, caller: &Caller, args: &DispatchItem) -> Result<Reserved> {
    operate(
        store,
        caller,
        args.expected_revision,
        true,
        |st, actor, team, document| {
            let index = item_index(&document.schedule, &args.item)?;
            let item = &document.schedule.items[index];
            authorize_master(st, actor, team, item)?;
            ensure_ready(&document.schedule, item)?;
            let key = args.key.as_deref().unwrap_or("default");
            nonempty(key, "dispatch key")?;
            let assignee = crate::authz::resolve_member(st, Some(team), &args.assignee)?;
            let spec = args.spec.resolve(&item.scope)?;
            nonempty(&spec.outcome, "outcome")?;
            nonempty(&spec.done_criteria, "done criteria")?;
            if !scope::within(&spec.scope, &item.scope)? {
                return Err(Error::new(
                    Reason::OutOfScope,
                    "worker duty exceeds schedule item scope",
                ));
            }
            let previous = item.dispatches.iter().rev().find(|d| d.key == key);
            if let Some(old) = previous.filter(|d| d.retired.is_none()) {
                if old.assignee.id != assignee || old.spec != spec {
                    return Err(conflict(
                        "dispatch key already has a different immutable manifest; retire it before replacement",
                    ));
                }
                return Ok(Reserved {
                    item: item.id.clone(),
                    token: old.token.clone(),
                });
            }
            if previous.is_some()
                && args.predecessor.as_deref() != previous.map(|d| d.token.as_str())
            {
                return Err(conflict("replacement must name its retired predecessor"));
            }
            let mut duty_spec = spec.duty_spec(None);
            crate::evidence::attach_source(store, &actor.session_id, &mut duty_spec)?;
            let mut probe = st.clone();
            ops::duty_issue(&mut probe, now_ms(), actor, &assignee, duty_spec.clone())?;
            let token = format!("x-{}", document.schedule.next_dispatch);
            let mut dispatch = Dispatch {
                key: key.to_owned(),
                token: token.clone(),
                assignee: origin(st, team, &assignee),
                issuer: origin(st, team, &actor.member),
                source: duty_spec.source.clone(),
                spec,
                manifest_hash: String::new(),
                predecessor: previous.map(|d| d.token.clone()),
                retired: None,
            };
            dispatch.manifest_hash = manifest_hash(&dispatch)?;
            document.schedule.next_dispatch = document
                .schedule
                .next_dispatch
                .checked_add(1)
                .ok_or_else(|| invalid("dispatch ids exhausted"))?;
            document.schedule.items[index].dispatches.push(dispatch);
            Ok(Reserved {
                item: args.item.clone(),
                token,
            })
        },
    )
}

/// Commit an assignment and issue its duty; a repeat returns the same duty.
pub fn dispatch_item(store: &Store, caller: &Caller, args: &DispatchItem) -> Result<Value> {
    let reserved = reserve(store, caller, args)?;
    materialize(store, caller, &reserved.item, &reserved.token)
}

fn materialize(store: &Store, caller: &Caller, item_id: &str, token: &str) -> Result<Value> {
    let snapshot = store.read_current()?;
    let actor = identity::actor(&snapshot, caller)?;
    let team = snapshot.members[&actor.member].team.clone();
    let reg = snapshot
        .schedules
        .get(&team)
        .cloned()
        .ok_or_else(|| Error::new(Reason::NotFound, "team has no schedule"))?;
    let (_file, document) = lock_document(Path::new(&reg.path))?;
    store.transact(CLI_DEADLINE, |st| {
        let actor = identity::actor(st, caller)?;
        if st.schedules.get(&team) != Some(&reg) || document.schedule.id != reg.schedule_id {
            return Err(conflict("schedule registration changed"));
        }
        let item = &document.schedule.items[item_index(&document.schedule, item_id)?];
        let dispatch = item
            .dispatches
            .iter()
            .find(|d| d.token == token)
            .ok_or_else(|| Error::new(Reason::NotFound, "dispatch token missing"))?;
        if dispatch.retired.is_some() {
            return Err(conflict("dispatch token has a retirement tombstone"));
        }
        if !matching_origin(st, &team, &dispatch.assignee)
            || !matching_origin(st, &team, &dispatch.issuer)
        {
            return Err(conflict("dispatch runtime origin does not match"));
        }
        if let Some(duty) = runtime_duty(st, &document.schedule, item, dispatch)? {
            return Ok(json!({"item":item_id,"token":token,"duty":duty.id,"existing":true}));
        }
        authorize_master(st, &actor, &team, item)?;
        ensure_ready(&document.schedule, item)?;
        if dispatch.issuer.id != actor.member {
            return Err(Error::new(
                Reason::NoGrant,
                "only original current task master materializes this assignment",
            ));
        }
        let spec = dispatch.spec.duty_spec(dispatch.source.clone());
        let outcome = ops::duty_issue(st, now_ms(), &actor, &dispatch.assignee.id, spec)?;
        let duty = st.duties.get_mut(&outcome.ids[0]).unwrap();
        duty.schedule_ref = Some(ScheduleRef {
            schedule_id: document.schedule.id.clone(),
            item_id: item.id.clone(),
            dispatch_token: token.into(),
            manifest_hash: dispatch.manifest_hash.clone(),
        });
        Ok(json!({"item":item_id,"token":token,"duty":duty.id,"existing":false}))
    })
}

/// Issue the duties of committed assignments that have none.
pub fn reconcile(store: &Store, caller: &Caller, args: &Reconcile) -> Result<Value> {
    let st = store.read_current()?;
    let actor = identity::actor(&st, caller)?;
    let team = &st.members[&actor.member].team;
    let reg = st
        .schedules
        .get(team)
        .ok_or_else(|| Error::new(Reason::NotFound, "team has no schedule"))?;
    let document = read_document(Path::new(&reg.path))?;
    if let Some(item) = &args.item {
        item_index(&document.schedule, item)?;
    }
    let mut results = vec![];
    for item in &document.schedule.items {
        if args.item.as_deref().is_some_and(|id| id != item.id) {
            continue;
        }
        for dispatch in item.dispatches.iter().filter(|d| d.retired.is_none()) {
            if args
                .token
                .as_deref()
                .is_some_and(|token| token != dispatch.token)
            {
                continue;
            }
            let result = materialize(store, caller, &item.id, &dispatch.token);
            results.push(match result {Ok(value)=>value,Err(error)=>json!({"item":item.id,"token":dispatch.token,"error":{"reason":error.reason,"message":error.message}})});
        }
    }
    if args.token.is_some() && results.is_empty() {
        return Err(conflict("token is missing or retired"));
    }
    Ok(json!({"results":results}))
}

/// Root directive: hold an item until the human lifts it.
pub fn hold_item(
    store: &Store,
    caller: &Caller,
    item: &str,
    until: &str,
    words: &Directive<'_>,
) -> Result<Value> {
    let until = until.split_whitespace().collect::<Vec<_>>().join(" ");
    if until.is_empty() || until.chars().count() > 120 || until.chars().any(char::is_control) {
        return Err(invalid("until must be 1-120 characters on one line"));
    }
    operate(store, caller, None, true, |st, _, _, document| {
        let evidence = words.confirm(st)?;
        let index = item_index(&document.schedule, item)?;
        let key = item_key(&document.schedule, item);
        ops::refuse_overruled(st, &evidence, "release", &key, item)?;
        let item = &mut document.schedule.items[index];
        if item.hold.is_some() {
            return Err(conflict("item already held; release it first"));
        }
        item.hold = Some(Hold {
            evidence,
            until,
            at: now_ms(),
        });
        Ok(json!({"item":item}))
    })
}

/// The hold on an item, for a card.
pub fn shown_item_hold(
    store: &Store,
    caller: &Caller,
    item: &str,
) -> Result<Option<ops::ShownHold>> {
    let st = store.read_current()?;
    let actor = identity::actor(&st, caller)?;
    let Some(registration) = st.schedules.get(&st.members[&actor.member].team) else {
        return Err(Error::new(
            Reason::NotFound,
            "team has no registered schedule",
        ));
    };
    let schedule = read_document(Path::new(&registration.path))?.schedule;
    let item = &schedule.items[item_index(&schedule, item)?];
    let show = |hold| ops::show_hold(&item.id, &item.title, hold);
    Ok(item.hold.as_ref().map(show))
}

/// Root directive: lift the hold on an item. The team's state keeps the release,
/// so older words cannot hold the item again.
pub fn release_item(
    store: &Store,
    caller: &Caller,
    item: &str,
    words: &Directive<'_>,
) -> Result<Value> {
    let (mut value, evidence, key) = operate(store, caller, None, true, |st, _, _, document| {
        let evidence = words.confirm(st)?;
        let index = item_index(&document.schedule, item)?;
        let key = ops::root_key(&evidence, "release", &item_key(&document.schedule, item));
        let item = &mut document.schedule.items[index];
        let Some(hold) = &item.hold else {
            return Err(Error::new(Reason::NotFound, "no hold on this item"));
        };
        ops::may_release(hold, &evidence)?;
        item.hold = None;
        Ok((json!({"item":item}), evidence, key))
    })?;
    let recorded = transaction(store, caller, |st, actor| {
        let team = st.members[&actor.member].team.clone();
        ops::root_done(st, now_ms(), &evidence, key, &team);
        Ok(())
    });
    // The hold is already lifted, and a second try would find none.
    if let Err(error) = recorded {
        value["record_error"] = json!(format!("{item} released: {}", error.message));
    }
    Ok(value)
}

/// Names an item in `root_actions`, where two teams may each have a `w-1`.
fn item_key(schedule: &Schedule, item: &str) -> String {
    format!("{}/{item}", schedule.id)
}
