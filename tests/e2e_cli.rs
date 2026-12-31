//! End to end through the CLI with a fake pager: the user's words become a
//! root appointment, sessions confirm their seats from their own hooks, and
//! the commander delegates. GAEBU_HOME is process-global, so these tests run
//! one at a time.

mod mail;

use gaebu::error::Result;
use gaebu::evidence::{self, Away, Directive};
use gaebu::model::{BindingState, DutyStatus, Tool};
use gaebu::pager::{HostStatus, Pager, WhoAmI};
use gaebu::store::{EventKind, Store};
use mail::{WROTE, pressed, wrote};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::Mutex;

static SERIAL: Mutex<()> = Mutex::new(());

/// Pretends to be pager: `whoami` answers for the "current" session, and
/// `whoami --session <id>` with that session's alias.
struct FakePager {
    current: RefCell<String>,
    aliases: HashMap<String, String>,
    sent: RefCell<Vec<(String, String)>>,
    /// Every `send` attempt's event id and kind, refused ones included.
    attempts: RefCell<Vec<(String, gaebu::model::NoticeKind)>>,
    /// How often the roster was read.
    roster_reads: Cell<u32>,
    identity_reads: Cell<u32>,
    /// What the roster says about each alias; `None` makes the read fail.
    roster: RefCell<Option<gaebu::pager::Hosts>>,
    /// Makes every `send` fail, as when the target is not live.
    refuse: Cell<bool>,
    /// Per `send`: whether the stored state already held a pending seat with
    /// the target as its alias.
    pending_at_send: RefCell<Vec<bool>>,
    /// What `pager export` prints; `None` makes the read fail.
    mail: RefCell<Option<String>>,
}

impl FakePager {
    fn new(aliases: &[(&str, &str)]) -> Self {
        FakePager {
            current: RefCell::new(String::new()),
            aliases: aliases
                .iter()
                .map(|(s, a)| (s.to_string(), a.to_string()))
                .collect(),
            sent: RefCell::new(Vec::new()),
            attempts: RefCell::new(Vec::new()),
            roster_reads: Cell::new(0),
            identity_reads: Cell::new(0),
            roster: RefCell::new(Some(gaebu::pager::Hosts::all(HostStatus::Live))),
            refuse: Cell::new(false),
            pending_at_send: RefCell::new(Vec::new()),
            mail: RefCell::new(Some(String::new())),
        }
    }
    fn as_session(&self, s: &str) {
        *self.current.borrow_mut() = s.to_string();
    }
    /// Stores a mail that meolli wrote for `session` and returns its number.
    fn discord_brings(&self, session: &str, body: &str) -> u64 {
        self.deliver(json!({"origin":"human","src_peer":"discord",
            "recipient_session":session,"body":body}))
    }
    fn deliver(&self, mut row: Value) -> u64 {
        // Two mails, or a mail and a prompt, never share a millisecond.
        std::thread::sleep(std::time::Duration::from_millis(3));
        let mut mail = self.mail.borrow_mut();
        let mail = mail.as_mut().unwrap();
        let id = mail.lines().count() as u64 + 1;
        row["id"] = json!(id);
        if row.get("created_at").is_none() {
            row["created_at"] = json!(mail::utc_now());
        }
        mail.push_str(&format!("{row}\n"));
        std::thread::sleep(std::time::Duration::from_millis(3));
        id
    }
}

impl Pager for FakePager {
    fn whoami(&self, session: Option<&str>) -> Result<WhoAmI> {
        self.identity_reads.set(self.identity_reads.get() + 1);
        let id = session
            .map(str::to_string)
            .unwrap_or_else(|| self.current.borrow().clone());
        Ok(WhoAmI {
            alias: self.aliases.get(&id).cloned(),
            session_id: id,
            via: "native".into(),
            tool: Some("codex".into()),
        })
    }
    fn hosts(&self) -> Result<gaebu::pager::Hosts> {
        self.roster_reads.set(self.roster_reads.get() + 1);
        self.roster.borrow().clone().ok_or_else(|| {
            gaebu::error::Error::new(gaebu::Reason::PagerUnavailable, "roster unavailable")
        })
    }
    fn export(&self) -> Result<String> {
        self.mail.borrow().clone().ok_or_else(|| {
            gaebu::error::Error::new(gaebu::Reason::PagerUnavailable, "pager timeout")
        })
    }
    fn send(&self, message: &gaebu::pager::Message<'_>) -> Result<()> {
        let target = message.target;
        let body = message.body;
        self.attempts
            .borrow_mut()
            .push((message.event.to_string(), message.kind));
        if self.refuse.get() {
            return Err(gaebu::error::Error::new(
                gaebu::Reason::PagerUnavailable,
                "target not live",
            ));
        }
        let stored = std::env::var_os("GAEBU_HOME")
            .and_then(|home| Store::open(home).ok()?.read().ok())
            .is_some_and(|st| {
                st.members
                    .values()
                    .any(|m| m.binding.state == BindingState::Pending && m.binding.alias == target)
            });
        self.pending_at_send.borrow_mut().push(stored);
        self.sent
            .borrow_mut()
            .push((target.to_string(), body.to_string()));
        Ok(())
    }
}

fn home() -> tempdir::Dir {
    tempdir::Dir::new()
}

