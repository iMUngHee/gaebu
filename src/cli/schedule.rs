//! `gaebu schedule …`.

use super::{mutating_caller, print_json};
use crate::error::{Error, Reason, Result};
use crate::pager::Pager;
use crate::schedule::request::{
    AddItem, Adopt, ArchiveHistory, CancelItem, CompleteItem, DispatchItem, EndAttempt, Offer,
    Reconcile, UpdateItem,
};
use crate::schedule::{self, PmRef};
use crate::store::Store;
use crate::{command, identity, schedule_view};
use clap::Subcommand;
use serde::de::DeserializeOwned;
use serde_json::Value;

#[derive(Debug, Subcommand)]
pub enum ScheduleCmd {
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
    /// Schedule manager, quoting the human's current-turn words.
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
    Show {
        #[arg(conflicts_with = "all")]
        item: Option<String>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        session: Option<String>,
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
        #[arg(long)]
        key: String,
        #[arg(long = "to")]
        assignee: String,
        #[arg(long)]
        spec: String,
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
    serde_json::from_str(text)
        .map_err(|e| Error::new(Reason::InvalidArgument, format!("{flag}: {e}")))
}

pub fn run(cmd: ScheduleCmd, json: bool, pager: &dyn Pager) -> Result<()> {
    let store = Store::from_env()?;
    let result = match cmd {
        ScheduleCmd::Show { item, all, session } => {
            let session = match session {
                Some(session) => session,
                None => identity::from_pager(pager)?.session_id,
            };
            schedule_view::for_session(&store, &session, item.as_deref(), all)?
        }
        cmd => {
            let caller = mutating_caller(pager)?;
            command::change(&store, pager, || change(&store, &caller, cmd))?
        }
    };
    if json {
        println!("{result}");
    } else if let Some(items) = result.get("items").and_then(Value::as_array) {
        print_items(&result, items);
    } else {
        print_json(&result);
    }
    Ok(())
}

fn change(store: &Store, caller: &identity::Caller, cmd: ScheduleCmd) -> Result<Value> {
    match cmd {
        ScheduleCmd::Show { .. } => Err(Error::new(
            Reason::InvalidArgument,
            "schedule show is read-only",
        )),
        ScheduleCmd::Offer { to, withdraw } => {
            schedule::offer(store, caller, &Offer { to, withdraw })
        }
        ScheduleCmd::Adopt {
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
        ScheduleCmd::Init { path } => schedule::register(store, caller, &path, true),
        ScheduleCmd::Attach { path } => schedule::register(store, caller, &path, false),
        ScheduleCmd::Manager {
            member,
            scope,
            evidence,
            explicit,
        } => schedule::set_manager(store, caller, &member, &scope, &evidence, explicit),
        ScheduleCmd::Archive {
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
        ScheduleCmd::Move { path } => schedule::move_registration(store, caller, &path),
        ScheduleCmd::Add {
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
        ScheduleCmd::Update {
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
        ScheduleCmd::Dispatch {
            item,
            key,
            assignee,
            spec,
            predecessor,
        } => schedule::dispatch_item(
            store,
            caller,
            &DispatchItem {
                item,
                key,
                assignee,
                spec: json_arg("--spec", &spec)?,
                predecessor,
                expected_revision: None,
            },
        ),
        ScheduleCmd::Reconcile { item, token } => {
            schedule::reconcile(store, caller, &Reconcile { item, token })
        }
        ScheduleCmd::Retire {
            item,
            token,
            reason,
        } => schedule::retire_attempt(store, caller, &attempt(item, token, reason)),
        ScheduleCmd::Abandon {
            item,
            token,
            reason,
        } => schedule::abandon_attempt(store, caller, &attempt(item, token, reason)),
        ScheduleCmd::Complete { item, evidence } => schedule::complete_item(
            store,
            caller,
            &CompleteItem {
                item,
                evidence,
                expected_revision: None,
            },
        ),
        ScheduleCmd::Cancel { item, reason } => schedule::cancel_item(
            store,
            caller,
            &CancelItem {
                item,
                reason,
                expected_revision: None,
            },
        ),
        ScheduleCmd::Hold {
            item,
            until,
            evidence,
            explicit,
        } => schedule::hold_item(store, caller, &item, &until, &evidence, explicit),
        ScheduleCmd::Release {
            item,
            evidence,
            explicit,
        } => schedule::release_item(store, caller, &item, &evidence, explicit),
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
