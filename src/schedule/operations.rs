use super::request::{AddItem, ArchiveHistory, CancelItem, CompleteItem, EndAttempt, UpdateItem};
use super::runtime::{
    authorize_manager, authorize_master, dependencies_ready, operate, runtime_duty,
};
use super::*;
use crate::{authz, identity::Caller, model::RecordKind, ops, store::Store};
use serde_json::{Value, json};

/// Archive terminal items and enforce the byte limit; `heal` also deletes
/// older history to close a hole left by a missing segment.
pub fn archive_history(store: &Store, caller: &Caller, args: &ArchiveHistory) -> Result<Value> {
    let mut healed = crate::archive::Healed::default();
    operate(
        store,
        caller,
        args.expected_revision,
        false,
        |st, actor, team, document| {
            authorize_manager(st, actor, team, &[])?;
            let path = Path::new(&st.schedules[team].path);
            archive::sweep(
                st,
                team,
                document,
                path,
                true,
                store.archive_limit(),
                args.heal.then_some(&mut healed),
            )
        },
    )
    .map_err(|error| archive::heal_error(error, &healed))
}

pub fn add_item(store: &Store, caller: &Caller, args: &AddItem) -> Result<Value> {
    operate(
        store,
        caller,
        args.expected_revision,
        true,
        |st, actor, team, document| {
            nonempty(&args.title, "title")?;
            let item_scope = scope::normalize_list(&args.scope)?;
            authorize_manager(st, actor, team, &item_scope)?;
            let mut item = Item {
                id: format!("w-{}", document.schedule.next_item),
                title: args.title.clone(),
                pm_ref: args.pm_ref.clone(),
                priority: args.priority.unwrap_or(DEFAULT_PRIORITY),
                depends_on: args.depends_on.clone(),
                scope: item_scope,
                owner_bu: owner_ref(st, team, args.owner_bu.as_deref())?,
                hold: None,
                cancellation: None,
                dispatches: vec![],
                completion: None,
            };
            let satisfied =
                resolve_dependencies(st, team, &document.schedule, &item.id, &mut item.depends_on)?;
            document.schedule.next_item = document
                .schedule
                .next_item
                .checked_add(1)
                .ok_or_else(|| invalid("item ids exhausted"))?;
            document.schedule.items.push(item.clone());
            validate(&document.schedule)?;
            Ok(json!({"item":item,"satisfied":satisfied}))
        },
    )
}

/// Change an item. Its first dispatch fixes the scope, dependencies and
/// reference, but not the title, which the worker's contract does not hold.
pub fn update_item(store: &Store, caller: &Caller, args: &UpdateItem) -> Result<Value> {
    let mut renamed = None;
    let mut value = operate(
        store,
        caller,
        args.expected_revision,
        true,
        |st, actor, team, document| {
            let index = item_index(&document.schedule, &args.item)?;
            let item = document.schedule.items[index].clone();
            authorize_manager(st, actor, team, &item.scope)?;
            let contract =
                args.scope.is_some() || args.depends_on.is_some() || args.pm_ref.is_some();
            let named = contract || args.title.is_some() || args.owner_bu.is_some();
            if item.completion.is_some() && named {
                return Err(conflict("completed item contract is immutable"));
            }
            if item.cancellation.is_some() && args.title.is_some() {
                return Err(conflict("a cancelled item keeps its title"));
            }
            if !item.dispatches.is_empty() && contract {
                return Err(conflict("dispatched item contract is immutable"));
            }
            if args.owner_bu.is_some() {
                ensure_terminated(st, team, &document.schedule, &item)?;
            }
            let mut dependencies = args.depends_on.clone();
            let satisfied = if let Some(deps) = &mut dependencies {
                resolve_dependencies(st, team, &document.schedule, &item.id, deps)?
            } else {
                vec![]
            };
            let changed = &mut document.schedule.items[index];
            if let Some(title) = args.title.as_ref().filter(|title| **title != item.title) {
                changed.title = title.clone();
                renamed = Some(format!(
                    "schedule {} title changed from '{}' to '{title}'",
                    item.id, item.title
                ));
            }
            if let Some(priority) = args.priority {
                changed.priority = priority;
            }
            if let Some(scope) = &args.scope {
                changed.scope = scope::normalize_list(scope)?;
                authorize_manager(st, actor, team, &changed.scope)?;
            }
            if let Some(deps) = dependencies {
                changed.depends_on = deps;
            }
            if let Some(owner) = &args.owner_bu {
                changed.owner_bu = owner_ref(st, team, owner.as_deref())?;
            }
            if let Some(pm_ref) = &args.pm_ref {
                changed.pm_ref = pm_ref.clone();
            }
            let value = json!({"item":changed,"satisfied":satisfied});
            validate(&document.schedule)?;
            Ok(value)
        },
    )?;
    if let Some(text) = renamed {
        let recorded = transaction(store, caller, |st, actor| {
            let team = st.members[&actor.member].team.clone();
            ops::record_change(
                st,
                now_ms(),
                &actor.member,
                &[],
                &text,
                ops::Notify::Record,
                (RecordKind::Change, &team),
            );
            Ok(())
        });
        // The title is already changed, and a second try would find nothing to do.
        if let Err(error) = recorded {
            value["record_error"] = json!(format!("{text}: {}", error.message));
        }
    }
    Ok(value)
}