mod tempdir {
    pub struct Dir(pub std::path::PathBuf);
    impl Dir {
        pub fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "gaebu-e2e-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn gaebu(pager: &FakePager, args: &[&str]) -> i32 {
    let mut v: Vec<OsString> = vec!["gaebu".into()];
    v.extend(args.iter().map(OsString::from));
    gaebu::cli::run_with(v, pager)
}

fn user_says(store: &Store, session: &str, text: &str) {
    let norm = evidence::normalize(text);
    store
        .session(session)
        .append(
            gaebu::model::now_ms(),
            EventKind::UserPrompt,
            Some(evidence::sha256_hex(&norm)),
            Some(norm),
            None,
        )
        .unwrap();
}

fn peer_arrives(store: &Store, session: &str, text: &str) {
    let norm = evidence::normalize(text);
    store
        .session(session)
        .append(
            gaebu::model::now_ms(),
            EventKind::ExcludedPrompt,
            Some(evidence::sha256_hex(&norm)),
            Some(norm),
            Some("pager".into()),
        )
        .unwrap();
}

fn session_start(store: &Store, pager: &FakePager, session: &str) {
    let input = format!(
        r#"{{"session_id":"{session}","hook_event_name":"SessionStart","source":"startup"}}"#
    );
    let mut stdin = input.as_bytes();
    let mut out = Vec::new();
    gaebu::hook::run(Tool::Codex, &mut stdin, &mut out, store, pager);
}

/// A prompt reaching `session`, as its `UserPromptSubmit` hook sees it.
fn prompt_arrives(store: &Store, pager: &FakePager, session: &str, text: &str) {
    let input = serde_json::json!({
        "session_id": session,
        "hook_event_name": "UserPromptSubmit",
        "prompt": text,
    })
    .to_string();
    let mut stdin = input.as_bytes();
    let mut out = Vec::new();
    gaebu::hook::run(Tool::Claude, &mut stdin, &mut out, store, pager);
}

fn setup() -> (std::sync::MutexGuard<'static, ()>, tempdir::Dir, Store) {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = home();
    // SAFETY: tests in this file hold SERIAL while touching the environment.
    unsafe { std::env::set_var("GAEBU_HOME", &dir.0) };
    let store = Store::open(&dir.0).unwrap();
    (guard, dir, store)
}

#[test]
fn full_duty_read_survives_completion_and_cannot_cross_team_or_write_state() {
    use gaebu::model::now_ms;
    use gaebu::ops::{self, SeedSpec};
    let (_guard, _dir, store) = setup();
    let pager = FakePager::new(&[
        ("s-boss", "boss"),
        ("s-worker", "worker"),
        ("s-other", "other"),
    ]);
    for (name, boss, session, members) in [
        (
            "one",
            "boss",
            "s-boss",
            vec![("worker".into(), Some("s-worker".into()), Some(Tool::Codex))],
        ),
        ("two", "other", "s-other", vec![]),
    ] {
        store
            .transact(std::time::Duration::from_secs(5), |st| {
                ops::dev_seed(
                    st,
                    now_ms(),
                    &SeedSpec {
                        team: name.into(),
                        project: "fixture".into(),
                        commander_alias: boss.into(),
                        commander_session: Some(session.into()),
                        commander_tool: Some(Tool::Codex),
                        members,
                    },
                )
            })
            .unwrap();
    }
    pager.as_session("s-boss");
    assert_eq!(
        gaebu(
            &pager,
            &[
                "duty",
                "issue",
                "--to",
                "worker",
                "--outcome",
                "complete contract",
                "--scope",
                "src/**",
                "--done",
                "verified result"
            ]
        ),
        0
    );
    let duty = store.read().unwrap().duties.keys().next().unwrap().clone();
    pager.as_session("s-worker");
    assert_eq!(gaebu(&pager, &["duty", "accept", &duty]), 0);
    assert_eq!(
        gaebu(&pager, &["duty", "done", &duty, "--note", "evidence"]),
        0
    );
    let revision = store.read().unwrap().rev;
    assert_eq!(
        gaebu(
            &pager,
            &["--json", "duty", "show", &duty, "--session", "s-worker"]
        ),
        0
    );
    assert_eq!(
        gaebu(
            &pager,
            &["--json", "duty", "show", &duty, "--session", "s-other"]
        ),
        1
    );
    assert_eq!(store.read().unwrap().rev, revision);
}

const MANAGER_WORDS: &str =
    "gapu에게 가절월을 준다. nawi와 bepo를 속관으로 임명하고 그중 nawi를 황문시랑으로 명한다.";

fn form_with_pending_manager(store: &Store, pager: &FakePager) -> tempdir::Dir {
    pager.as_session("s-gapu");
    user_says(store, "s-gapu", MANAGER_WORDS);
    assert_eq!(appoint_gapu(pager), 0);
    let assign = [
        "assign",
        "nawi",
        "bepo",
        "--to",
        "gapu",
        "--evidence",
        MANAGER_WORDS,
    ];
    assert_eq!(gaebu(pager, &assign), 0);
    let project = home();
    let file = project.0.join("schedule.md");
    let name = [
        "schedule",
        "manager",
        "nawi",
        "--scope",
        "src/**",
        "--explicit",
        "--evidence",
        MANAGER_WORDS,
    ];
    assert_ne!(gaebu(pager, &name), 0, "register the Schedule first");
    assert_eq!(
        gaebu(pager, &["schedule", "init", file.to_str().unwrap()]),
        0
    );
    assert_eq!(gaebu(pager, &name), 0);
    project
}

#[test]
fn pending_manager_cannot_receive_a_duty_by_alias() {
    let (_guard, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi"), ("s-bepo", "bepo")]);
    let _project = form_with_pending_manager(&store, &pager);
    let issue = |alias| {
        gaebu(
            &pager,
            &[
                "duty",
                "issue",
                "--to",
                alias,
                "--outcome",
                "deliver",
                "--scope",
                "src/**",
                "--done",
                "verified",
            ],
        )
    };
    assert_ne!(issue("nawi"), 0);
    assert!(store.read().unwrap().duties.is_empty());
    assert_eq!(issue("bepo"), 0);
}

#[test]
fn pending_manager_binds_on_first_hook_after_another_prompt() {
    let (_guard, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi"), ("s-bepo", "bepo")]);
    let _project = form_with_pending_manager(&store, &pager);
    let schedule = || {
        let st = store.read().unwrap();
        let commander = gaebu::authz::member_for_session(&st, "s-gapu").unwrap();
        let mut card =
            gaebu::card::build(&st, &commander.id, gaebu::model::now_ms(), None).unwrap();
        gaebu::card::enrich(&store, &st, &mut card);
        card.schedule.unwrap()
    };
    let before = schedule();
    assert_eq!(before["mode"], "combined");
    assert_eq!(before["manager"]["state"], "pending");
    assert_eq!(before["manager"]["evidence"], "explicit");
    let pending = store.read().unwrap();
    let seat = gaebu::authz::seat_for_alias(&pending, "nawi").unwrap();
    assert_eq!(seat.title, gaebu::titles::LIAISON);
    assert_eq!(before["manager"]["member"], seat.id);
    let add = ["schedule", "add", "--title", "first", "--scope", "src/**"];
    pager.as_session("s-nawi");
    assert_ne!(gaebu(&pager, &add), 0);
    pager.as_session("s-gapu");
    user_says(&store, "s-gapu", "Start with the library.");
    let replay = [
        "schedule",
        "manager",
        "commander",
        "--evidence",
        MANAGER_WORDS,
    ];
    assert_ne!(gaebu(&pager, &replay), 0);
    assert_eq!(gaebu(&pager, &add), 0);
    pager.as_session("s-nawi");
    session_start(&store, &pager, "s-nawi");
    let after = schedule();
    assert_eq!(after["mode"], "separate");
    assert_eq!(after["manager"]["alias"], "nawi");
    assert_eq!(after["manager"]["state"], "bound");
    let st = store.read().unwrap();
    let seat = gaebu::authz::member_for_session(&st, "s-nawi").unwrap();
    assert_eq!(seat.title, gaebu::titles::LIAISON);
    assert_eq!(gaebu(&pager, &add), 0);
    let outside = [
        "schedule", "add", "--title", "outside", "--scope", "docs/**",
    ];
    assert_ne!(gaebu(&pager, &outside), 0);
    pager.as_session("s-gapu");
    assert_ne!(gaebu(&pager, &add), 0);
}

#[test]
fn pending_manager_cannot_take_over_after_removal_or_replacement() {
    for next in ["commander", "bepo"] {
        let (_guard, _dir, store) = setup();
        let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi"), ("s-bepo", "bepo")]);
        let _project = form_with_pending_manager(&store, &pager);
        let words = format!("let {next} manage instead");
        user_says(&store, "s-gapu", &words);
        let replace = [
            "schedule",
            "manager",
            next,
            "--scope",
            "src/**",
            "--evidence",
            &words,
        ];
        assert_eq!(gaebu(&pager, &replace), 0);
        let add = ["schedule", "add", "--title", "next", "--scope", "src/**"];
        pager.as_session("s-nawi");
        session_start(&store, &pager, "s-nawi");
        let st = store.read().unwrap();
        let seat = gaebu::authz::member_for_session(&st, "s-nawi").unwrap();
        assert_ne!(seat.title, gaebu::titles::LIAISON);
        assert_ne!(gaebu(&pager, &add), 0);
        if next == "bepo" {
            pager.as_session("s-bepo");
            session_start(&store, &pager, "s-bepo");
        } else {
            pager.as_session("s-gapu");
        }
        assert_eq!(gaebu(&pager, &add), 0);
    }
}

#[test]
fn pending_manager_follows_the_seat_across_two_rebinds() {
    let (_guard, _dir, store) = setup();
    let pager = FakePager::new(&[
        ("s-gapu", "gapu"),
        ("s-nawi", "nawi"),
        ("s-bepo", "bepo"),
        ("s-dori", "dori"),
        ("s-maru", "maru"),
    ]);
    let _project = form_with_pending_manager(&store, &pager);
    pager.as_session("s-nawi");
    session_start(&store, &pager, "s-nawi");
    let initial = store.read().unwrap();
    let seat = gaebu::authz::member_for_session(&initial, "s-nawi").unwrap();
    let add = ["schedule", "add", "--title", "next", "--scope", "src/**"];
    assert_eq!(gaebu(&pager, &add), 0);
    pager.as_session("s-gapu");
    for (from, to) in [("nawi", "dori"), ("dori", "maru")] {
        std::thread::sleep(std::time::Duration::from_millis(5));
        let words = format!("rebind {from} to {to}");
        user_says(&store, "s-gapu", &words);
        assert_eq!(
            gaebu(
                &pager,
                &["rebind", from, "--alias", to, "--evidence", &words]
            ),
            0
        );
        let st = store.read().unwrap();
        let view = gaebu::schedule_view::view(&store, &st, &seat.team).unwrap();
        assert_eq!(view["manager"]["member"], seat.id);
        assert_eq!(view["manager"]["alias"], to);
        assert_eq!(view["manager"]["state"], "pending");
        assert_eq!(gaebu(&pager, &add), 0);
    }
    pager.as_session("s-dori");
    session_start(&store, &pager, "s-dori");
    assert_ne!(gaebu(&pager, &add), 0);
    pager.as_session("s-maru");
    session_start(&store, &pager, "s-maru");
    let st = store.read().unwrap();
    let final_seat = gaebu::authz::member_for_session(&st, "s-maru").unwrap();
    assert_eq!(final_seat.id, seat.id);
    assert_eq!(final_seat.title, gaebu::titles::LIAISON);
    assert_eq!(gaebu(&pager, &add), 0);
    pager.as_session("s-gapu");
    assert_ne!(gaebu(&pager, &add), 0);
}

#[test]
fn cancelling_the_pending_managers_unit_clears_the_reservation() {
    let (_guard, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi"), ("s-bepo", "bepo")]);
    let _project = form_with_pending_manager(&store, &pager);
    assert_eq!(gaebu(&pager, &["bu", "open", "--head", "nawi"]), 0);
    let st = store.read().unwrap();
    let seat = gaebu::authz::seat_for_alias(&st, "nawi").unwrap();
    let view = || gaebu::schedule_view::view(&store, &store.read().unwrap(), &seat.team).unwrap();
    assert_eq!(view()["manager"]["state"], "pending");
    assert_eq!(gaebu(&pager, &["bu", "cancel", &seat.bu]), 0);
    assert_eq!(view()["manager"]["mode"], "commander");
}

#[test]
fn ending_the_pending_manager_seat_clears_the_reservation() {
    for args in [
        &["dismiss", "nawi", "--evidence", "dismiss nawi"][..],
        &["cancel-team", "gaebu", "--evidence", "cancel gaebu"],
    ] {
        let (_guard, _dir, store) = setup();
        let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi"), ("s-bepo", "bepo")]);
        let _project = form_with_pending_manager(&store, &pager);
        // A dismissal or cancellation needs a later timestamp than assignment.
        std::thread::sleep(std::time::Duration::from_millis(5));
        user_says(&store, "s-gapu", args.last().unwrap());
        assert_eq!(gaebu(&pager, args), 0);
        let st = store.read().unwrap();
        let team = st.teams.keys().next().unwrap();
        assert_eq!(
            gaebu::schedule_view::view(&store, &st, team).unwrap()["manager"]["mode"],
            "commander"
        );
    }
}

#[test]
fn delegated_schedule_nested_team_hold_and_review_work_through_cli() {
    use gaebu::model::now_ms;
    use gaebu::ops::{self, SeedSpec};
    let (_guard, _dir, store) = setup();
    let pager = FakePager::new(&[
        ("boss-session", "boss"),
        ("master-session", "master"),
        ("worker-session", "worker"),
        ("manager-session", "manager"),
    ]);
    store
        .transact(std::time::Duration::from_secs(5), |st| {
            ops::dev_seed(
                st,
                now_ms(),
                &SeedSpec {
                    team: "nested-flow".into(),
                    project: "fixture".into(),
                    commander_alias: "boss".into(),
                    commander_session: Some("boss-session".into()),
                    commander_tool: Some(Tool::Codex),
                    members: ["master", "worker", "manager"]
                        .into_iter()
                        .map(|alias| {
                            (
                                alias.into(),
                                Some(format!("{alias}-session")),
                                Some(Tool::Codex),
                            )
                        })
                        .collect(),
                },
            )
        })
        .unwrap();
    pager.as_session("boss-session");
    assert_eq!(
        gaebu(
            &pager,
            &[
                "bu",
                "form",
                "--head",
                "master",
                "--members",
                "worker",
                "--verbs",
                "assign,amend,cancel,reassign,open",
                "--scope",
                "src/**"
            ]
        ),
        0
    );
    let st = store.read().unwrap();
    let master = st
        .members
        .values()
        .find(|m| m.binding.alias == "master")
        .unwrap()
        .clone();
    let project_dir = home();
    let project = project_dir.0.join("schedule.md");
    assert_eq!(
        gaebu(&pager, &["schedule", "init", project.to_str().unwrap()]),
        0
    );
    // Seating a manager is the human's directive: it needs their words.
    assert_ne!(
        gaebu(
            &pager,
            &["schedule", "manager", "manager", "--scope", "src/**"]
        ),
        0
    );
    let words = "manager가 일정을 맡는다";
    user_says(&store, "boss-session", words);
    assert_eq!(
        gaebu(
            &pager,
            &[
                "schedule",
                "manager",
                "manager",
                "--scope",
                "src/**",
                "--evidence",
                words,
            ]
        ),
        0
    );
    pager.as_session("manager-session");
    assert_eq!(
        gaebu(
            &pager,
            &[
                "schedule",
                "add",
                "--title",
                "reviewed work",
                "--scope",
                "src/**",
                "--owner-bu",
                &master.bu
            ]
        ),
        0
    );
    let st = store.read().unwrap();
    let joined = gaebu::schedule_view::view(&store, &st, &master.team).unwrap();
    let item = joined["items"][0]["id"].as_str().unwrap().to_owned();
    let spec = serde_json::json!({"intent":"full CLI flow","outcome":"verified work","scope":["src/**"],"decision_rights":"implementation","escalate_on":[],"done_criteria":"review evidence"}).to_string();
    assert_eq!(
        gaebu(
            &pager,
            &[
                "schedule", "dispatch", &item, "--key", "default", "--to", "worker", "--spec",
                &spec
            ]
        ),
        1,
        "a sibling manager cannot command the task master's worker"
    );
    pager.as_session("master-session");
    let by_position = r#"["i","o",["src/**"],"r",[],"d",null,null,null]"#;
    assert_eq!(
        gaebu(
            &pager,
            &[
                "schedule",
                "dispatch",
                &item,
                "--key",
                "default",
                "--to",
                "worker",
                "--spec",
                by_position
            ]
        ),
        1,
        "a brief is an object with named fields"
    );
    // A brief someone else wrote to a file goes out as it is, with one addition.
    let file = project_dir.0.join("brief.json");
    std::fs::write(&file, &spec).unwrap();
    let from_file = format!("@{}", file.display());
    let missing = format!("@{}", project_dir.0.join("none.json").display());
    let dispatch = |spec: &str| {
        let add = "Start from review.md.";
        gaebu(
            &pager,
            &[
                "schedule", "dispatch", &item, "--key", "default", "--to", "worker", "--spec",
                spec, "--add", add,
            ],
        )
    };
    assert_eq!(dispatch(&missing), 1);
    assert_eq!(dispatch(&from_file), 0);
    let mut brief: serde_json::Value = serde_json::from_str(&spec).unwrap();
    brief.as_object_mut().unwrap().remove("scope");
    brief["intent"] = "full CLI flow\n\nStart from review.md.".into();
    let short = brief.to_string();
    assert_eq!(
        gaebu(
            &pager,
            &[
                "schedule", "dispatch", &item, "--to", "worker", "--spec", &short, "--add", "  "
            ]
        ),
        0,
        "a blank addition leaves the brief as it is"
    );
    assert_eq!(store.read().unwrap().duties.len(), 1);
    let duty = store.read().unwrap().duties.keys().next().unwrap().clone();
    pager.as_session("boss-session");
    user_says(&store, "boss-session", "이 과업 잠깐 멈춰");
    assert_eq!(
        gaebu(
            &pager,
            &[
                "schedule",
                "hold",
                &item,
                "--until",
                "검토 후",
                "--evidence",
                "이 과업 잠깐 멈춰"
            ]
        ),
        0
    );
    pager.as_session("worker-session");
    assert_eq!(gaebu(&pager, &["duty", "accept", &duty]), 1);
    assert_eq!(
        store.read().unwrap().duties[&duty].status,
        DutyStatus::Proposed
    );
    pager.as_session("boss-session");
    user_says(&store, "boss-session", "이 과업 재개해");
    assert_eq!(
        gaebu(
            &pager,
            &["schedule", "release", &item, "--evidence", "이 과업 재개해"]
        ),
        0
    );
    pager.as_session("worker-session");
    assert_eq!(gaebu(&pager, &["duty", "accept", &duty]), 0);
    assert_eq!(
        gaebu(&pager, &["duty", "done", &duty, "--note", "tested result"]),
        0
    );
    let st = store.read().unwrap();
    let joined = gaebu::schedule_view::view(&store, &st, &master.team).unwrap();
    assert_eq!(joined["items"][0]["stage"], "review");
    pager.as_session("manager-session");
    assert_eq!(
        gaebu(
            &pager,
            &["schedule", "complete", &item, "--evidence", "review"]
        ),
        1
    );
    pager.as_session("master-session");
    assert_eq!(
        gaebu(
            &pager,
            &[
                "schedule",
                "complete",
                &item,
                "--evidence",
                "tests and integration reviewed"
            ]
        ),
        0
    );
    let st = store.read().unwrap();
    assert_eq!(
        gaebu::schedule_view::view(&store, &st, &master.team).unwrap()["items"],
        serde_json::json!([])
    );
    // A reader that asks for it sees what was finished, by whom.
    let finished = |since| {
        let mut view = gaebu::board::board(&st, now_ms(), None, &|sid| store.last_seen(sid));
        gaebu::board::enrich(&store, &st, &mut view, since);
        view.teams[0].schedule.as_ref().unwrap()["finished"].clone()
    };
    assert_eq!(finished(None), serde_json::Value::Null);
    let rows = finished(Some(0));
    assert_eq!(rows.as_array().unwrap().len(), 1, "{rows}");
    assert_eq!(rows[0]["id"], item.as_str());
    assert_eq!(rows[0]["title"], "reviewed work");
    assert_eq!(rows[0]["workers"], serde_json::json!(["worker"]));
    let at = rows[0]["at"].as_u64().unwrap();
    assert_eq!(finished(Some(at)).as_array().unwrap().len(), 1);
    assert_eq!(finished(Some(at + 1)), serde_json::json!([]));
    let mut card = gaebu::card::build(&st, &master.id, now_ms(), Some(now_ms())).unwrap();
    gaebu::card::enrich(&store, &st, &mut card);
    assert_eq!(
        card.schedule.as_ref().unwrap()["viewer"]["runtime_id"],
        st.runtime_id
    );
    assert!(gaebu::card::render(&card).lines().count() <= 12);
}

#[test]
fn natural_language_appointment_to_delegation() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);

    // The user, in gapu's session.
    user_says(
        &store,
        "s-gapu",
        "너한테 가절월 줄게. nawi를 속관으로 주마.",
    );
    pager.as_session("s-gapu");
    assert_eq!(
        gaebu(
            &pager,
            &[
                "appoint",
                "gapu",
                "--team",
                "gaebu",
                "--evidence",
                "너한테 가절월 줄게"
            ]
        ),
        0
    );
    assert_eq!(
        gaebu(
            &pager,
            &[
                "assign",
                "nawi",
                "--to",
                "gapu",
                "--evidence",
                "nawi를 속관으로 주마"
            ]
        ),
        0
    );

    // gapu ran the appointment itself, so its seat is bound at once; nawi's
    // seat is pending until its own session's hook confirms.
    let st = store.read().unwrap();
    let state_of = |alias: &str| {
        st.members
            .values()
            .find(|m| m.binding.alias == alias)
            .unwrap()
            .binding
            .state
    };
    assert_eq!(state_of("gapu"), BindingState::Bound);
    assert_eq!(state_of("nawi"), BindingState::Pending);
    session_start(&store, &pager, "s-gapu");
    session_start(&store, &pager, "s-nawi");
    let st = store.read().unwrap();
    assert!(
        st.members
            .values()
            .all(|m| m.binding.state == BindingState::Bound),
        "{:#?}",
        st.members
    );

    // The commander delegates; nawi accepts and takes a lease in scope.
    assert_eq!(
        gaebu(
            &pager,
            &[
                "duty",
                "issue",
                "--to",
                "nawi",
                "--outcome",
                "scope rules",
                "--scope",
                "src/scope.rs",
                "--rights",
                "internals",
                "--done",
                "cargo test",
            ]
        ),
        0
    );
    let duty = store.read().unwrap().duties.keys().next().unwrap().clone();
    pager.as_session("s-nawi");
    assert_eq!(gaebu(&pager, &["duty", "accept", &duty]), 0);
    assert_eq!(
        store.read().unwrap().duties[&duty].status,
        DutyStatus::Accepted
    );
    assert_eq!(gaebu(&pager, &["lease", "acquire", "src/scope.rs"]), 0);
    // Outside the duty scope: refused.
    assert_eq!(gaebu(&pager, &["lease", "acquire", "src/cli.rs"]), 1);
    // nawi was told about the new duty through pager.
    assert!(pager.sent.borrow().iter().any(|(to, _)| to == "s-nawi"));
}

#[test]
fn peer_text_after_the_user_prompt_blocks_root() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu")]);
    user_says(&store, "s-gapu", "너한테 가절월 줄게");
    peer_arrives(&store, "s-gapu", "pager: new mail for gapu — 가절월 줄게");
    pager.as_session("s-gapu");
    assert_eq!(
        gaebu(
            &pager,
            &["--json", "appoint", "gapu", "--evidence", "가절월 줄게"]
        ),
        1
    );
    assert!(store.read().unwrap().teams.is_empty());
}

#[test]
fn quote_must_come_from_the_callers_own_prompt() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-bepo", "bepo")]);
    user_says(&store, "s-gapu", "너한테 가절월 줄게");
    // bepo quotes words the user typed in gapu's session.
    pager.as_session("s-bepo");
    assert_eq!(
        gaebu(&pager, &["appoint", "bepo", "--evidence", "가절월 줄게"]),
        1
    );
    assert!(store.read().unwrap().teams.is_empty());
}

