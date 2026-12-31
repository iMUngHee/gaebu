use gaebu::model::{BindingState, State, Tool, now_ms};
use gaebu::pager::{HostStatus, Pager, WhoAmI};
use gaebu::store::{EventKind, Store};
use gaebu::{Result, hook, identity};
use serde_json::{Value, json};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Fixture {
    store: Store,
    path: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "gaebu-hook-{}-{}-{}",
            std::process::id(),
            now_ms(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        Self {
            store: Store::open(&path).unwrap(),
            path,
        }
    }
    fn seed(&self, tool: Tool) {
        let session = if tool == Tool::Claude {
            "fixture-claude"
        } else {
            "fixture-codex"
        };
        let mut value = serde_json::to_value(State::default()).unwrap();
        value["teams"]["t"] = json!({"id":"t","name":"fixture-team","project":"fixture","commander":"m","root_bu":"b","status":"active","created_at":1,"cancelled_at":null});
        value["bus"]["b"] = json!({"id":"b","team":"t","parent":null,"name":"fixture-bu","head":"m","status":"open","created_at":1});
        value["members"]["m"] = json!({"id":"m","team":"t","bu":"b","superior":null,"title":"fixture-title","status":"active","binding":{"state":"bound","alias":"bepo","tool":tool,"session_id":session,"designated_at":1,"bound_at":1,"vacated_at":null,"vacated_reason":null},"created_at":1});
        let state = serde_json::from_value(value).unwrap();
        self.store
            .transact(std::time::Duration::from_secs(1), |s| {
                *s = state;
                Ok(())
            })
            .unwrap();
    }
    fn run(&self, tool: Tool, input: &[u8], pager: &dyn Pager) -> Vec<u8> {
        let mut out = Vec::new();
        hook::run(tool, &mut Cursor::new(input), &mut out, &self.store, pager);
        out
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct FakePager(HostStatus);
impl Pager for FakePager {
    fn whoami(&self, session: Option<&str>) -> Result<WhoAmI> {
        Ok(WhoAmI {
            session_id: session.unwrap_or("fixture-codex").into(),
            via: "native".into(),
            alias: Some("bepo".into()),
            tool: Some("codex".into()),
        })
    }
    fn hosts(&self) -> Result<gaebu::pager::Hosts> {
        Ok(gaebu::pager::Hosts::all(self.0))
    }
    fn send(&self, _: &gaebu::pager::Message<'_>) -> Result<()> {
        panic!("hook must not send notices")
    }
}

fn context(bytes: &[u8]) -> String {
    let value: Value = serde_json::from_slice(bytes).unwrap();
    value["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap()
        .into()
}

#[test]
fn hook_session_start_claude_full_card() {
    let f = Fixture::new();
    f.seed(Tool::Claude);
    let out = f.run(
        Tool::Claude,
        include_bytes!("fixtures/hooks/synthetic-claude-start.json"),
        &FakePager(HostStatus::Gone),
    );
    let text = context(&out);
    assert!(text.contains("fixture-team"));
    assert!(text.contains("fixture-title"));
    assert!(text.contains("rev"));
    assert!(text.lines().count() > 1 && text.lines().count() <= 12);
    assert_eq!(
        f.store.read().unwrap().members["m"].binding.state,
        BindingState::Bound,
        "hook must not probe gone hosts"
    );
}

#[test]
fn hook_unchanged_prompt_records_evidence_without_output() {
    let f = Fixture::new();
    f.seed(Tool::Claude);
    let pager = FakePager(HostStatus::Live);
    f.run(
        Tool::Claude,
        include_bytes!("fixtures/hooks/synthetic-claude-start.json"),
        &pager,
    );
    assert!(
        f.run(
            Tool::Claude,
            include_bytes!("fixtures/hooks/synthetic-claude-prompt.json"),
            &pager
        )
        .is_empty()
    );
    let events = f.store.session("fixture-claude").events().unwrap();
    assert_eq!(events.last().unwrap().kind, EventKind::UserPrompt);
    assert_eq!(
        events.last().unwrap().text.as_deref(),
        Some("fixture user request")
    );
}

#[test]
fn hook_codex_skips_repeats_but_restores_context_after_compaction() {
    let f = Fixture::new();
    f.seed(Tool::Codex);
    let pager = FakePager(HostStatus::Live);
    let poke = include_bytes!("fixtures/hooks/synthetic-codex-poke.json");
    assert!(context(&f.run(Tool::Codex, poke, &pager)).contains("fixture-team"));
    assert!(f.run(Tool::Codex, poke, &pager).is_empty());
    f.store
        .transact(std::time::Duration::from_secs(1), |st| {
            st.members.get_mut("m").unwrap().title = "updated-title".into();
            Ok(())
        })
        .unwrap();
    assert!(context(&f.run(Tool::Codex, poke, &pager)).contains("updated-title"));
    assert!(f.run(Tool::Codex, poke, &pager).is_empty());
    let compact = br#"{"session_id":"fixture-codex","hook_event_name":"PostCompact"}"#;
    assert!(context(&f.run(Tool::Codex, compact, &pager)).contains("fixture-team"));
    let events = f.store.session("fixture-codex").events().unwrap();
    assert_eq!(events.last().unwrap().kind, EventKind::ExcludedPrompt);
    assert!(events.last().unwrap().sha256.is_some());
    assert!(
        events
            .last()
            .unwrap()
            .text
            .as_ref()
            .unwrap()
            .contains("[pager-poke]")
    );
}

#[test]
fn hook_non_member_empty() {
    let f = Fixture::new();
    assert!(
        f.run(
            Tool::Claude,
            include_bytes!("fixtures/hooks/synthetic-claude-start.json"),
            &FakePager(HostStatus::Gone)
        )
        .is_empty()
    );
    assert_eq!(
        f.store.session("fixture-claude").sighting().unwrap().tool,
        Some(Tool::Claude)
    );
}

#[test]
fn hook_never_fails() {
    let f = Fixture::new();
    for raw in [
        b"not json".as_slice(),
        b"{}",
        b"null",
        br#"{"session_id":"s","hook_event_name":"Unknown"}"#,
    ] {
        assert!(
            f.run(Tool::Claude, raw, &FakePager(HostStatus::Unknown))
                .is_empty()
        );
    }
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_gaebu"))
        .args(["hook", "claude"])
        .env("GAEBU_HOME", &f.path)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(result.stdout.is_empty());
}

/// Windows gives the main thread 1 MiB, less than clap's command definitions
/// take in a debug build.
#[cfg(unix)]
#[test]
fn hook_runs_on_a_windows_sized_main_stack() {
    let f = Fixture::new();
    let result = std::process::Command::new("sh")
        .arg("-c")
        .arg("ulimit -S -s 1024 && GAEBU_HOME=$1 exec \"$0\" hook claude")
        .arg(env!("CARGO_BIN_EXE_gaebu"))
        .arg(&f.path)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
}

#[test]
fn hook_open_stdin_does_not_exceed_budget() {
    let f = Fixture::new();
    let started = std::time::Instant::now();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_gaebu"))
        .args(["hook", "codex"])
        .env("GAEBU_HOME", &f.path)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pipe = child.stdin.take().unwrap();
    assert!(child.wait().unwrap().success());
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    drop(pipe);
}

#[test]
fn hook_slow_stdin_marks_unrecorded() {
    use std::io::Write;
    for (raw, marker_session) in [
        (br#"{"session_id":"fixture-claude","hook_event_name":"UserPromptSubmit","prompt":"new user request"}"#.as_slice(),"fixture-claude"),
        (b"{\"session_id\":".as_slice(),"_global"),
    ] {
        let f=Fixture::new(); f.seed(Tool::Claude);
        let session=f.store.session("fixture-claude");
        session.append(1,EventKind::UserPrompt,Some("old".into()),Some("old instruction".into()),None).unwrap();
        let mut child=std::process::Command::new(env!("CARGO_BIN_EXE_gaebu"))
            .args(["hook","claude"]).env("GAEBU_HOME",&f.path)
            .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
        let mut pipe=child.stdin.take().unwrap();
        pipe.write_all(raw).unwrap(); pipe.flush().unwrap();
        assert!(child.wait().unwrap().success());
        assert!(f.store.session(marker_session).unrecorded_after(1).unwrap(),"no marker for {marker_session}");
        assert_eq!(session.events().unwrap().len(),1);
        drop(pipe);
    }
}

#[test]
fn hook_oversized_or_bad_json_marks_global() {
    for raw in [
        vec![b'x'; 1_048_577],
        b"{broken".to_vec(),
        br#"{"session_id":""}"#.to_vec(),
        br#"{"session_id":"first","session_id":"second"}"#.to_vec(),
    ] {
        let f = Fixture::new();
        assert!(
            f.run(Tool::Claude, &raw, &FakePager(HostStatus::Unknown))
                .is_empty()
        );
        assert!(f.store.session("_global").unrecorded_after(0).unwrap());
    }
}

#[test]
fn hook_malformed_payload_with_session_marks_session() {
    let f = Fixture::new();
    let raw =
        br#"{"session_id":"fixture-claude","hook_event_name":"UserPromptSubmit","prompt":42}"#;
    assert!(
        f.run(Tool::Claude, raw, &FakePager(HostStatus::Unknown))
            .is_empty()
    );
    assert!(
        f.store
            .session("fixture-claude")
            .unrecorded_after(0)
            .unwrap()
    );
}

#[test]
fn hook_stop_is_silent_and_records_turn_end() {
    let f = Fixture::new();
    f.seed(Tool::Claude);
    assert!(
        f.run(
            Tool::Claude,
            br#"{"session_id":"fixture-claude","hook_event_name":"Stop"}"#,
            &FakePager(HostStatus::Live)
        )
        .is_empty()
    );
    assert_eq!(
        f.store
            .session("fixture-claude")
            .events()
            .unwrap()
            .last()
            .unwrap()
            .kind,
        EventKind::Stop
    );
}

#[test]
fn hook_changed_card_and_compaction_restore_full_context() {
    let f = Fixture::new();
    f.seed(Tool::Claude);
    let pager = FakePager(HostStatus::Live);
    f.run(
        Tool::Claude,
        include_bytes!("fixtures/hooks/synthetic-claude-start.json"),
        &pager,
    );
    f.store
        .transact(std::time::Duration::from_secs(1), |st| {
            st.members.get_mut("m").unwrap().title = "changed-title".into();
            Ok(())
        })
        .unwrap();
    let changed = context(&f.run(
        Tool::Claude,
        include_bytes!("fixtures/hooks/synthetic-claude-prompt.json"),
        &pager,
    ));
    assert!(changed.contains("changed-title") && changed.lines().count() > 1);
    assert!(
        f.run(
            Tool::Claude,
            include_bytes!("fixtures/hooks/synthetic-claude-prompt.json"),
            &pager
        )
        .is_empty()
    );
    let compact = context(&f.run(
        Tool::Claude,
        br#"{"session_id":"fixture-claude","hook_event_name":"SessionStart","source":"compact"}"#,
        &pager,
    ));
    assert!(compact.contains("changed-title") && compact.lines().count() > 1);
}

#[test]
fn hook_compose_heartbeat_suppresses_duplicate_then_expires() {
    let f = Fixture::new();
    f.seed(Tool::Claude);
    let pager = FakePager(HostStatus::Live);
    let prompt = include_bytes!("fixtures/hooks/synthetic-claude-prompt.json");
    assert!(context(&f.run(Tool::Claude, prompt, &pager)).contains("fixture-team"));
    f.store
        .session("fixture-claude")
        .update_sighting(|s| s.compose_heartbeat = Some(now_ms()))
        .unwrap();
    assert!(
        f.run(
            Tool::Claude,
            include_bytes!("fixtures/hooks/synthetic-claude-start.json"),
            &pager
        )
        .is_empty()
    );
    f.store
        .session("fixture-claude")
        .update_sighting(|s| s.compose_heartbeat = Some(now_ms() - 3_600_001))
        .unwrap();
    assert!(
        context(&f.run(
            Tool::Claude,
            include_bytes!("fixtures/hooks/synthetic-claude-prompt.json"),
            &pager
        ))
        .lines()
        .count()
            > 1
    );
}

#[test]
fn hook_mod_alive_without_compose_keeps_full_card() {
    // Managed settings or a Team/Enterprise organization: the mod's
    // session.start and prompt.submit run, but cc-plugin-sec-default passes
    // prompt.compose on past it, so its card section never lands and the hook
    // must not shorten its own.
    let f = Fixture::new();
    f.seed(Tool::Claude);
    let pager = FakePager(HostStatus::Live);
    f.store
        .session("fixture-claude")
        .update_sighting(|s| s.mod_heartbeat = Some(now_ms()))
        .unwrap();
    assert!(
        context(&f.run(
            Tool::Claude,
            include_bytes!("fixtures/hooks/synthetic-claude-start.json"),
            &pager
        ))
        .lines()
        .count()
            > 1
    );
}

#[test]
fn hook_capture_flag_saves_raw_payload_and_does_not_notify() {
    let f = Fixture::new();
    std::fs::write(f.path.join("capture.on"), b"").unwrap();
    let raw = include_bytes!("fixtures/hooks/synthetic-claude-start.json");
    f.run(Tool::Claude, raw, &FakePager(HostStatus::Unknown));
    let paths: Vec<_> = std::fs::read_dir(f.store.capture_dir()).unwrap().collect();
    assert_eq!(paths.len(), 1);
    assert_eq!(
        std::fs::read(paths[0].as_ref().unwrap().path()).unwrap(),
        raw
    );
}

#[test]
fn background_commands_stay_out_of_the_session_log_and_debug_capture() {
    let f = Fixture::new();
    std::fs::write(f.path.join("capture.on"), b"").unwrap();
    for kind in ["monitor", "shell"] {
        let raw = serde_json::json!({
            "session_id":"private", "hook_event_name":"Stop",
            "background_tasks":[{"type":kind,"command":"private-command","description":"private-text"}]
        });
        f.run(
            Tool::Claude,
            raw.to_string().as_bytes(),
            &FakePager(HostStatus::Unknown),
        );
    }
    let log = f.store.session("private");
    assert_eq!(log.events().unwrap().len(), 2);
    let text = std::fs::read_to_string(log.dir().join("events.jsonl")).unwrap();
    assert!(!text.contains("private-"));
    if f.store.capture_dir().exists() {
        for file in std::fs::read_dir(f.store.capture_dir()).unwrap() {
            let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
            assert!(!text.contains("private-"));
        }
    }
}

#[test]
fn hook_store_open_error_still_exits_zero() {
    let f = Fixture::new();
    let file = f.path.join("file");
    std::fs::write(&file, b"not a directory").unwrap();
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_gaebu"))
        .args(["hook", "claude"])
        .env("GAEBU_HOME", file.join("child"))
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(result.stdout.is_empty());
    assert!(!result.stderr.is_empty());
}

#[test]
fn hook_io_errors_do_not_panic() {
    struct BrokenIo;
    impl std::io::Read for BrokenIo {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("broken input"))
        }
    }
    impl std::io::Write for BrokenIo {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("broken output"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::Error::other("broken flush"))
        }
    }
    let f = Fixture::new();
    f.seed(Tool::Claude);
    let mut out = Vec::new();
    hook::run(
        Tool::Claude,
        &mut BrokenIo,
        &mut out,
        &f.store,
        &FakePager(HostStatus::Unknown),
    );
    assert!(out.is_empty());
    hook::run(
        Tool::Claude,
        &mut Cursor::new(include_bytes!("fixtures/hooks/synthetic-claude-start.json")),
        &mut BrokenIo,
        &f.store,
        &FakePager(HostStatus::Unknown),
    );
    assert!(
        f.store
            .session("fixture-claude")
            .sighting()
            .unwrap()
            .last_card_hash
            .is_none()
    );
}

#[test]
fn hook_failed_prompt_or_stop_marks_old_evidence_unusable() {
    for event in ["UserPromptSubmit", "Stop"] {
        let f = Fixture::new();
        f.seed(Tool::Claude);
        let session = f.store.session("fixture-claude");
        session
            .append(
                1,
                EventKind::UserPrompt,
                Some("old-hash".into()),
                Some("old appointment".into()),
                None,
            )
            .unwrap();
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(session.dir().join("lock"))
            .unwrap();
        lock.lock().unwrap();
        let input = json!({"session_id":"fixture-claude","hook_event_name":event,"prompt":"new appointment"}).to_string();
        f.run(
            Tool::Claude,
            input.as_bytes(),
            &FakePager(HostStatus::Unknown),
        );
        lock.unlock().unwrap();
        assert!(session.unrecorded_after(1).unwrap());
        assert_eq!(session.events().unwrap().len(), 1);
    }
}

#[test]
fn mcp_codex_requires_thread_meta() {
    let f = Fixture::new();
    assert_eq!(
        identity::for_mcp(&FakePager(HostStatus::Live), &f.store, None)
            .unwrap_err()
            .reason,
        gaebu::Reason::UnresolvedCaller
    );
    assert!(identity::for_mcp(&FakePager(HostStatus::Live), &f.store, Some("unseen")).is_err());
    f.store
        .session("fixture-codex")
        .update_sighting(|s| {
            s.tool = Some(Tool::Codex);
            s.last_seen = Some(now_ms());
        })
        .unwrap();
    let caller = identity::for_mcp(
        &FakePager(HostStatus::Live),
        &f.store,
        Some("fixture-codex"),
    )
    .unwrap();
    assert_eq!(caller.source, identity::Source::McpThreadMeta);
    f.store
        .session("fixture-codex")
        .update_sighting(|s| s.last_seen = Some(now_ms() - 7_200_001))
        .unwrap();
    assert!(
        identity::for_mcp(
            &FakePager(HostStatus::Live),
            &f.store,
            Some("fixture-codex")
        )
        .is_err()
    );
}

#[test]
fn unknown_host_stays_quiet() {
    let f = Fixture::new();
    f.seed(Tool::Codex);
    assert!(
        identity::refresh_bindings(&f.store, &FakePager(HostStatus::Unknown))
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        f.store.read().unwrap().members["m"].binding.state,
        BindingState::Bound
    );
}

#[test]
fn vacant_when_pager_reports_gone() {
    let f = Fixture::new();
    f.seed(Tool::Codex);
    assert_eq!(
        identity::refresh_bindings(&f.store, &FakePager(HostStatus::Gone)).unwrap(),
        vec!["m"]
    );
    assert_eq!(
        f.store.read().unwrap().members["m"].binding.state,
        BindingState::Vacant
    );
}

#[test]
fn hook_pending_binding_confirms_on_target_hook() {
    let f = Fixture::new();
    f.seed(Tool::Codex);
    f.store
        .transact(std::time::Duration::from_secs(1), |st| {
            let b = &mut st.members.get_mut("m").unwrap().binding;
            b.state = BindingState::Pending;
            b.session_id = None;
            b.tool = None;
            b.bound_at = None;
            Ok(())
        })
        .unwrap();
    let text = context(&f.run(
        Tool::Codex,
        br#"{"session_id":"fixture-codex","hook_event_name":"SessionStart"}"#,
        &FakePager(HostStatus::Live),
    ));
    assert!(text.contains("fixture-title"));
    let binding = f.store.read().unwrap().members["m"].binding.clone();
    assert_eq!(binding.state, BindingState::Bound);
    assert_eq!(binding.session_id.as_deref(), Some("fixture-codex"));
    assert_eq!(binding.tool, Some(Tool::Codex));
    assert!(binding.bound_at.is_some());
}

#[test]
fn hook_non_matching_alias_cannot_confirm_pending_binding() {
    let f = Fixture::new();
    f.seed(Tool::Codex);
    f.store
        .transact(std::time::Duration::from_secs(1), |st| {
            let b = &mut st.members.get_mut("m").unwrap().binding;
            b.state = BindingState::Pending;
            b.session_id = None;
            b.alias = "someone-else".into();
            Ok(())
        })
        .unwrap();
    assert!(
        f.run(
            Tool::Codex,
            br#"{"session_id":"fixture-codex","hook_event_name":"SessionStart"}"#,
            &FakePager(HostStatus::Live)
        )
        .is_empty()
    );
    assert_eq!(
        f.store.read().unwrap().members["m"].binding.state,
        BindingState::Pending
    );
}

#[test]
fn live_host_alias_movement_vacates_old_binding() {
    struct Moved;
    impl Pager for Moved {
        fn whoami(&self, session: Option<&str>) -> Result<WhoAmI> {
            Ok(WhoAmI {
                session_id: session.unwrap().into(),
                via: "flag".into(),
                alias: Some("new-alias".into()),
                tool: None,
            })
        }
        fn hosts(&self) -> Result<gaebu::pager::Hosts> {
            Ok(gaebu::pager::Hosts::all(HostStatus::Live))
        }
        fn send(&self, _: &gaebu::pager::Message<'_>) -> Result<()> {
            panic!("observation must not send")
        }
    }
    let f = Fixture::new();
    f.seed(Tool::Codex);
    assert_eq!(
        identity::refresh_bindings(&f.store, &Moved).unwrap(),
        vec!["m"]
    );
    let st = f.store.read().unwrap();
    assert_eq!(st.members["m"].binding.state, BindingState::Vacant);
    assert_eq!(
        st.members["m"].binding.vacated_reason.as_deref(),
        Some("alias_moved")
    );
}

#[test]
fn vacant_seat_does_not_block_new_pending_on_same_session() {
    let f = Fixture::new();
    f.seed(Tool::Codex);
    f.store
        .transact(std::time::Duration::from_secs(1), |st| {
            let old = st.members.get_mut("m").unwrap();
            old.binding.state = BindingState::Vacant;
            old.binding.alias = "old-alias".into();
            let mut new = old.clone();
            new.id = "new".into();
            new.title = "new-title".into();
            new.superior = Some("m".into());
            new.binding.state = BindingState::Pending;
            new.binding.session_id = None;
            new.binding.alias = "bepo".into();
            new.binding.tool = None;
            new.binding.bound_at = None;
            st.members.insert(new.id.clone(), new);
            Ok(())
        })
        .unwrap();
    let output = f.run(
        Tool::Codex,
        br#"{"session_id":"fixture-codex","hook_event_name":"SessionStart"}"#,
        &FakePager(HostStatus::Unknown),
    );
    let state = f.store.read().unwrap();
    assert_eq!(state.members["new"].binding.state, BindingState::Bound);
    assert_eq!(state.members["m"].binding.state, BindingState::Vacant);
    assert!(context(&output).contains("new-title"));
    let caller = identity::Caller {
        session_id: "fixture-codex".into(),
        tool: Some(Tool::Codex),
        source: identity::Source::McpThreadMeta,
        alias: None,
    };
    assert_eq!(identity::actor(&state, &caller).unwrap().member, "new");
    let mut output = Vec::new();
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"me","_meta":{"threadId":"fixture-codex"}}});
    gaebu::mcp::serve(
        &mut Cursor::new(format!("{request}\n")),
        &mut output,
        &f.store,
        &FakePager(HostStatus::Unknown),
    )
    .unwrap();
    let reply: Value = serde_json::from_slice(&output).unwrap();
    let card: Value =
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(card["member"], "new");
}