/// The task master accepts the reviewed result, which releases dependents.
pub fn complete_item(store: &Store, caller: &Caller, args: &CompleteItem) -> Result<Value> {
    operate(
        store,
        caller,
        args.expected_revision,
        true,
        |st, actor, team, document| {
            let index = item_index(&document.schedule, &args.item)?;
            let item = &document.schedule.items[index];
            authorize_master(st, actor, team, item)?;
            if item.completion.is_some() {
                return Err(conflict("item already completed"));
            }
            ensure_ready(&document.schedule, item)?;
            for dispatch in latest_dispatches(item)
                .into_iter()
                .filter(|d| d.retired.is_none())
            {
                if !matching_origin(st, team, &dispatch.assignee) {
                    return Err(conflict(
                        "unknown runtime origin cannot establish completion",
                    ));
                }
                if runtime_duty(st, &document.schedule, item, dispatch)?
                    .is_none_or(|d| d.status != DutyStatus::Done)
                {
                    return Err(conflict(
                        "all required worker attempts must be Done or explicitly retired",
                    ));
                }
            }
            nonempty(&args.evidence, "completion evidence")?;
            document.schedule.items[index].completion = Some(Completion {
                by: origin(st, team, &actor.member),
                at: now_ms(),
                evidence: args.evidence.clone(),
            });
            Ok(json!({"item":document.schedule.items[index]}))
        },
    )
}

/// Cancel an item. Its duties stay, so their holders can clean up.
pub fn cancel_item(store: &Store, caller: &Caller, args: &CancelItem) -> Result<Value> {
    operate(
        store,
        caller,
        args.expected_revision,
        true,
        |st, actor, team, document| {
            let index = item_index(&document.schedule, &args.item)?;
            let item = &document.schedule.items[index];
            authorize_recovery(st, actor, team, item)?;
            if item.completion.is_some() {
                return Err(conflict("completed item cannot be cancelled"));
            }
            nonempty(&args.reason, "cancellation reason")?;
            document.schedule.items[index].cancellation = Some(Decision {
                by: origin(st, team, &actor.member),
                at: now_ms(),
                reason: args.reason.clone(),
            });
            Ok(json!({"item":document.schedule.items[index]}))
        },
    )
}

/// Retire an attempt whose duty ended, or that never became one.
pub fn retire_attempt(store: &Store, caller: &Caller, args: &EndAttempt) -> Result<Value> {
    end_attempt(store, caller, args, false)
}

/// Retire an attempt only if no duty was ever issued for it.
pub fn abandon_attempt(store: &Store, caller: &Caller, args: &EndAttempt) -> Result<Value> {
    end_attempt(store, caller, args, true)
}

fn end_attempt(
    store: &Store,
    caller: &Caller,
    args: &EndAttempt,
    only_unissued: bool,
) -> Result<Value> {
    operate(
        store,
        caller,
        args.expected_revision,
        true,
        |st, actor, team, document| {
            let index = item_index(&document.schedule, &args.item)?;
            let item = &document.schedule.items[index];
            authorize_recovery(st, actor, team, item)?;
            if item.completion.is_some() {
                return Err(conflict("completed item history cannot be retired"));
            }
            let token = &args.token;
            let pos = item
                .dispatches
                .iter()
                .position(|d| &d.token == token)
                .ok_or_else(|| Error::new(Reason::NotFound, "dispatch token not found"))?;
            let dispatch = &item.dispatches[pos];
            if !matching_origin(st, team, &dispatch.assignee)
                || !matching_origin(st, team, &dispatch.issuer)
            {
                return Err(conflict(
                    "foreign runtime cannot prove an attempt terminated or absent",
                ));
            }
            if dispatch.retired.is_some() {
                return Ok(json!({"token":token,"retired":true}));
            }
            if let Some(duty) = runtime_duty(st, &document.schedule, item, dispatch)? {
                if only_unissued {
                    return Err(conflict("duty exists; retire only after known termination"));
                }
                terminated(st, duty, dispatch)?;
            }
            nonempty(&args.reason, "retirement reason")?;
            document.schedule.items[index].dispatches[pos].retired = Some(Decision {
                by: origin(st, team, &actor.member),
                at: now_ms(),
                reason: args.reason.clone(),
            });
            Ok(json!({"token":token,"retired":true}))
        },
    )
}

