//! `gaebu schedule …`.

use super::{mutating_caller, print_json};
use crate::error::{Error, Reason, Result};
use crate::evidence::{Away, Directive};
use crate::pager::Pager;
use crate::schedule::request::{
    AddItem, Adopt, ArchiveHistory, CancelItem, CompleteItem, DispatchBrief, DispatchItem,
    EndAttempt, Offer, Reconcile, UpdateItem,
};
use crate::schedule::{self, PmRef};
use crate::store::Store;
use crate::{command, identity, schedule_view};
use clap::Subcommand;
use serde::de::DeserializeOwned;
use serde_json::Value;

#[derive(Debug, Subcommand)]
pub enum ScheduleCmd {
    /// Show open work by default, or one full item by ID.
    Show {
        #[arg(conflicts_with = "all")]
        item: Option<String>,
        /// Include completed, cancelled and archived work.
        #[arg(long)]
        all: bool,
        #[arg(long)]
        session: Option<String>,
    },
    #[command(flatten)]
    Change(Change),
}

#[derive(Debug, Subcommand)]
pub enum Change {
    /// Offer this team's Schedule to another team or withdraw its offer.
    Offer {
        #[arg(
            long,
            required_unless_present = "withdraw",
            conflicts_with = "withdraw"
        )]
        to: Option<String>,
        #[arg(long)]
        withdraw: bool,
    },
    /// Adopt a team's Schedule, or an unregistered file with human evidence.
    Adopt {
        #[arg(required_unless_present = "path", conflicts_with = "path")]
        team: Option<String>,
        #[arg(long)]
        path: Option<std::path::PathBuf>,
        #[arg(long)]
        evidence: Option<String>,
        #[arg(long)]
        explicit: bool,
    },
    Init {
        path: std::path::PathBuf,
    },
    Attach {
        path: std::path::PathBuf,
    },
    /// Root directive: seat, replace or remove (`commander`) the separate
    /// Schedule manager, quoting the human's current-turn words. A pending
    /// choice takes effect when the target's hook confirms its binding.
    Manager {
        member: String,
        #[arg(long, value_delimiter = ',')]
        scope: Vec<String>,
        #[arg(long)]
        evidence: String,
        /// The user's words name both this action and its target.
        #[arg(long)]
        explicit: bool,
    },
    Archive {
        /// Delete older history to turn a missing-segment hole into an expired prefix.
        #[arg(long)]
        heal: bool,
        #[arg(long)]
        expected_revision: Option<u64>,
    },
    Move {
        path: std::path::PathBuf,
    },
    Add {
        #[arg(long)]
        title: String,
        #[arg(long, value_delimiter = ',')]
        scope: Vec<String>,
        #[arg(long)]
        owner_bu: Option<String>,
        #[arg(long, default_value_t = 100)]
        priority: u16,
        #[arg(long, value_delimiter = ',')]
        depends_on: Vec<String>,
        /// Structured PM reference JSON: {"task":"KEY","item":"id","plan":"relative/path"}.
        #[arg(long)]
        pm_ref: Option<String>,
    },
    /// Change an open item. Its first dispatch fixes the scope, dependencies
    /// and reference.
    Update {
        item: String,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        priority: Option<u16>,
        #[arg(long, value_delimiter = ',')]
        scope: Option<Vec<String>>,
        #[arg(long)]
        owner_bu: Option<String>,
        #[arg(long, value_delimiter = ',')]
        depends_on: Option<Vec<String>>,
        #[arg(long)]
        expected_revision: Option<u64>,
        #[arg(long)]
        pm_ref: Option<String>,
        #[arg(long, conflicts_with = "owner_bu")]
        clear_owner: bool,
    },
    Dispatch {
        item: String,
        /// Stable retry key within the item. Defaults to "default". Use distinct keys for parallel assignments.
        #[arg(long)]
        key: Option<String>,
        #[arg(long = "to")]
        assignee: String,
        /// JSON brief, or `@<path>` to read it from a file. Omit scope to take
        /// the whole item scope.
        #[arg(long)]
        spec: String,
        /// A paragraph to put after the brief's intent.
        #[arg(long, value_name = "TEXT")]
        add: Option<String>,
        /// Refuse a stale item, including a scope changed since inspection.
        #[arg(long)]
        expected_revision: Option<u64>,
        #[arg(long)]
        predecessor: Option<String>,
    },
    Reconcile {
        item: Option<String>,
        #[arg(long)]
        token: Option<String>,
    },
    Retire {
        item: String,
        token: String,
        #[arg(long)]
        reason: String,
    },
    Abandon {
        item: String,
        token: String,
        #[arg(long)]
        reason: String,
    },
    Complete {
        item: String,
        #[arg(long)]
        evidence: String,
    },
    Cancel {
        item: String,
        #[arg(long)]
        reason: String,
    },
    Hold {
        item: String,
        #[arg(long)]
        until: String,
        #[arg(long)]
        evidence: String,
        #[arg(long)]
        explicit: bool,
    },
    Release {
        item: String,
        #[arg(long)]
        evidence: String,
        #[arg(long)]
        explicit: bool,
    },
}