#[test]
fn missing_pager_name_is_unknown_not_alias_movement() {
    struct MissingName;
    impl Pager for MissingName {
        fn whoami(&self, session: Option<&str>) -> Result<WhoAmI> {
            gaebu::pager::parse_whoami(&format!("session: {} (via flag)\n", session.unwrap()))
        }
        fn hosts(&self) -> Result<gaebu::pager::Hosts> {
            Ok(gaebu::pager::Hosts::all(HostStatus::Live))
        }
        fn send(&self, _: &gaebu::pager::Message<'_>) -> Result<()> {
            Ok(())
        }
    }
    let f = Fixture::new();
    f.seed(Tool::Codex);
    assert!(
        identity::refresh_bindings(&f.store, &MissingName)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        f.store.read().unwrap().members["m"].binding.state,
        BindingState::Bound
    );
}

#[test]
fn mcp_read_survives_binding_refresh_lock_timeout() {
    let f = Fixture::new();
    f.seed(Tool::Codex);
    f.store
        .session("fixture-codex")
        .update_sighting(|s| {
            s.tool = Some(Tool::Codex);
            s.last_seen = Some(now_ms());
        })
        .unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(f.path.join("state.lock"))
        .unwrap();
    lock.lock().unwrap();
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"me","_meta":{"threadId":"fixture-codex"}}});
    let mut out = Vec::new();
    gaebu::mcp::serve(
        &mut Cursor::new(format!("{request}\n")),
        &mut out,
        &f.store,
        &FakePager(HostStatus::Gone),
    )
    .unwrap();
    lock.unlock().unwrap();
    let reply: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
}