fn authorize_recovery(st: &State, actor: &Actor, team: &str, item: &Item) -> Result<()> {
    if st.teams[team].commander == actor.member {
        return authz::require(st, &actor.member, Verb::Assign, &item.scope);
    }
    authorize_manager(st, actor, team, &item.scope)
        .or_else(|_| authorize_master(st, actor, team, item))
}

fn owner_ref(st: &State, team: &str, value: Option<&str>) -> Result<Option<OriginRef>> {
    match value {
        None => Ok(None),
        Some(reference) => {
            let id = crate::authz::resolve_bu(st, Some(team), reference)?;
            if st
                .bus
                .get(&id)
                .is_none_or(|b| b.team != team || b.status != BuStatus::Open)
                || authz::bu_cancelled(st, &id)
            {
                return Err(conflict("owner unit must be open in this team"));
            }
            Ok(Some(origin(st, team, &id)))
        }
    }
}

pub(super) fn ensure_ready(schedule: &Schedule, item: &Item) -> Result<()> {
    if item.cancellation.is_some() {
        return Err(Error::new(Reason::Cancelled, "schedule item cancelled"));
    }
    if item.completion.is_some() {
        return Err(conflict("schedule item completed"));
    }
    if let Some(hold) = &item.hold {
        return Err(Error::new(
            Reason::Held,
            format!("schedule item held until {}", hold.until),
        ));
    }
    if !dependencies_ready(schedule, item) {
        return Err(conflict("schedule dependencies are not accepted"));
    }
    Ok(())
}

fn terminated(st: &State, duty: &Duty, dispatch: &Dispatch) -> Result<()> {
    if duty.status.is_open() {
        return Err(conflict("worker attempt is still live"));
    }
    for lease in st
        .leases
        .values()
        .filter(|l| l.holder == duty.assignee && l.expires_at > now_ms())
    {
        let key = scope::parse(&lease.key)?;
        if dispatch
            .spec
            .scope
            .iter()
            .any(|s| scope::parse(s).is_ok_and(|s| s.overlaps(&key)))
        {
            return Err(conflict(
                "worker still holds resources in the attempt scope",
            ));
        }
    }
    Ok(())
}

pub(super) fn ensure_terminated(
    st: &State,
    team: &str,
    schedule: &Schedule,
    item: &Item,
) -> Result<()> {
    for dispatch in &item.dispatches {
        if dispatch.retired.is_some() {
            continue;
        }
        if !matching_origin(st, team, &dispatch.assignee) {
            return Err(conflict("foreign runtime attempt is unresolved"));
        }
        let duty = runtime_duty(st, schedule, item, dispatch)?.ok_or_else(|| {
            conflict("unmaterialized attempt needs explicit abandonment before reassignment")
        })?;
        terminated(st, duty, dispatch)?;
    }
    Ok(())
}

fn resolve_dependencies(
    st: &State,
    team: &str,
    schedule: &Schedule,
    id: &str,
    deps: &mut Vec<String>,
) -> Result<Vec<String>> {
    let mut allowed: BTreeSet<_> = schedule
        .items
        .iter()
        .map(|item| item.id.as_str())
        .chain(schedule.retired.iter().map(|item| item.id.as_str()))
        .collect();
    for dependency in deps.iter() {
        if absent_retired(schedule, dependency) {
            allowed.insert(dependency);
        }
    }
    validate_dependencies(id, deps, &allowed)?;
    let mut archived = vec![];
    for dependency in deps
        .iter()
        .filter(|dependency| absent_retired(schedule, dependency))
    {
        match archive::lookup(Path::new(&st.schedules[team].path), schedule, dependency) {
            Ok(item) => archived.push(item),
            Err(error) if error.reason == Reason::NotFound => {
                return Err(conflict(format!(
                    "schedule dependency {dependency} expired from the archive; omit it if it was complete"
                )));
            }
            Err(error) => return Err(error),
        }
    }
    let mut satisfied = vec![];
    for dependency in deps.iter() {
        if schedule
            .items
            .iter()
            .any(|item| item.id == *dependency && item.cancellation.is_some())
            || schedule
                .retired
                .iter()
                .any(|item| item.id == *dependency && item.state == RetiredState::Cancelled)
            || archived
                .iter()
                .any(|item| item.id == *dependency && item.cancellation.is_some())
        {
            return Err(conflict(format!(
                "schedule dependency {dependency} is cancelled"
            )));
        }
        if absent_retired(schedule, dependency) {
            if archived
                .iter()
                .any(|item| item.id == *dependency && item.completion.is_some())
            {
                satisfied.push(dependency.clone());
            } else {
                return Err(invalid("missing, repeated, or self dependency"));
            }
        }
    }
    deps.retain(|dependency| !satisfied.contains(dependency));
    Ok(satisfied)
}