fn json_arg<T: DeserializeOwned>(flag: &str, text: &str) -> Result<T> {
    // serde would fill a struct from an array by position.
    if text.trim_start().starts_with('[') {
        return Err(Error::new(
            Reason::InvalidArgument,
            format!("{flag}: expected a JSON object, not an array"),
        ));
    }
    serde_json::from_str(text)
        .map_err(|e| Error::new(Reason::InvalidArgument, format!("{flag}: {e}")))
}

/// A brief starts with `{`, so `@` can only name a file.
fn brief_text(spec: String) -> Result<String> {
    let Some(path) = spec.strip_prefix('@') else {
        return Ok(spec);
    };
    std::fs::read_to_string(path)
        .map_err(|e| Error::new(Reason::InvalidArgument, format!("--spec {path}: {e}")))
}

pub fn run(cmd: ScheduleCmd, json: bool, pager: &dyn Pager) -> Result<()> {
    let store = Store::from_env()?;
    match cmd {
        ScheduleCmd::Show { item, all, session } => {
            let session = match session {
                Some(session) => session,
                None => identity::from_pager(pager)?.session_id,
            };
            let view = schedule_view::for_session(&store, &session, item.as_deref(), all)?;
            print_result(json, &view);
        }
        ScheduleCmd::Change(cmd) => {
            let caller = mutating_caller(pager)?;
            let op = || change(&store, pager, &caller, cmd);
            command::change(&store, pager, op, |result| print_result(json, result))?;
        }
    }
    Ok(())
}

fn print_result(json: bool, result: &Value) {
    if json {
        println!("{result}");
    } else if let Some(items) = result.get("items").and_then(Value::as_array) {
        print_items(result, items);
    } else {
        print_json(result);
    }
}