#[test]
fn mcp_mutation_refuses_when_refresh_fails() {
    struct Gone(std::sync::mpsc::Sender<()>);
    impl Pager for Gone {
        fn whoami(&self, _: Option<&str>) -> Result<WhoAmI> {
            unreachable!()
        }
        fn hosts(&self) -> Result<gaebu::pager::Hosts> {
            self.0.send(()).unwrap();
            Ok(gaebu::pager::Hosts::all(HostStatus::Gone))
        }
        fn send(&self, _: &gaebu::pager::Message<'_>) -> Result<()> {
            Ok(())
        }
    }
    let f = Fixture::new();
    f.seed(Tool::Codex);
    f.store
        .session("fixture-codex")
        .update_sighting(|s| {
            s.tool = Some(Tool::Codex);
            s.last_seen = Some(now_ms());
        })
        .unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(f.path.join("state.lock"))
        .unwrap();
    lock.lock().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        // The refresh times out first; a subsequent mutation would acquire
        // the lock once it is released and wrongly use the old binding.
        std::thread::sleep(gaebu::store::CLI_DEADLINE + std::time::Duration::from_secs(1));
        lock.unlock().unwrap();
    });
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"record_add","arguments":{"text":"must not write after refresh failure"},"_meta":{"threadId":"fixture-codex"}}});
    let mut out = Vec::new();
    gaebu::mcp::serve(
        &mut Cursor::new(format!("{request}\n")),
        &mut out,
        &f.store,
        &Gone(tx),
    )
    .unwrap();
    holder.join().unwrap();
    let reply: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    let error: Value =
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(error["reason"], "busy");
    let message = error["message"].as_str().unwrap();
    assert!(message.starts_with("binding refresh failed: "), "{message}");
    assert!(f.store.read().unwrap().records.is_empty());
}