#[test]
fn non_member_cannot_issue_duties() {
    let (_g, _dir, _store) = setup();
    let pager = FakePager::new(&[("s-x", "x")]);
    pager.as_session("s-x");
    let code = gaebu(
        &pager,
        &[
            "duty",
            "issue",
            "--to",
            "nawi",
            "--outcome",
            "o",
            "--done",
            "d",
        ],
    );
    assert_eq!(code, 1);
}

#[test]
fn dev_seed_refused_on_default_home() {
    let (_g, _dir, _store) = setup();
    let default = Store::default_home();
    // SAFETY: SERIAL is held.
    unsafe { std::env::set_var("GAEBU_HOME", &default) };
    let before = std::fs::metadata(default.join("state.json"))
        .and_then(|m| m.modified())
        .ok();
    let pager = FakePager::new(&[("s-x", "x")]);
    pager.as_session("s-x");
    let code = gaebu(
        &pager,
        &["dev", "seed", "--team", "t", "--commander", "x:s-x:codex"],
    );
    let after = std::fs::metadata(default.join("state.json"))
        .and_then(|m| m.modified())
        .ok();
    assert_eq!(code, 1);
    assert_eq!(before, after, "the default store must not be written");
}

#[test]
fn claimed_notice_is_retried_after_a_stale_claim_and_not_lost() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[]);
    let now = gaebu::model::now_ms();
    store
        .transact(gaebu::store::CLI_DEADLINE, |st| {
            for (id, claimed) in [("n-fresh", Some(now)), ("n-stale", Some(now - 120_000))] {
                st.outbox.push(gaebu::model::Notice {
                    id: id.into(),
                    to_member: "m-x".into(),
                    target: format!("s-{id}"),
                    body: "b".into(),
                    text: "b".into(),
                    created_at: now,
                    attempts: 0,
                    claimed_at: claimed,
                    kind: Default::default(),
                });
            }
            Ok(())
        })
        .unwrap();
    gaebu::outbox::flush(&store, &pager);
    let sent: Vec<String> = pager
        .sent
        .borrow()
        .iter()
        .map(|(to, _)| to.clone())
        .collect();
    // A live claim (another flush is sending it) is left alone; a stale one
    // (its sender died before confirming) is sent again.
    assert_eq!(sent, vec!["s-n-stale".to_string()]);
    let left: Vec<String> = store
        .read()
        .unwrap()
        .outbox
        .iter()
        .map(|n| n.id.clone())
        .collect();
    assert_eq!(left, vec!["n-fresh".to_string()]);
}

/// gapu is appointed and nawi assigned from gapu's session; nawi stays idle.
fn appoint_gapu_then_assign_nawi(store: &Store, pager: &FakePager, between: impl FnOnce()) {
    user_says(store, "s-gapu", "너한테 가절월 줄게. nawi를 속관으로 주마.");
    pager.as_session("s-gapu");
    let appoint = [
        "appoint",
        "gapu",
        "--team",
        "gaebu",
        "--evidence",
        "너한테 가절월 줄게",
    ];
    assert_eq!(gaebu(pager, &appoint), 0);
    between();
    let assign = [
        "assign",
        "nawi",
        "--to",
        "gapu",
        "--evidence",
        "nawi를 속관으로 주마",
    ];
    assert_eq!(gaebu(pager, &assign), 0);
}