fn change(
    store: &Store,
    pager: &dyn Pager,
    caller: &identity::Caller,
    cmd: Change,
) -> Result<Value> {
    match cmd {
        Change::Offer { to, withdraw } => schedule::offer(store, caller, &Offer { to, withdraw }),
        Change::Adopt {
            team,
            path,
            evidence,
            explicit,
        } => schedule::adopt(
            store,
            caller,
            &Adopt {
                team,
                path,
                evidence,
                explicit,
            },
        ),
        Change::Init { path } => schedule::register(store, caller, &path, true),
        Change::Attach { path } => schedule::register(store, caller, &path, false),
        Change::Manager {
            member,
            scope,
            evidence,
            explicit,
        } => schedule::set_manager(store, caller, &member, &scope, &evidence, explicit),
        Change::Archive {
            heal,
            expected_revision,
        } => schedule::archive_history(
            store,
            caller,
            &ArchiveHistory {
                heal,
                expected_revision,
            },
        ),
        Change::Move { path } => schedule::move_registration(store, caller, &path),
        Change::Add {
            title,
            scope,
            owner_bu,
            priority,
            depends_on,
            pm_ref,
        } => schedule::add_item(
            store,
            caller,
            &AddItem {
                title,
                scope,
                owner_bu,
                priority: Some(priority),
                depends_on,
                pm_ref: pm_ref
                    .map(|text| json_arg::<Option<PmRef>>("--pm-ref", &text))
                    .transpose()?
                    .flatten(),
                expected_revision: None,
            },
        ),
        Change::Update {
            item,
            title,
            priority,
            scope,
            owner_bu,
            depends_on,
            expected_revision,
            pm_ref,
            clear_owner,
        } => schedule::update_item(
            store,
            caller,
            &UpdateItem {
                item,
                title,
                scope,
                owner_bu: if clear_owner {
                    Some(None)
                } else {
                    owner_bu.map(Some)
                },
                priority,
                depends_on,
                pm_ref: pm_ref.map(|text| json_arg("--pm-ref", &text)).transpose()?,
                expected_revision,
            },
        ),
        Change::Dispatch {
            item,
            key,
            assignee,
            spec,
            add,
            expected_revision,
            predecessor,
        } => {
            let mut spec: DispatchBrief = json_arg("--spec", &brief_text(spec)?)?;
            if let Some(text) = add {
                spec.add(&text);
            }
            schedule::dispatch_item(
                store,
                caller,
                &DispatchItem {
                    item,
                    key,
                    assignee,
                    spec,
                    predecessor,
                    expected_revision,
                },
            )
        }
        Change::Reconcile { item, token } => {
            schedule::reconcile(store, caller, &Reconcile { item, token })
        }
        Change::Retire {
            item,
            token,
            reason,
        } => schedule::retire_attempt(store, caller, &attempt(item, token, reason)),
        Change::Abandon {
            item,
            token,
            reason,
        } => schedule::abandon_attempt(store, caller, &attempt(item, token, reason)),
        Change::Complete { item, evidence } => schedule::complete_item(
            store,
            caller,
            &CompleteItem {
                item,
                evidence,
                expected_revision: None,
            },
        ),
        Change::Cancel { item, reason } => schedule::cancel_item(
            store,
            caller,
            &CancelItem {
                item,
                reason,
                expected_revision: None,
            },
        ),
        Change::Hold {
            item,
            until,
            evidence,
            explicit,
        } => {
            let away = Some(&Away::Stop);
            let session = &caller.session_id;
            let words = Directive::read_away(store, pager, session, &evidence, explicit, away)?;
            schedule::hold_item(store, caller, &item, &until, &words)
        }
        Change::Release {
            item,
            evidence,
            explicit,
        } => {
            let away = Some(&Away::Card {
                command: format!("gaebu schedule release {item}"),
                hold: schedule::shown_item_hold(store, caller, &item)?,
            });
            let session = &caller.session_id;
            let words = Directive::read_away(store, pager, session, &evidence, explicit, away)?;
            schedule::release_item(store, caller, &item, &words)
        }
    }
}

fn attempt(item: String, token: String, reason: String) -> EndAttempt {
    EndAttempt {
        item,
        token,
        reason,
        expected_revision: None,
    }
}

fn print_items(result: &Value, items: &[Value]) {
    if !result["registered"].as_bool().unwrap_or(false) {
        println!("일정 미등록 — gaebu schedule init <schedule.md>");
        return;
    }
    if let Some(error) = result.get("error") {
        println!(
            "일정 확인 필요: {}",
            error["message"].as_str().unwrap_or("unknown")
        );
        return;
    }
    println!(
        "일정 {} · rev {}",
        result["schedule_id"].as_str().unwrap_or(""),
        result["revision"]
    );
    for item in items {
        println!(
            "{} [{}] {} · {}",
            item["id"].as_str().unwrap_or(""),
            item["stage_label"].as_str().unwrap_or(""),
            item["title"].as_str().unwrap_or(""),
            item["next_action"].as_str().unwrap_or("")
        );
    }
}