#[test]
fn hook_pending_lookup_is_throttled_until_revision_changes() {
    struct CountingPager(std::cell::Cell<usize>);
    impl Pager for CountingPager {
        fn whoami(&self, session: Option<&str>) -> Result<WhoAmI> {
            self.0.set(self.0.get() + 1);
            Ok(WhoAmI {
                session_id: session.unwrap().into(),
                via: "flag".into(),
                alias: Some("unrelated".into()),
                tool: None,
            })
        }
        fn hosts(&self) -> Result<gaebu::pager::Hosts> {
            panic!("hook must not poll roster")
        }
        fn send(&self, _: &gaebu::pager::Message<'_>) -> Result<()> {
            panic!("hook must not send")
        }
    }
    let f = Fixture::new();
    f.seed(Tool::Codex);
    f.store
        .transact(std::time::Duration::from_secs(1), |st| {
            let b = &mut st.members.get_mut("m").unwrap().binding;
            b.state = BindingState::Pending;
            b.session_id = None;
            Ok(())
        })
        .unwrap();
    let pager = CountingPager(std::cell::Cell::new(0));
    let raw=br#"{"session_id":"unrelated-session","hook_event_name":"UserPromptSubmit","prompt":"fixture user request"}"#;
    for _ in 0..2 {
        assert!(f.run(Tool::Codex, raw, &pager).is_empty());
    }
    assert_eq!(pager.0.get(), 1);
    f.store
        .transact(std::time::Duration::from_secs(1), |_| Ok(()))
        .unwrap();
    assert!(f.run(Tool::Codex, raw, &pager).is_empty());
    assert_eq!(pager.0.get(), 2);
    f.store
        .session("unrelated-session")
        .update_sighting(|s| s.pending_checked_at = Some(now_ms() - 300_001))
        .unwrap();
    assert!(f.run(Tool::Codex, raw, &pager).is_empty());
    assert_eq!(pager.0.get(), 3);
}