#[test]
fn assign_pages_pending_alias_then_poke_binds() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);
    appoint_gapu_then_assign_nawi(&store, &pager, || {
        // Another team's seat is pending, so nawi's hook has a check to run.
        user_says(&store, "s-user", "dori에게 가절월을 준다");
        pager.as_session("s-user");
        let other = [
            "appoint",
            "dori",
            "--team",
            "other",
            "--evidence",
            "dori에게 가절월을 준다",
        ];
        assert_eq!(gaebu(&pager, &other), 0);
        pager.as_session("s-gapu");
        // nawi's session checked for a pending seat before it had one; the
        // stamp from that check must not hide the seat assigned afterwards.
        prompt_arrives(&store, &pager, "s-nawi", "unrelated work");
        assert!(
            store
                .session("s-nawi")
                .sighting()
                .unwrap()
                .pending_checked_rev
                .is_some()
        );
    });
    let nawi = |store: &Store| {
        let st = store.read().unwrap();
        st.members
            .values()
            .find(|m| m.binding.alias == "nawi")
            .unwrap()
            .binding
            .clone()
    };
    assert_eq!(nawi(&store).state, BindingState::Pending);

    // The page left through pager at the alias, after the seat was stored.
    let at = pager
        .sent
        .borrow()
        .iter()
        .position(|(to, _)| to == "nawi")
        .expect("the pending seat is paged at its alias");
    assert!(pager.sent.borrow()[at].1.contains("(nawi) assigned"));
    assert!(pager.pending_at_send.borrow()[at]);
    assert!(store.read().unwrap().outbox.is_empty());

    // pager delivers it as a poke prompt; that prompt's hook binds the seat.
    prompt_arrives(
        &store,
        &pager,
        "s-nawi",
        "pager: new mail for nawi from gapu (claude session). [pager-poke]",
    );
    let bound = nawi(&store);
    assert_eq!(bound.state, BindingState::Bound);
    assert_eq!(bound.session_id.as_deref(), Some("s-nawi"));

    // The poke is not the user's word: it cannot carry a root directive.
    let last = store.session("s-nawi").events().unwrap().pop().unwrap();
    assert_eq!(last.kind, EventKind::ExcludedPrompt);
    pager.as_session("s-nawi");
    assert_eq!(
        gaebu(
            &pager,
            &["appoint", "nawi", "--evidence", "new mail for nawi"]
        ),
        1
    );
}

#[test]
fn undelivered_seat_notice_is_recorded() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu")]);
    // nawi is not live: every send to it fails until the notice is given up.
    appoint_gapu_then_assign_nawi(&store, &pager, || pager.refuse.set(true));
    let st = store.read().unwrap();
    let nawi = st
        .members
        .values()
        .find(|m| m.binding.alias == "nawi")
        .unwrap()
        .clone();
    assert_eq!(st.outbox.len(), 1);
    assert_eq!(st.outbox[0].target, "nawi");
    assert_eq!(st.outbox[0].attempts, 1);
    for _ in 0..9 {
        gaebu::outbox::flush(&store, &pager);
    }
    let st = store.read().unwrap();
    assert!(st.outbox.is_empty());
    let note = st
        .records
        .iter()
        .find(|r| r.text.starts_with("undelivered notice after 10 attempts"))
        .expect("the given-up page leaves a team record");
    assert_eq!(note.author, nawi.id);
    assert_eq!(note.team, nawi.team);
    assert!(note.text.contains("(nawi) assigned"), "{}", note.text);
    assert_eq!(nawi.binding.state, BindingState::Pending);
}

// ----- holds and strength -----

/// gapu commands, nawi accepted one duty. Returns the duty id.
fn team_with_duty(store: &Store, pager: &FakePager) -> String {
    user_says(store, "s-gapu", "너한테 가절월 줄게. nawi를 속관으로 주마.");
    pager.as_session("s-gapu");
    assert_eq!(
        gaebu(
            pager,
            &[
                "appoint",
                "gapu",
                "--team",
                "gaebu",
                "--evidence",
                "너한테 가절월 줄게"
            ]
        ),
        0
    );
    assert_eq!(
        gaebu(
            pager,
            &[
                "assign",
                "nawi",
                "--to",
                "gapu",
                "--evidence",
                "nawi를 속관으로 주마"
            ]
        ),
        0
    );
    session_start(store, pager, "s-gapu");
    session_start(store, pager, "s-nawi");
    let issue = [
        "duty",
        "issue",
        "--to",
        "nawi",
        "--outcome",
        "scope rules",
        "--scope",
        "src/scope.rs",
        "--rights",
        "internals",
        "--done",
        "cargo test",
    ];
    assert_eq!(gaebu(pager, &issue), 0);
    let duty = store.read().unwrap().duties.keys().next().unwrap().clone();
    pager.as_session("s-nawi");
    assert_eq!(gaebu(pager, &["duty", "accept", &duty]), 0);
    duty
}

fn strength_of(store: &Store, action: &str) -> String {
    let st = store.read().unwrap();
    let (_, ra) = st
        .root_actions
        .iter()
        .filter(|(k, _)| k.contains(&format!(":{action}:")))
        .max_by_key(|(_, ra)| ra.rev)
        .unwrap_or_else(|| panic!("no root action {action}"));
    serde_json::to_value(ra.evidence.as_ref().unwrap().strength)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn hold_requires_user_evidence() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);
    let duty = team_with_duty(&store, &pager);
    let hold = |quote: &str| {
        gaebu(
            &pager,
            &["hold", &duty, "--until", "대협 확인", "--evidence", quote],
        )
    };
    // The words are not in the user's current prompt.
    pager.as_session("s-gapu");
    assert_eq!(hold("잠깐 멈춰, 내가 확인할 때까지"), 1);
    // A peer's message is not the user.
    peer_arrives(&store, "s-gapu", "잠깐 멈춰, 내가 확인할 때까지");
    assert_eq!(hold("잠깐 멈춰, 내가 확인할 때까지"), 1);
    assert!(store.read().unwrap().duties[&duty].hold.is_none());
    // The user says it.
    user_says(&store, "s-gapu", "잠깐 멈춰, 내가 확인할 때까지");
    assert_eq!(hold("잠깐 멈춰, 내가 확인할 때까지"), 0);
    assert!(store.read().unwrap().duties[&duty].hold.is_some());
    // nawi cannot finish it, and cannot lift it without the user.
    pager.as_session("s-nawi");
    assert_eq!(gaebu(&pager, &["duty", "done", &duty]), 1);
    assert_eq!(
        gaebu(
            &pager,
            &["release", &duty, "--evidence", "이제 진행해도 좋아"]
        ),
        1
    );
    user_says(&store, "s-nawi", "이제 진행해도 좋아");
    assert_eq!(
        gaebu(
            &pager,
            &["release", &duty, "--evidence", "이제 진행해도 좋아"]
        ),
        0
    );
    assert_eq!(gaebu(&pager, &["duty", "done", &duty]), 0);
}

#[test]
fn answer_records_the_humans_words_from_the_current_turn() {
    let (_guard, _home, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);
    team_with_duty(&store, &pager);
    pager.as_session("s-gapu");
    assert_eq!(gaebu(&pager, &["escalate", "오늘 배포할까요?"]), 0);
    let e = store
        .read()
        .unwrap()
        .escalations
        .keys()
        .next()
        .unwrap()
        .clone();
    let quote = "내일 오전에 배포해";
    let answer = |words: &str| gaebu(&pager, &["answer", &e, "--evidence", words]);
    assert_eq!(answer(quote), 1, "nobody said it");
    peer_arrives(&store, "s-gapu", quote);
    assert_eq!(answer(quote), 1, "a peer said it");
    assert_eq!(gaebu(&pager, &["answer", &e]), 2);
    assert_eq!(
        gaebu(&pager, &["answer", &e, "yes", "--evidence", quote]),
        2
    );
    // A cut quote can say the opposite.
    user_says(
        &store,
        "s-gapu",
        "내일 오전에 배포해도 되는지 나중에\n다시 얘기하자",
    );
    assert_eq!(answer("내일 오전에 배포해"), 1);
    let long = format!("{quote} {}", "가".repeat(4_096));
    user_says(&store, "s-gapu", &long);
    assert_eq!(answer(&long), 1, "the log kept only a prefix");
    // Spacing does not decide the match, and the answer keeps the original.
    let said = "내일 오전에\n  배포해 src/a  b.rs만";
    user_says(&store, "s-gapu", said);
    assert_eq!(answer("내일 오전에 배포해 src/a b.rs만"), 0);
    let st = store.read().unwrap();
    assert_eq!(st.escalations[&e].answer.as_deref(), Some(said));
}

#[test]
fn explicit_words_later_confirm_an_inferred_appointment() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu")]);
    let title = || {
        let st = store.read().unwrap();
        let cmdr = st.teams.values().next().unwrap().commander.clone();
        gaebu::card::root_title(&st, &cmdr)
    };
    user_says(&store, "s-gapu", "너한테 가절월 줄게");
    pager.as_session("s-gapu");
    assert_eq!(
        gaebu(&pager, &["appoint", "gapu", "--evidence", "가절월 줄게"]),
        0
    );
    assert_eq!(title(), "가절월(추론)");
    // A later prompt; evidence must be newer than the appointment's.
    std::thread::sleep(std::time::Duration::from_millis(5));
    user_says(&store, "s-gapu", "gapu에게 가절월을 준 것 맞아");
    let confirm = [
        "appoint",
        "gapu",
        "--evidence",
        "gapu에게 가절월을 준 것 맞아",
    ];
    // Without --explicit it is the old refusal.
    assert_eq!(gaebu(&pager, &confirm), 1);
    assert_eq!(gaebu(&pager, &[&confirm[..], &["--explicit"]].concat()), 0);
    assert_eq!(title(), "가절월");
    let st = store.read().unwrap();
    assert_eq!(st.teams.len(), 1);
    assert!(
        st.records
            .iter()
            .any(|r| r.text.contains("was inferred: 가절월 줄게")),
        "the inferred quote stays in the team record"
    );
}

