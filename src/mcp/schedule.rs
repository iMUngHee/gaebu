//! The Schedule tools: their schemas and how their arguments decode.

use crate::error::{Error, Reason, Result};
use crate::identity::Caller;
use crate::store::Store;
use crate::{schedule, schedule_view};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::path::PathBuf;

pub fn tools() -> Vec<Value> {
    let string = json!({"type":"string"});
    let strings = json!({"type":"array","items":{"type":"string"}});
    let revision = json!({"type":"integer","minimum":0});
    let pm = json!({"type":["object","null"],"properties":{"task":string,"item":string,"plan":{"type":["string","null"]}},"required":["task","item"],"additionalProperties":false});
    let spec = json!({"type":"object","properties":{"intent":string,"outcome":string,"scope":strings,"decision_rights":string,"escalate_on":strings,"done_criteria":string,"plan_ref":{"type":["string","null"]},"exec_root":{"type":["string","null"]},"source_quote":string},"required":["intent","outcome","decision_rights","escalate_on","done_criteria"],"additionalProperties":false});
    [
        ("schedule_offer","Offer the commander's registered Schedule to another active team, or withdraw the offer",json!({"to":string,"withdraw":{"type":"boolean"}}),vec![]),
        ("schedule_adopt","Adopt a team's whole Schedule. Active sources must offer it; source runtime holds require current-turn evidence. An unregistered path always requires human evidence. Existing item holds remain.",json!({"team":string,"path":string,"evidence":string,"explicit":{"type":"boolean"}}),vec![]),
        ("schedule_show","Read compact open work, all history, or one full Schedule item",json!({"item":string,"all":{"type":"boolean"}}),vec![]),
        ("schedule_archive","Archive eligible terminal Schedule items and enforce the byte limit, permanently deleting old segments. expired reports removed segments/rows; retained_bytes and limit_bytes show bounds; expiry_deferred reports deletion failures. heal=true explicitly deletes older history to repair holes; healed separates listed and unlisted removals, heal_deferred/hole_remaining report partial recovery.",json!({"expected_revision":revision,"heal":{"type":"boolean"}}),vec![]),
        ("schedule_move","Move the commander team's missing Schedule registration to an existing file",json!({"path":string}),vec!["path"]),
        ("schedule_add","Add an operational work item without changing PM",json!({"title":string,"scope":strings,"owner_bu":{"type":["string","null"]},"priority":{"type":"integer","minimum":0,"maximum":65535},"depends_on":strings,"pm_ref":pm,"expected_revision":revision}),vec!["title","scope"]),
        ("schedule_update","Change an open item. Its first dispatch fixes scope, depends_on and pm_ref. record_error means that the new title was saved without a team record.",json!({"item":string,"title":string,"scope":strings,"owner_bu":{"type":["string","null"]},"priority":{"type":"integer","minimum":0,"maximum":65535},"depends_on":strings,"pm_ref":pm,"expected_revision":revision}),vec!["item"]),
        ("schedule_dispatch","Dispatch idempotently. Omitted spec.scope inherits the item scope. Omitted key uses default within this item. Use distinct keys for parallel assignments.",json!({"item":string,"key":string,"assignee":string,"spec":spec,"predecessor":string,"expected_revision":revision}),vec!["item","assignee","spec"]),
        ("schedule_reconcile","Recover committed assignment tokens without creating new work",json!({"item":string,"token":string}),vec![]),
        ("schedule_retire","Retire a terminated attempt or prove an unmaterialized token absent",json!({"item":string,"token":string,"reason":string,"expected_revision":revision}),vec!["item","token","reason"]),
        ("schedule_abandon","Tombstone a token only after proving the current runtime never materialized it",json!({"item":string,"token":string,"reason":string,"expected_revision":revision}),vec!["item","token","reason"]),
        ("schedule_complete","Current task master records explicit review acceptance evidence",json!({"item":string,"evidence":string,"expected_revision":revision}),vec!["item","evidence"]),
        ("schedule_cancel","Cancel a schedule item while preserving duty cleanup paths",json!({"item":string,"reason":string,"expected_revision":revision}),vec!["item","reason"]),
    ].into_iter().map(|(name,description,properties,required)|json!({"name":name,"description":description,"inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}})).collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Show {
    item: Option<String>,
    #[serde(default)]
    all: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Move {
    path: PathBuf,
}

fn decode<T: DeserializeOwned>(args: &Value) -> Result<T> {
    serde_json::from_value(args.clone())
        .map_err(|e| Error::new(Reason::InvalidArgument, e.to_string()))
}

pub fn call(store: &Store, caller: &Caller, name: &str, args: &Value) -> Result<Value> {
    match name {
        "schedule_show" => {
            let Show { item, all } = decode(args)?;
            schedule_view::for_session(store, &caller.session_id, item.as_deref(), all)
        }
        "schedule_offer" => schedule::offer(store, caller, &decode(args)?),
        "schedule_adopt" => schedule::adopt(store, caller, &decode(args)?),
        "schedule_archive" => schedule::archive_history(store, caller, &decode(args)?),
        "schedule_move" => schedule::move_registration(store, caller, &decode::<Move>(args)?.path),
        "schedule_add" => schedule::add_item(store, caller, &decode(args)?),
        "schedule_update" => schedule::update_item(store, caller, &decode(args)?),
        "schedule_dispatch" => schedule::dispatch_item(store, caller, &decode(args)?),
        "schedule_reconcile" => schedule::reconcile(store, caller, &decode(args)?),
        "schedule_retire" => schedule::retire_attempt(store, caller, &decode(args)?),
        "schedule_abandon" => schedule::abandon_attempt(store, caller, &decode(args)?),
        "schedule_complete" => schedule::complete_item(store, caller, &decode(args)?),
        "schedule_cancel" => schedule::cancel_item(store, caller, &decode(args)?),
        _ => Err(Error::new(Reason::InvalidArgument, "unknown schedule tool")),
    }
}