#[test]
fn hook_confirms_a_new_seat_beside_a_cancelled_one() {
    let f = Fixture::new();
    f.seed(Tool::Codex);
    let start = br#"{"session_id":"fixture-codex","hook_event_name":"SessionStart"}"#;
    f.store
        .transact(std::time::Duration::from_secs(1), |st| {
            st.teams.get_mut("t").unwrap().status = gaebu::model::TeamStatus::Cancelled;
            Ok(())
        })
        .unwrap();
    // With no other seat the session still hears what was cancelled.
    let output = f.run(Tool::Codex, start, &FakePager(HostStatus::Live));
    assert!(context(&output).contains("fixture-title"));

    f.store
        .transact(std::time::Duration::from_secs(1), |st| {
            let mut team = st.teams["t"].clone();
            team.id = "t2".into();
            team.name = "next-team".into();
            team.commander = "m2".into();
            team.root_bu = "b2".into();
            team.status = gaebu::model::TeamStatus::Active;
            st.teams.insert(team.id.clone(), team);
            let mut bu = st.bus["b"].clone();
            bu.id = "b2".into();
            bu.team = "t2".into();
            bu.head = "m2".into();
            st.bus.insert(bu.id.clone(), bu);
            let mut seat = st.members["m"].clone();
            seat.id = "m2".into();
            seat.team = "t2".into();
            seat.bu = "b2".into();
            seat.title = "next-title".into();
            seat.binding.state = BindingState::Pending;
            seat.binding.session_id = None;
            st.members.insert(seat.id.clone(), seat);
            Ok(())
        })
        .unwrap();
    let output = f.run(Tool::Codex, start, &FakePager(HostStatus::Live));
    assert!(context(&output).contains("next-title"));
    assert_eq!(
        f.store.read().unwrap().members["m2"].binding.state,
        BindingState::Bound
    );
}