#[test]
fn root_ops_record_strength() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi"), ("s-bepo", "bepo")]);
    user_says(&store, "s-gapu", "gapu에게 가절월을 준다");
    pager.as_session("s-gapu");
    let root = |args: &[&str]| assert_eq!(gaebu(&pager, args), 0, "{args:?}");
    root(&[
        "appoint",
        "gapu",
        "--team",
        "t",
        "--evidence",
        "gapu에게 가절월을 준다",
        "--explicit",
    ]);
    let st = store.read().unwrap();
    let g = st.grants.values().find(|g| g.grantor.is_none()).unwrap();
    assert_eq!(
        g.evidence.as_ref().unwrap().strength,
        gaebu::model::Strength::Explicit
    );
    drop(st);
    assert_eq!(strength_of(&store, "appoint"), "explicit");
    user_says(&store, "s-gapu", "개부해라, nawi랑 bepo 데리고");
    root(&[
        "assign",
        "nawi",
        "bepo",
        "--to",
        "gapu",
        "--evidence",
        "개부해라, nawi랑 bepo",
    ]);
    assert_eq!(strength_of(&store, "assign"), "inferred");
    session_start(&store, &pager, "s-gapu");
    session_start(&store, &pager, "s-nawi");
    session_start(&store, &pager, "s-bepo");
    let issue = [
        "duty",
        "issue",
        "--to",
        "nawi",
        "--outcome",
        "o",
        "--scope",
        "src/**",
        "--rights",
        "r",
        "--done",
        "d",
    ];
    root(&issue);
    let st = store.read().unwrap();
    let duty = st.duties.keys().next().unwrap().clone();
    let nawi = st
        .members
        .values()
        .find(|m| m.binding.alias == "nawi")
        .unwrap()
        .id
        .clone();
    drop(st);
    user_says(&store, "s-gapu", "그 소임 잠깐 멈춰");
    root(&[
        "hold",
        &duty,
        "--until",
        "확인 후",
        "--evidence",
        "그 소임 잠깐 멈춰",
        "--explicit",
    ]);
    assert_eq!(strength_of(&store, "hold"), "explicit");
    assert_eq!(
        store.read().unwrap().duties[&duty]
            .hold
            .as_ref()
            .unwrap()
            .evidence
            .strength,
        gaebu::model::Strength::Explicit
    );
    user_says(&store, "s-gapu", "이제 됐어 계속해");
    root(&["release", &duty, "--evidence", "이제 됐어 계속해"]);
    assert_eq!(strength_of(&store, "release"), "inferred");
    user_says(&store, "s-gapu", "nawi 자리는 nuzu로 바꿔");
    root(&[
        "rebind",
        &nawi,
        "--alias",
        "nuzu",
        "--evidence",
        "nawi 자리는 nuzu로 바꿔",
        "--explicit",
    ]);
    assert_eq!(strength_of(&store, "rebind"), "explicit");
    user_says(&store, "s-gapu", "bepo는 이제 빠져도 돼");
    root(&["dismiss", "bepo", "--evidence", "bepo는 이제 빠져도 돼"]);
    assert_eq!(strength_of(&store, "dismiss"), "inferred");
    user_says(&store, "s-gapu", "팀 t 해산해");
    root(&[
        "cancel-team",
        "t",
        "--evidence",
        "팀 t 해산해",
        "--explicit",
    ]);
    assert_eq!(strength_of(&store, "cancel-team"), "explicit");
}

#[test]
fn source_from_other_session_refused() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);
    let duty = team_with_duty(&store, &pager);
    // The user's words were said in nawi's session, not the issuer's.
    user_says(&store, "s-nawi", "린터 규칙도 정리해 줘");
    pager.as_session("s-gapu");
    let issue = |quote: &str| {
        gaebu(
            &pager,
            &[
                "duty",
                "issue",
                "--to",
                "nawi",
                "--outcome",
                "lint rules",
                "--scope",
                "src/scope.rs",
                "--rights",
                "r",
                "--done",
                "d",
                "--source",
                quote,
            ],
        )
    };
    assert_eq!(issue("린터 규칙도 정리해 줘"), 1);
    // Through MCP the same quote is refused too.
    let call = |args: serde_json::Value| -> serde_json::Value {
        let input = format!(
            "{}\n",
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"duty_issue","arguments":args,"_meta":{"threadId":"s-gapu"}}})
        );
        let mut out = Vec::new();
        gaebu::mcp::serve(&mut std::io::Cursor::new(input), &mut out, &store, &pager).unwrap();
        serde_json::from_slice(&out).unwrap()
    };
    let spec = |quote: &str| {
        serde_json::json!({"assignee":"nawi","spec":{"intent":"i","outcome":"lint rules",
            "scope":["src/scope.rs"],"decision_rights":"r","escalate_on":[],"done_criteria":"d",
            "source_quote":quote}})
    };
    let reply = call(spec("린터 규칙도 정리해 줘"));
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let before = store.read().unwrap().duties.len();
    // Said in the issuer's own session: recorded with the duty.
    user_says(&store, "s-gapu", "린터 규칙도 정리해 줘");
    assert_eq!(issue("린터 규칙도 정리해 줘"), 0);
    let reply = call(spec("린터 규칙도 정리해"));
    assert_ne!(reply["result"]["isError"], true, "{reply}");
    let st = store.read().unwrap();
    assert_eq!(st.duties.len(), before + 2);
    let sourced: Vec<_> = st
        .duties
        .values()
        .filter_map(|d| d.source.as_ref())
        .collect();
    assert_eq!(sourced.len(), 2);
    assert!(sourced.iter().all(|s| s.session_id == "s-gapu"));
    // Amending without a source keeps the one recorded.
    let lint = st
        .duties
        .values()
        .find(|d| d.source.is_some() && d.id != duty)
        .unwrap()
        .clone();
    drop(st);
    let v = lint.version.to_string();
    let amend = [
        "duty",
        "amend",
        &lint.id,
        "--version",
        &v,
        "--outcome",
        "lint rules v2",
        "--scope",
        "src/scope.rs",
        "--done",
        "d",
    ];
    assert_eq!(gaebu(&pager, &amend), 0);
    assert_eq!(store.read().unwrap().duties[&lint.id].source, lint.source);
}

fn mcp_board(store: &Store, pager: &FakePager, thread: &str) -> gaebu::board::BoardView {
    let input = format!(
        "{}\n",
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call",
            "params":{"name":"board","arguments":{},"_meta":{"threadId":thread}}})
    );
    let mut out = Vec::new();
    gaebu::mcp::serve(&mut std::io::Cursor::new(input), &mut out, store, pager).unwrap();
    let reply: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_ne!(reply["result"]["isError"], true, "{reply}");
    serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

/// Stage of every duty in a board view.
fn board_stages(v: &gaebu::board::BoardView) -> Vec<(String, gaebu::stage::Stage)> {
    let mut out: Vec<_> = v
        .teams
        .iter()
        .flat_map(|t| &t.bus)
        .flat_map(|b| &b.members)
        .flat_map(|m| &m.duties)
        .map(|d| (d.id.clone(), d.stage))
        .collect();
    out.sort();
    out
}

#[test]
fn board_and_card_agree_on_stage() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);
    let held = team_with_duty(&store, &pager);
    pager.as_session("s-gapu");
    let issue = [
        "duty",
        "issue",
        "--to",
        "nawi",
        "--outcome",
        "o",
        "--scope",
        "src/scope.rs",
        "--rights",
        "r",
        "--done",
        "d",
    ];
    assert_eq!(gaebu(&pager, &issue), 0);
    assert_eq!(gaebu(&pager, &issue), 0);
    assert_eq!(gaebu(&pager, &issue), 0);
    let st = store.read().unwrap();
    let mut ids: Vec<_> = st.duties.keys().filter(|d| **d != held).cloned().collect();
    ids.sort();
    drop(st);
    user_says(&store, "s-gapu", "첫 소임은 멈춰 둬");
    assert_eq!(
        gaebu(
            &pager,
            &[
                "hold",
                &held,
                "--until",
                "확인 후",
                "--evidence",
                "첫 소임은 멈춰 둬"
            ]
        ),
        0
    );
    pager.as_session("s-nawi");
    assert_eq!(gaebu(&pager, &["duty", "accept", &ids[0]]), 0);
    assert_eq!(
        gaebu(&pager, &["escalate", "which file?", "--duty", &ids[0]]),
        0
    );
    assert_eq!(gaebu(&pager, &["duty", "accept", &ids[2]]), 0);
    for quiet in [false, true] {
        if quiet {
            // nawi's session goes quiet: accepted duties turn into 자리 빔.
            store
                .session("s-nawi")
                .update_sighting(|s| s.last_seen = Some(gaebu::model::now_ms() - 3 * 3_600_000))
                .unwrap();
        }
        let st = store.read().unwrap();
        let now = gaebu::model::now_ms();
        let nawi = st
            .members
            .values()
            .find(|m| m.binding.alias == "nawi")
            .unwrap();
        let card = gaebu::card::build(&st, &nawi.id, now, store.last_seen("s-nawi")).unwrap();
        let mut from_card: Vec<_> = card
            .duties
            .iter()
            .map(|d| (d.id.clone(), d.stage))
            .collect();
        from_card.sort();
        let cli = gaebu::board::board(&st, now, None, &|sid| store.last_seen(sid));
        let mcp = mcp_board(&store, &pager, "s-gapu");
        assert_eq!(board_stages(&cli), from_card, "quiet={quiet}");
        assert_eq!(board_stages(&mcp), from_card, "quiet={quiet}");
        use gaebu::stage::Stage;
        let worked = if quiet { Stage::Vacant } else { Stage::Working };
        assert!(
            from_card.contains(&(ids[2].clone(), worked)),
            "{from_card:?}"
        );
        assert!(from_card.contains(&(held.clone(), Stage::Held)));
        assert!(from_card.contains(&(ids[0].clone(), Stage::AwaitingAnswer)));
        assert!(from_card.contains(&(ids[1].clone(), Stage::AwaitingAcceptance)));
    }
}

#[test]
fn board_since_detects_quiet_transition() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);
    team_with_duty(&store, &pager);
    store
        .session("s-nawi")
        .update_sighting(|s| s.last_seen = Some(gaebu::model::now_ms()))
        .unwrap();
    let st = store.read().unwrap();
    let before = gaebu::board::board(&st, gaebu::model::now_ms(), None, &|sid| {
        store.last_seen(sid)
    });
    let again = gaebu::board::board(&st, gaebu::model::now_ms(), None, &|sid| {
        store.last_seen(sid)
    });
    assert_eq!(before.token, again.token, "nothing changed: same token");
    // A commit that changes nothing on the board keeps the token.
    store
        .transact(gaebu::store::CLI_DEADLINE, |st| {
            st.next_id += 1;
            Ok(())
        })
        .unwrap();
    let st = store.read().unwrap();
    let committed = gaebu::board::board(&st, gaebu::model::now_ms(), None, &|sid| {
        store.last_seen(sid)
    });
    assert_ne!(committed.rev, before.rev);
    assert_eq!(
        committed.token, before.token,
        "rev alone must not change the token"
    );
    let before = committed;
    // No commit at all, only time: nawi falls quiet.
    store
        .session("s-nawi")
        .update_sighting(|s| s.last_seen = Some(gaebu::model::now_ms() - 3 * 3_600_000))
        .unwrap();
    let st = store.read().unwrap();
    let after = gaebu::board::board(&st, gaebu::model::now_ms(), None, &|sid| {
        store.last_seen(sid)
    });
    assert_eq!(after.rev, before.rev);
    assert_ne!(
        after.token, before.token,
        "a quiet transition must not read as unchanged"
    );
    let stages = board_stages(&after);
    assert!(
        stages
            .iter()
            .all(|(_, s)| *s == gaebu::stage::Stage::Vacant),
        "{stages:?}"
    );
    // The CLI answers `unchanged` only for the current token.
    assert_eq!(
        gaebu(&pager, &["--json", "board", "--since", &before.token]),
        0
    );
    assert_eq!(
        gaebu(&pager, &["--json", "board", "--since", &after.token]),
        0
    );
}