#[test]
fn hook_keeps_a_cancelled_seat_card_when_pager_fails() {
    struct Failing(&'static str);
    impl Pager for Failing {
        fn whoami(&self, _: Option<&str>) -> Result<WhoAmI> {
            if self.0.is_empty() {
                return Err(gaebu::Error::new(gaebu::Reason::Busy, "pager is down"));
            }
            Ok(WhoAmI {
                session_id: self.0.into(),
                via: "native".into(),
                alias: Some("bepo".into()),
                tool: None,
            })
        }
        fn hosts(&self) -> Result<gaebu::pager::Hosts> {
            Ok(gaebu::pager::Hosts::all(HostStatus::Live))
        }
        fn send(&self, _: &gaebu::pager::Message<'_>) -> Result<()> {
            panic!("hook must not send notices")
        }
    }
    let f = Fixture::new();
    f.seed(Tool::Codex);
    f.store
        .transact(std::time::Duration::from_secs(1), |st| {
            st.teams.get_mut("t").unwrap().status = gaebu::model::TeamStatus::Cancelled;
            let mut team = st.teams["t"].clone();
            team.id = "t2".into();
            team.name = "other-team".into();
            team.commander = "m2".into();
            team.root_bu = "b2".into();
            team.status = gaebu::model::TeamStatus::Active;
            st.teams.insert(team.id.clone(), team);
            let mut bu = st.bus["b"].clone();
            bu.id = "b2".into();
            bu.team = "t2".into();
            bu.head = "m2".into();
            st.bus.insert(bu.id.clone(), bu);
            let mut seat = st.members["m"].clone();
            seat.id = "m2".into();
            seat.team = "t2".into();
            seat.bu = "b2".into();
            seat.binding.state = BindingState::Pending;
            seat.binding.session_id = None;
            st.members.insert(seat.id.clone(), seat);
            Ok(())
        })
        .unwrap();
    for answer in ["", "someone-else"] {
        f.store
            .session("fixture-codex")
            .update_sighting(|s| s.pending_checked_at = None)
            .unwrap();
        let output = f.run(
            Tool::Codex,
            br#"{"session_id":"fixture-codex","hook_event_name":"SessionStart"}"#,
            &Failing(answer),
        );
        assert!(context(&output).contains("fixture-title"), "{answer}");
    }
}