#[test]
fn board_wait_returns_when_the_board_changes() {
    use std::time::{Duration, Instant};
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);
    let duty = team_with_duty(&store, &pager);
    let read = || {
        let st = store.read_view()?;
        let mut view = gaebu::board::board(&st, gaebu::model::now_ms(), None, &|_| None);
        gaebu::board::enrich(&store, &st, &mut view, None);
        Ok(view)
    };
    let before = read().unwrap();

    // Nothing happens: it gives up at the limit with the same board.
    let started = Instant::now();
    let same =
        gaebu::board::wait(&store, &before.token, Duration::from_millis(400), &read).unwrap();
    assert_eq!(same.token, before.token);
    assert!(started.elapsed() >= Duration::from_millis(400));

    // A commit that shows nothing does not end the wait; the next one does.
    let home = store.home().to_path_buf();
    let started = Instant::now();
    let writer = std::thread::spawn(move || {
        let store = Store::open(home).unwrap();
        for step in 0..2 {
            std::thread::sleep(Duration::from_millis(300));
            store
                .transact(gaebu::store::CLI_DEADLINE, |st| {
                    match step {
                        0 => st.next_id += 1,
                        _ => st.duties.get_mut(&duty).unwrap().status = DutyStatus::Declined,
                    }
                    Ok(())
                })
                .unwrap();
        }
    });
    let after = gaebu::board::wait(&store, &before.token, Duration::from_secs(20), &read).unwrap();
    writer.join().unwrap();
    assert_ne!(after.token, before.token);
    assert!(started.elapsed() >= Duration::from_millis(600));
    assert!(started.elapsed() < Duration::from_secs(5));

    // Already changed: it answers at once.
    let started = Instant::now();
    gaebu::board::wait(&store, &before.token, Duration::from_secs(20), &read).unwrap();
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn compose_heartbeat_marks_only_the_sighting() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[]);
    let beat = ["session", "heartbeat", "--session", "s-x", "--compose"];
    assert_eq!(gaebu(&pager, &beat), 0);
    let log = store.session("s-x");
    let seen = log.sighting().unwrap();
    assert!(seen.compose_heartbeat.is_some());
    assert!(seen.mod_heartbeat.is_none());
    // Evidence reads mod heartbeats from the event log; a compose stamp adds none.
    assert!(
        log.events()
            .unwrap()
            .iter()
            .all(|e| e.kind != EventKind::ModHeartbeat)
    );
}

fn binding_of(store: &Store, alias: &str) -> gaebu::model::Binding {
    let st = store.read().unwrap();
    st.members
        .values()
        .find(|m| m.status == gaebu::model::MemberStatus::Active && m.binding.alias == alias)
        .unwrap()
        .binding
        .clone()
}

fn appoint_gapu(pager: &FakePager) -> i32 {
    let appoint = [
        "appoint",
        "gapu",
        "--team",
        "gaebu",
        "--evidence",
        "gapu에게 가절월을 준다",
    ];
    gaebu(pager, &appoint)
}

fn assign_nawi(pager: &FakePager) -> i32 {
    let assign = [
        "assign",
        "nawi",
        "--to",
        "gapu",
        "--evidence",
        "nawi는 그 속관으로 둔다",
    ];
    gaebu(pager, &assign)
}

const FORMATION: &str = "gapu에게 가절월을 준다. nawi는 그 속관으로 둔다.";

#[test]
fn self_appoint_binds_in_same_turn() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu")]);
    user_says(&store, "s-gapu", FORMATION);
    pager.as_session("s-gapu");
    assert_eq!(appoint_gapu(&pager), 0);

    let seat = binding_of(&store, "gapu");
    assert_eq!(seat.state, BindingState::Bound);
    assert_eq!(seat.session_id.as_deref(), Some("s-gapu"));
    // No page waits for a seat that already has its session.
    assert!(store.read().unwrap().outbox.is_empty());
    assert!(pager.sent.borrow().iter().all(|(to, _)| to != "gapu"));
    // The same turn can act as the commander.
    assert_eq!(gaebu(&pager, &["me"]), 0);
}

#[test]
fn appoint_other_stays_pending() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu")]);
    user_says(&store, "s-user", FORMATION);
    pager.as_session("s-user");
    assert_eq!(appoint_gapu(&pager), 0);

    let seat = binding_of(&store, "gapu");
    assert_eq!(seat.state, BindingState::Pending);
    assert_eq!(seat.session_id, None);
    assert!(pager.sent.borrow().iter().any(|(to, _)| to == "gapu"));
}

#[test]
fn self_seat_assign_binds_the_assigning_session() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);
    user_says(&store, "s-nawi", FORMATION);
    pager.as_session("s-nawi");
    assert_eq!(appoint_gapu(&pager), 0);
    assert_eq!(assign_nawi(&pager), 0);

    let own = binding_of(&store, "nawi");
    assert_eq!(own.state, BindingState::Bound);
    assert_eq!(own.session_id.as_deref(), Some("s-nawi"));
    assert_eq!(binding_of(&store, "gapu").state, BindingState::Pending);
}

#[test]
fn self_seat_rebind_binds_the_new_session() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-new", "nuzu")]);
    user_says(&store, "s-gapu", FORMATION);
    pager.as_session("s-gapu");
    assert_eq!(appoint_gapu(&pager), 0);

    // Evidence for a rebind must be newer than the seat.
    std::thread::sleep(std::time::Duration::from_millis(2));
    user_says(&store, "s-new", "gapu 자리는 nuzu로 바꿔");
    pager.as_session("s-new");
    let rebind = [
        "rebind",
        "gapu",
        "--alias",
        "nuzu",
        "--evidence",
        "gapu 자리는 nuzu로 바꿔",
    ];
    assert_eq!(gaebu(&pager, &rebind), 0);

    let seat = binding_of(&store, "nuzu");
    assert_eq!(seat.state, BindingState::Bound);
    assert_eq!(seat.session_id.as_deref(), Some("s-new"));
}

#[test]
fn self_seat_appoint_rerun_binds_a_pending_seat() {
    let (_g, _dir, store) = setup();
    // pager has no alias for the session yet, so its own seat starts pending.
    let mut pager = FakePager::new(&[]);
    user_says(&store, "s-gapu", FORMATION);
    pager.as_session("s-gapu");
    assert_eq!(appoint_gapu(&pager), 0);
    assert_eq!(binding_of(&store, "gapu").state, BindingState::Pending);

    pager.aliases.insert("s-gapu".into(), "gapu".into());
    assert_eq!(appoint_gapu(&pager), 0);
    let seat = binding_of(&store, "gapu");
    assert_eq!(seat.state, BindingState::Bound);
    assert_eq!(seat.session_id.as_deref(), Some("s-gapu"));
    assert_eq!(store.read().unwrap().teams.len(), 1);
}

#[test]
fn self_seat_assign_rerun_binds_a_pending_seat() {
    let (_g, _dir, store) = setup();
    let mut pager = FakePager::new(&[]);
    user_says(&store, "s-nawi", FORMATION);
    pager.as_session("s-nawi");
    assert_eq!(appoint_gapu(&pager), 0);
    assert_eq!(assign_nawi(&pager), 0);
    assert_eq!(binding_of(&store, "nawi").state, BindingState::Pending);

    pager.aliases.insert("s-nawi".into(), "nawi".into());
    assert_eq!(assign_nawi(&pager), 0);
    let seat = binding_of(&store, "nawi");
    assert_eq!(seat.state, BindingState::Bound);
    assert_eq!(seat.session_id.as_deref(), Some("s-nawi"));
    assert_eq!(store.read().unwrap().members.len(), 2);
}

#[test]
fn self_appoint_refused_when_bound_elsewhere() {
    let (_g, _dir, store) = setup();
    let mut pager = FakePager::new(&[("s-gapu", "gapu")]);
    user_says(&store, "s-gapu", FORMATION);
    pager.as_session("s-gapu");
    assert_eq!(appoint_gapu(&pager), 0);
    let before = store.read().unwrap();

    // pager now knows the session by another name; it still holds gapu's seat.
    pager.aliases.insert("s-gapu".into(), "dori".into());
    user_says(&store, "s-gapu", "dori에게도 가절월을 준다");
    let second = [
        "appoint",
        "dori",
        "--team",
        "other",
        "--evidence",
        "dori에게도 가절월을 준다",
    ];
    assert_eq!(gaebu(&pager, &second), 1);

    let after = store.read().unwrap();
    assert_eq!(after.members, before.members);
    assert_eq!(after.teams, before.teams);
    assert_eq!(after.rev, before.rev);
}

#[test]
fn self_seat_assign_binds_beside_another_bound_seat() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);
    user_says(&store, "s-gapu", FORMATION);
    pager.as_session("s-gapu");
    assert_eq!(appoint_gapu(&pager), 0);

    // Another session's bound seat is no reason to refuse this one.
    user_says(&store, "s-nawi", FORMATION);
    pager.as_session("s-nawi");
    assert_eq!(assign_nawi(&pager), 0);
    let own = binding_of(&store, "nawi");
    assert_eq!(own.state, BindingState::Bound);
    assert_eq!(own.session_id.as_deref(), Some("s-nawi"));
}

#[test]
fn self_seat_rebind_of_own_bound_seat_binds_again() {
    let (_g, _dir, store) = setup();
    let mut pager = FakePager::new(&[("s-gapu", "gapu")]);
    user_says(&store, "s-gapu", FORMATION);
    pager.as_session("s-gapu");
    assert_eq!(appoint_gapu(&pager), 0);

    // The session is renamed in pager and the human re-points its seat.
    pager.aliases.insert("s-gapu".into(), "nuzu".into());
    std::thread::sleep(std::time::Duration::from_millis(2));
    user_says(&store, "s-gapu", "gapu 자리는 nuzu로 바꿔");
    let rebind = [
        "rebind",
        "gapu",
        "--alias",
        "nuzu",
        "--evidence",
        "gapu 자리는 nuzu로 바꿔",
    ];
    assert_eq!(gaebu(&pager, &rebind), 0);
    let seat = binding_of(&store, "nuzu");
    assert_eq!(seat.state, BindingState::Bound);
    assert_eq!(seat.session_id.as_deref(), Some("s-gapu"));
}

#[test]
fn self_seat_rebind_rerun_binds_a_pending_seat() {
    let (_g, _dir, store) = setup();
    let mut pager = FakePager::new(&[("s-gapu", "gapu")]);
    user_says(&store, "s-gapu", FORMATION);
    pager.as_session("s-gapu");
    assert_eq!(appoint_gapu(&pager), 0);

    // pager does not know the new session by the new name yet.
    std::thread::sleep(std::time::Duration::from_millis(2));
    user_says(&store, "s-new", "gapu 자리는 nuzu로 바꿔");
    pager.as_session("s-new");
    let rebind = [
        "rebind",
        "gapu",
        "--alias",
        "nuzu",
        "--evidence",
        "gapu 자리는 nuzu로 바꿔",
    ];
    assert_eq!(gaebu(&pager, &rebind), 0);
    let seat = binding_of(&store, "nuzu");
    assert_eq!(seat.state, BindingState::Pending);

    pager.aliases.insert("s-new".into(), "nuzu".into());
    // The seat is addressed by id: its old alias no longer resolves.
    let id = store
        .read()
        .unwrap()
        .members
        .values()
        .find(|m| m.binding.alias == "nuzu")
        .unwrap()
        .id
        .clone();
    let again = [
        "rebind",
        id.as_str(),
        "--alias",
        "nuzu",
        "--evidence",
        "gapu 자리는 nuzu로 바꿔",
    ];
    assert_eq!(gaebu(&pager, &again), 0);
    let seat = binding_of(&store, "nuzu");
    assert_eq!(seat.state, BindingState::Bound);
    assert_eq!(seat.session_id.as_deref(), Some("s-new"));
}

fn queue_notice(store: &Store, id: &str, kind: gaebu::model::NoticeKind) {
    let now = gaebu::model::now_ms();
    store
        .transact(gaebu::store::CLI_DEADLINE, |st| {
            st.outbox.push(gaebu::model::Notice {
                id: id.into(),
                to_member: "m-x".into(),
                target: "s-x".into(),
                body: "b".into(),
                text: "b".into(),
                created_at: now,
                attempts: 0,
                claimed_at: None,
                kind,
            });
            Ok(())
        })
        .unwrap();
}

#[test]
fn notice_carries_event_and_kind() {
    use gaebu::model::NoticeKind;
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[]);
    queue_notice(&store, "n-stop", NoticeKind::Release);

    // pager refuses the first attempt; the retry names the same event.
    pager.refuse.set(true);
    gaebu::outbox::flush(&store, &pager);
    pager.refuse.set(false);
    gaebu::outbox::flush(&store, &pager);
    let attempts = pager.attempts.borrow().clone();
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0], attempts[1]);
    let (event, kind) = &attempts[0];
    assert_eq!(*kind, NoticeKind::Release);
    let runtime = store.read().unwrap().runtime_id;
    assert_eq!(event, &format!("gaebu-{runtime}-n-stop-release"));
    assert!(store.read().unwrap().outbox.is_empty());

    // The same notice without its kind, as an older binary would leave it,
    // is a different event: pager refuses one event sent with two kinds.
    queue_notice(&store, "n-stop", NoticeKind::Update);
    gaebu::outbox::flush(&store, &pager);
    let (resent, kind) = pager.attempts.borrow().last().unwrap().clone();
    assert_eq!(kind, NoticeKind::Update);
    assert_ne!(&resent, event);
}

#[test]
fn pager_send_arguments_keep_text_after_the_separator() {
    let message = gaebu::pager::Message {
        target: "nawi",
        body: "--human is only text here",
        event: "gaebu-r-n-1-release",
        kind: gaebu::model::NoticeKind::Release,
        automation: None,
    };
    assert_eq!(
        gaebu::pager::send_args(&message),
        [
            "send",
            "--event",
            "gaebu-r-n-1-release",
            "--kind",
            "release",
            "--",
            "nawi",
            "--human is only text here",
        ]
    );
}

#[test]
fn refresh_calls_who_once() {
    use gaebu::model::now_ms;
    use gaebu::ops::{self, SeedSpec};
    use gaebu::pager::Hosts;
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[]);
    let aliases = ["one", "two", "three", "four"];
    store
        .transact(gaebu::store::CLI_DEADLINE, |st| {
            ops::dev_seed(
                st,
                now_ms(),
                &SeedSpec {
                    team: "roster".into(),
                    project: "p".into(),
                    commander_alias: "boss".into(),
                    commander_session: Some("s-boss".into()),
                    commander_tool: Some(Tool::Codex),
                    members: aliases
                        .iter()
                        .map(|a| (a.to_string(), Some(format!("s-{a}")), Some(Tool::Codex)))
                        .collect(),
                },
            )?;
            Ok(())
        })
        .unwrap();
    let state_of = |alias: &str| binding_of(&store, alias).state;

    // Five bound members, one roster read.
    assert!(
        gaebu::identity::refresh_bindings(&store, &pager)
            .unwrap()
            .is_empty()
    );
    assert_eq!(pager.roster_reads.get(), 1);

    // Only missing or conflicting aliases need confirmation on a live host.
    *pager.roster.borrow_mut() = Some(
        Hosts::from_json(
            r#"{"sessions":[
        {"name":"boss","session":"s-boss","presence":"available"},
        {"name":"one","session":"s-one","presence":"available"},
        {"name":"two","session":"s-two","presence":"available"},
        {"name":"three","session":"s-three","presence":"available"},
        {"name":"four","session":"s-four","presence":"available"}
    ]}"#,
        )
        .unwrap(),
    );
    pager.identity_reads.set(0);
    assert!(
        gaebu::identity::refresh_bindings(&store, &pager)
            .unwrap()
            .is_empty()
    );
    assert_eq!(pager.identity_reads.get(), 0);
    *pager.roster.borrow_mut() = Some(
        Hosts::from_json(
            r#"{"sessions":[
        {"name":"other","session":"s-one","presence":"available"},
        {"session":"s-two","presence":"available"},
        {"name":"three","session":"s-three","presence":"unknown"}
    ]}"#,
        )
        .unwrap(),
    );
    assert!(
        gaebu::identity::refresh_bindings(&store, &pager)
            .unwrap()
            .is_empty()
    );
    assert_eq!(pager.identity_reads.get(), 2);

    // A roster that cannot be read, or does not list an alias, proves nothing.
    *pager.roster.borrow_mut() = None;
    assert!(
        gaebu::identity::refresh_bindings(&store, &pager)
            .unwrap()
            .is_empty()
    );
    *pager.roster.borrow_mut() = Some(Hosts::from_rows(vec![("one".into(), HostStatus::Live)]));
    assert!(
        gaebu::identity::refresh_bindings(&store, &pager)
            .unwrap()
            .is_empty()
    );
    assert_eq!(state_of("two"), BindingState::Bound);

    // A reused alias cannot vacate a different session's seat.
    *pager.roster.borrow_mut() = Some(
        Hosts::from_json(
            r#"{"sessions":[
        {"name":"one","session":"previous","presence":"gone"},
        {"name":"renamed","session":"s-three","presence":"gone"}
    ]}"#,
        )
        .unwrap(),
    );
    assert_eq!(
        gaebu::identity::refresh_bindings(&store, &pager)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(state_of("one"), BindingState::Bound);
    assert_eq!(state_of("three"), BindingState::Vacant);

    // A legacy roster only identifies seats by alias.
    *pager.roster.borrow_mut() = Some(Hosts::from_rows(vec![
        ("one".into(), HostStatus::Live),
        ("two".into(), HostStatus::Gone),
    ]));
    let vacated = gaebu::identity::refresh_bindings(&store, &pager).unwrap();
    assert_eq!(vacated.len(), 1);
    assert_eq!(state_of("two"), BindingState::Vacant);
    assert_eq!(state_of("one"), BindingState::Bound);
    assert_eq!(state_of("three"), BindingState::Vacant);
}

#[test]
fn duty_wait_takes_exactly_one_target() {
    use gaebu::model::{WaitOn, now_ms};
    use gaebu::ops::{self, SeedSpec};
    let (_guard, _dir, store) = setup();
    let pager = FakePager::new(&[("s-boss", "boss"), ("s-worker", "worker")]);
    store
        .transact(std::time::Duration::from_secs(5), |st| {
            ops::dev_seed(
                st,
                now_ms(),
                &SeedSpec {
                    team: "one".into(),
                    project: "fixture".into(),
                    commander_alias: "boss".into(),
                    commander_session: Some("s-boss".into()),
                    commander_tool: Some(Tool::Codex),
                    members: vec![("worker".into(), Some("s-worker".into()), Some(Tool::Codex))],
                },
            )
        })
        .unwrap();
    pager.as_session("s-boss");
    let issue = [
        "duty",
        "issue",
        "--to",
        "worker",
        "--outcome",
        "change",
        "--scope",
        "src/**",
        "--done",
        "tests",
    ];
    assert_eq!(gaebu(&pager, &issue), 0);
    let duty = store.read().unwrap().duties.keys().next().unwrap().clone();
    pager.as_session("s-worker");
    assert_eq!(gaebu(&pager, &["duty", "accept", &duty]), 0);

    // One target, or a clear: anything else is a usage error.
    assert_eq!(gaebu(&pager, &["duty", "wait", &duty]), 2);
    let both = [
        "duty", "wait", &duty, "--lease", "src/a", "--member", "boss",
    ];
    assert_eq!(gaebu(&pager, &both), 2);
    let clear_with_ttl = ["duty", "wait", &duty, "--clear", "--ttl", "5"];
    assert_eq!(gaebu(&pager, &clear_with_ttl), 2);

    let lease = [
        "duty", "wait", &duty, "--lease", "src/a", "--ttl", "20", "--note", "check",
    ];
    assert_eq!(gaebu(&pager, &lease), 0);
    let wait = store.read().unwrap().duties[&duty].wait.clone().unwrap();
    assert_eq!(
        wait.on,
        WaitOn::Lease {
            key: "src/a".into()
        }
    );
    assert_eq!(wait.until - wait.at, 20 * 60_000);
    assert_eq!(wait.note, "check");

    assert_eq!(
        gaebu(&pager, &["duty", "wait", &duty, "--member", "boss"]),
        0
    );
    let st = store.read().unwrap();
    let boss = st.teams.values().next().unwrap().commander.clone();
    assert_eq!(
        st.duties[&duty].wait.as_ref().unwrap().on,
        WaitOn::Member { id: boss }
    );
    drop(st);

    assert_eq!(gaebu(&pager, &["duty", "wait", &duty, "--clear"]), 0);
    assert_eq!(store.read().unwrap().duties[&duty].wait, None);
    assert_eq!(gaebu(&pager, &["duty", "wait", &duty, "--clear"]), 1);
}

#[test]
fn assign_without_an_alias_is_a_usage_error() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu")]);
    user_says(&store, "s-gapu", FORMATION);
    pager.as_session("s-gapu");
    assert_eq!(appoint_gapu(&pager), 0);
    let assign = [
        "assign",
        "--to",
        "gapu",
        "--evidence",
        "nawi는 그 속관으로 둔다",
    ];
    assert_eq!(gaebu(&pager, &assign), 2);
}

#[test]
fn the_owner_stops_work_from_discord() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);
    let duty = team_with_duty(&store, &pager);
    pager.as_session("s-gapu");
    let words = "d-1 잠깐 멈춰";
    let hold = || {
        gaebu(
            &pager,
            &["hold", &duty, "--until", "대협 확인", "--evidence", words],
        )
    };
    let held = || store.read().unwrap().duties[&duty].hold.clone();

    // Neither other people, other sessions, other peers nor copies count.
    let mail = wrote(words);
    pager.discord_brings("s-nawi", &mail);
    pager.discord_brings(
        "s-gapu",
        &mail.replace(WROTE, "> meolli user: your user wrote this."),
    );
    pager.discord_brings(
        "s-gapu",
        &mail.replace("meolli message", "meolli copy: nawi answers"),
    );
    pager.deliver(
        json!({"origin":"agent","src_peer":"discord","recipient_session":"s-gapu","body":mail}),
    );
    pager.deliver(
        json!({"origin":"human","src_peer":null,"recipient_session":"s-gapu","body":mail}),
    );
    pager.deliver(
        json!({"origin":"human","src_peer":"discord","recipient_session":"s-gapu",
        "body":mail,"created_at":"2026-01-01T00:00:00Z"}),
    );
    assert_eq!(hold(), 1);
    assert!(held().is_none());

    // The owner's own mail does, also behind other mail and an earlier prompt.
    user_says(&store, "s-gapu", "로고도 바꿔 줘");
    let id = pager.discord_brings("s-gapu", &mail);
    pager.discord_brings("s-gapu", &wrote("고마워"));
    user_says(&store, "s-gapu", "로고는 어떻게 됐어?");
    assert_eq!(hold(), 0);
    let hold_made = held().unwrap();
    assert_eq!(hold_made.evidence.mail(), Some(id));
    assert_eq!(hold_made.evidence.quote, words);
    let records = store.read().unwrap().records;
    let record = &records.last().unwrap().text;
    assert!(record.contains(&format!("Discord mail #{id}")), "{record}");
    assert_eq!(hold(), 0, "a retry changes nothing");

    // Once the hold is lifted, the same mail does not set it again.
    user_says(&store, "s-gapu", "이제 다시 진행해도 좋아");
    assert_eq!(
        gaebu(
            &pager,
            &["release", &duty, "--evidence", "이제 다시 진행해도 좋아"]
        ),
        0
    );
    assert_eq!(hold(), 1);
    assert!(held().is_none());
}

#[test]
fn only_a_yes_to_a_card_that_shows_the_hold_lifts_it() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);
    let duty = team_with_duty(&store, &pager);
    pager.as_session("s-gapu");
    let hold = |until: &str| {
        let words = format!("잠깐 멈춰, {until}");
        user_says(&store, "s-gapu", &words);
        let args = ["hold", &duty, "--until", until, "--evidence", &words];
        assert_eq!(gaebu(&pager, &args), 0);
    };
    let command = format!("gaebu release {duty}");
    let release = |quote: &str| gaebu(&pager, &["release", &duty, "--evidence", quote]);
    let held = || store.read().unwrap().duties[&duty].hold.is_some();
    let card =
        |command: &str, target: &str| json!({"command":command,"target":target,"folder":"/x"});
    hold("대협 확인");
    let st = store.read().unwrap();
    let target = gaebu::ops::shown_hold(&st, "s-gapu", &duty).unwrap().label;
    assert!(gaebu::ops::shown_hold(&st, "s-elsewhere", &duty).is_none());
    assert!(
        target.contains(&duty) && target.contains("대협 확인"),
        "{target}"
    );

    // Typed words do not lift a hold, nor does a card that shows something else.
    pager.discord_brings("s-gapu", &wrote(&command));
    pager.discord_brings(
        "s-gapu",
        &pressed("approve", card(&command, "nothing much")),
    );
    pager.discord_brings(
        "s-gapu",
        &pressed("approve", card("gaebu release d-99", &target)),
    );
    pager.discord_brings("s-nawi", &pressed("approve", card(&command, &target)));
    pager.discord_brings("s-gapu", &pressed("other", card(&command, &target)));
    pager.discord_brings("s-gapu", &pressed("approve", card(&command, &target)));
    pager.discord_brings("s-gapu", &pressed("decline", card(&command, &target)));
    assert_eq!(release(&command), 1);
    assert!(held());

    let approve = || {
        std::thread::sleep(std::time::Duration::from_millis(3));
        pager.discord_brings("s-gapu", &pressed("approve", card(&command, &target)));
    };
    let away = Away::Card {
        command: command.clone(),
        hold: gaebu::ops::shown_hold(&st, "s-gapu", &duty),
    };
    let read = || {
        Directive::read_away(&store, &pager, "s-gapu", &command, false, Some(&away))
            .map_err(|refusal| refusal.message)
    };

    // What the human says after the yes may take it back, wherever they say it,
    // and then the refusal tells how to ask again.
    let not_yet = "아직 풀지 마";
    let message = |kind: &str| wrote(not_yet).replace("meolli message", kind);
    let later: [&dyn Fn() -> String; 4] = [
        &|| message("meolli message"),
        &|| message("meolli copy: nawi answers"),
        &|| message("meolli text"),
        &|| pressed("send", json!({ "text": not_yet })),
    ];
    for later in later {
        approve();
        assert!(read().is_ok());
        pager.discord_brings("s-gapu", &later());
        let refusal = read().err().unwrap();
        assert!(refusal.contains("meolli approve"), "{refusal}");
    }
    // Around a pasted notice only the mod knows that the human typed.
    approve();
    std::thread::sleep(std::time::Duration::from_millis(3));
    let record = gaebu::store::ComposerRecord {
        at: gaebu::model::now_ms(),
        sha256: evidence::sha256_hex(not_yet),
    };
    store.session("s-gapu").append_composer(&record).unwrap();
    assert!(read().is_err());

    approve();
    let waiting = read().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(3));
    user_says(&store, "s-gapu", not_yet);
    assert!(waiting.confirm(&store.read().unwrap()).is_err());
    let refusal = read().err().unwrap();
    assert!(refusal.contains("meolli approve"), "{refusal}");
    assert_eq!(release(&command), 1);
    assert!(held());

    approve();
    pager.discord_brings("s-gapu", &pressed("choose", json!({"choice":"파란색"})));
    assert_eq!(
        release("이제 진행해도 좋아"),
        1,
        "the quote is the command they saw"
    );
    assert_eq!(release(&command), 0);
    assert!(!held());

    // The press is used up, also for a later hold with the same condition, and
    // a press that arrives late is as old as the press.
    let late = pressed("approve", card(&command, &target));
    std::thread::sleep(std::time::Duration::from_millis(3));
    hold("대협 확인");
    pager.discord_brings("s-gapu", &late);
    assert_eq!(release(&command), 1);
    assert!(held());
}

#[test]
fn the_owner_answers_a_question_from_discord() {
    let (_guard, _home, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);
    team_with_duty(&store, &pager);
    pager.as_session("s-gapu");
    pager.discord_brings("s-gapu", &wrote("응"));
    let typed = || wrote("내일 오전에\n배포해도 되는지 보자");
    let chosen = || pressed("choose", json!({"choice":"내일 배포","item":3}));
    let said: [(&dyn Fn() -> String, _, _); 2] = [
        (
            &typed,
            "내일 오전에\n배포해도 되는지 보자",
            "내일 오전에 배포해도",
        ),
        (&chosen, "내일 배포", "내일"),
    ];
    for (said, whole, part) in said {
        let question = format!("오늘 배포할까요? {whole}");
        assert_eq!(gaebu(&pager, &["escalate", &question]), 0);
        let st = store.read().unwrap();
        let open = |e: &&gaebu::model::Escalation| e.question == question;
        let e = st.escalations.values().find(open).unwrap().id.clone();
        let answer = |words: &str| gaebu(&pager, &["answer", &e, "--evidence", words]);
        assert_eq!(answer("응"), 1, "said before the question");
        std::thread::sleep(std::time::Duration::from_millis(3));
        pager.discord_brings("s-gapu", &said());
        assert_eq!(answer(part), 1, "a part can say the opposite");
        assert_eq!(answer(whole), 0);
        let st = store.read().unwrap();
        assert_eq!(st.escalations[&e].answer.as_deref(), Some(whole));
        let record = &st.records.last().unwrap().text;
        assert!(record.contains("Discord mail #"), "{record}");
    }
    assert_eq!(gaebu(&pager, &["escalate", "어느 쪽으로 할까요?"]), 0);
    let st = store.read().unwrap();
    let e = st
        .escalations
        .values()
        .find(|e| e.answer.is_none())
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(3));
    pager.discord_brings("s-gapu", &wrote("왼쪽"));
    user_says(&store, "s-gapu", "아니다, 오른쪽");
    assert_eq!(gaebu(&pager, &["answer", &e.id, "--evidence", "왼쪽"]), 1);
}

#[test]
fn discord_holds_and_lifts_units_and_schedule_items_too() {
    let (_g, dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi")]);
    let duty = team_with_duty(&store, &pager);
    pager.as_session("s-gapu");
    let file = dir.0.with_extension("project");
    std::fs::create_dir_all(&file).unwrap();
    let _cleanup = tempdir::Dir(file.clone());
    let file = file.join("schedule.md");
    assert_eq!(
        gaebu(&pager, &["schedule", "init", file.to_str().unwrap()]),
        0
    );
    // A title may hold marks that a card refuses.
    let add = [
        "schedule",
        "add",
        "--title",
        "⚠️ `새` 화면",
        "--scope",
        "src/**",
    ];
    assert_eq!(gaebu(&pager, &add), 0);
    let (unit, name) = {
        let st = store.read().unwrap();
        let unit = &st.bus[&st.duties[&duty].bu];
        (unit.id.clone(), unit.name.clone())
    };
    let words = "잠깐 멈춰, 내가 볼 때까지";
    for (kind, id, target) in [
        (&[][..], &*unit, format!("{unit} · {name} · 확인")),
        (
            &["schedule"][..],
            "w-1",
            "w-1 · ⚠ 새 화면 · 확인".to_owned(),
        ),
    ] {
        let run = |args: &[&str]| gaebu(&pager, &[kind, args].concat());
        let hold = || run(&["hold", id, "--until", "확인", "--evidence", words]);
        let command = [&["gaebu"], kind, &["release", id]].concat().join(" ");
        let release = || run(&["release", id, "--evidence", &command]);
        std::thread::sleep(std::time::Duration::from_millis(3));
        pager.discord_brings("s-gapu", &wrote(words));
        assert_eq!(hold(), 0);
        assert_eq!(release(), 1);
        let card = json!({"command":command,"target":target});
        pager.discord_brings("s-gapu", &pressed("approve", card));
        assert_eq!(release(), 0, "{target}");
        assert_eq!(hold(), 1, "older than the release");
        assert_eq!(release(), 1, "nothing is held");
    }
    // A Schedule that cannot be read is not one without a hold.
    let caller = gaebu::identity::from_pager(&pager).unwrap();
    let shown = || gaebu::schedule::shown_item_hold(&store, &caller, "w-1");
    assert!(shown().unwrap().is_none());
    std::fs::write(&file, "<<<<<<< ours").unwrap();
    assert!(shown().is_err());
}

#[test]
fn discord_backs_nothing_else_and_its_absence_changes_nothing() {
    let (_g, _dir, store) = setup();
    let pager = FakePager::new(&[("s-gapu", "gapu"), ("s-nawi", "nawi"), ("s-new", "new")]);
    let duty = team_with_duty(&store, &pager);
    // Handing out or taking back a team stays with the terminal.
    pager.as_session("s-new");
    pager.discord_brings("s-new", &wrote("너한테 가절월 줄게"));
    assert_eq!(
        gaebu(
            &pager,
            &["appoint", "new", "--evidence", "너한테 가절월 줄게"]
        ),
        1
    );
    pager.as_session("s-gapu");
    pager.discord_brings("s-gapu", &wrote("nawi는 이제 그만 내보내"));
    assert_eq!(
        gaebu(
            &pager,
            &["dismiss", "nawi", "--evidence", "nawi는 이제 그만 내보내"]
        ),
        1
    );
    // A pager that cannot be read refuses, and does not disturb the terminal.
    *pager.mail.borrow_mut() = None;
    let hold = |words: &str| {
        gaebu(
            &pager,
            &["hold", &duty, "--until", "확인", "--evidence", words],
        )
    };
    assert_eq!(hold("모두 다 멈춰 줘"), 1);
    user_says(&store, "s-gapu", "모두 다 멈춰 줘");
    assert_eq!(hold("모두 다 멈춰 줘"), 0);
}
