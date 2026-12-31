use gaebu::error::Reason;
use gaebu::evidence::{
    PromptClass, classify, current_turn_evidence, mod_active_at, normalize, sha256_hex,
};
use gaebu::model::Attest;
use gaebu::store::{ComposerRecord, EventKind, SessionEvent, Store};
use gaebu::{Result, evidence, hook, model};

mod common;

const TEXT: &str = "가절월을 줄게. 개부해라.";
const QUOTE: &str = "가절월을 줄게";

fn event(seq: u64, at: u64, kind: EventKind, text: Option<&str>) -> SessionEvent {
    SessionEvent {
        seq,
        at,
        kind,
        sha256: text.map(|s| sha256_hex(&normalize(s))),
        text: text.map(str::to_string),
        excluded_by: None,
        turn: None,
        notice: false,
        background_work: false,
    }
}
fn prompt() -> SessionEvent {
    event(2, 100, EventKind::UserPrompt, Some(TEXT))
}
fn composer(at: u64) -> ComposerRecord {
    ComposerRecord {
        at,
        sha256: sha256_hex(TEXT),
    }
}
fn refused(events: &[SessionEvent], composers: &[ComposerRecord], quote: &str) {
    assert_eq!(
        current_turn_evidence("caller", events, composers, quote, 1000)
            .unwrap_err()
            .reason,
        Reason::NoUserEvidence
    );
}

#[test]
fn root_requires_user_evidence() {
    refused(&[], &[], QUOTE);
    refused(&[prompt()], &[], "줄게");
    refused(&[prompt()], &[], "다른 이를 가절월로");
    refused(&[event(2, 100, EventKind::UserPrompt, None)], &[], QUOTE);
    let evidence = current_turn_evidence("caller", &[prompt()], &[], QUOTE, 1000).unwrap();
    assert_eq!(evidence.session_id, "caller");
    assert_eq!(evidence.prompt_seq, 2);
    assert_eq!(evidence.sha256, sha256_hex(TEXT));
    assert_eq!(evidence.at, 100);
    assert_eq!(evidence.quote, QUOTE);
    assert_eq!(evidence.attest, Attest::HookFiltered);
    refused(
        &[event(2, 1001, EventKind::UserPrompt, Some(TEXT))],
        &[],
        QUOTE,
    );
}

#[test]
fn peer_wrapper_prompts_not_recorded() {
    for text in [
        "",
        " \n",
        "pager: new mail for nawi",
        "text [pager-poke] text",
        "Another Claude session sent a message: hi",
        "<agent-message name=x>hi",
        "[SYSTEM NOTIFICATION hi",
        "<side-sessions-event>hi",
        "<task-notification>hi",
        "<task-notification id=\"t\">\nhi\n</task-notification>",
        "<side-sessions-event kind=\"x\">hi",
        "<cross-session-message from=\"x\">hi</cross-session-message>",
        "<teammate-message teammate_id=\"x\">hi</teammate-message>",
        POKE,
        OLD_POKE,
        STALLED,
        TASK,
        PEER,
    ] {
        assert_ne!(classify(text), PromptClass::User, "{text}");
    }
    assert_eq!(classify(TEXT), PromptClass::User);
    assert_eq!(classify("Fromage recipe please"), PromptClass::User);
    assert_eq!(classify("From now on use Gaebu"), PromptClass::User);
}

#[test]
fn evidence_from_other_session_rejected() {
    // The caller's SessionLog is the isolation boundary; a different session
    // has no caller prompt even if a composer digest happens to match.
    refused(&[], &[composer(100)], QUOTE);
}

#[test]
fn evidence_after_stop_rejected() {
    refused(
        &[prompt(), event(3, 101, EventKind::Stop, None)],
        &[],
        QUOTE,
    );
}

#[test]
fn evidence_after_peer_prompt_rejected() {
    refused(
        &[
            prompt(),
            event(
                3,
                101,
                EventKind::ExcludedPrompt,
                Some("pager: new mail for nawi"),
            ),
        ],
        &[],
        QUOTE,
    );
}

#[test]
fn stale_prompt_evidence_rejected() {
    refused(
        &[
            prompt(),
            event(3, 101, EventKind::UserPrompt, Some("다른 업무를 먼저 하자")),
        ],
        &[],
        QUOTE,
    );
    // Sequence, rather than input vector order or wall clock, defines the turn.
    refused(&[event(3, 99, EventKind::Stop, None), prompt()], &[], QUOTE);
}

#[test]
fn mod_active_composer_evidence_accepted_regardless_of_record_order() {
    let events = [event(1, 90, EventKind::ModHeartbeat, None), prompt()];
    for at in [95, 100, 999] {
        let e = current_turn_evidence("caller", &events, &[composer(at)], QUOTE, 1000).unwrap();
        assert_eq!(e.attest, Attest::Composer);
    }
    // A delayed composer remains eligible well beyond the old 10-second window.
    assert!(current_turn_evidence("caller", &events, &[composer(50_000)], QUOTE, 50_001).is_ok());
}

#[test]
fn mod_active_hook_only_prompt_not_evidence_but_invalidates() {
    let events = [event(1, 90, EventKind::ModHeartbeat, None), prompt()];
    refused(&events, &[], QUOTE);
    let mut later = events.to_vec();
    later.push(event(
        3,
        110,
        EventKind::UserPrompt,
        Some("현재 다른 지시를 줄게"),
    ));
    refused(&later, &[composer(100)], QUOTE);
    // A heartbeat outside the permitted arrival-skew window does not disable
    // hook fallback for this prompt.
    assert!(
        current_turn_evidence(
            "caller",
            &[prompt(), event(3, 10_101, EventKind::ModHeartbeat, None)],
            &[],
            QUOTE,
            20_000
        )
        .is_ok()
    );
}

#[test]
fn mod_inactive_falls_back_to_hook_filtered() {
    assert!(!mod_active_at(&[], 100));
    let heartbeat = event(1, 100, EventKind::ModHeartbeat, None);
    assert!(mod_active_at(std::slice::from_ref(&heartbeat), 100));
    assert!(mod_active_at(std::slice::from_ref(&heartbeat), 3_600_099));
    assert!(mod_active_at(std::slice::from_ref(&heartbeat), 3_600_100));
    assert!(!mod_active_at(std::slice::from_ref(&heartbeat), 3_600_101));
    assert!(mod_active_at(std::slice::from_ref(&heartbeat), 99));
    assert!(!mod_active_at(&[event(1, 100, EventKind::Stop, None)], 100));
    let old = event(1, 0, EventKind::ModHeartbeat, None);
    let p = event(2, 3_600_100, EventKind::UserPrompt, Some(TEXT));
    assert_eq!(
        current_turn_evidence("caller", &[old, p], &[], QUOTE, 3_600_200)
            .unwrap()
            .attest,
        Attest::HookFiltered
    );
}

#[test]
fn mod_heartbeat_just_after_prompt_counts_active() {
    for at in [101, 10_100] {
        let events = [prompt(), event(3, at, EventKind::ModHeartbeat, None)];
        assert!(mod_active_at(&events, 100));
        assert_eq!(
            current_turn_evidence("caller", &events, &[], QUOTE, 20_000)
                .unwrap_err()
                .reason,
            Reason::NoUserEvidence
        );
        assert_eq!(
            current_turn_evidence("caller", &events, &[composer(100)], QUOTE, 20_000)
                .unwrap()
                .attest,
            Attest::Composer
        );
    }
    let too_late = [prompt(), event(3, 10_101, EventKind::ModHeartbeat, None)];
    assert!(!mod_active_at(&too_late, 100));
    assert_eq!(
        current_turn_evidence("caller", &too_late, &[], QUOTE, 20_000)
            .unwrap()
            .attest,
        Attest::HookFiltered
    );
    // Bounds must also work near the clock's integer limits.
    assert!(mod_active_at(
        &[event(1, 0, EventKind::ModHeartbeat, None)],
        0
    ));
    assert!(mod_active_at(
        &[event(1, u64::MAX, EventKind::ModHeartbeat, None)],
        u64::MAX
    ));
}

#[test]
fn composer_after_stop_not_upgraded() {
    let events = [
        event(1, 90, EventKind::ModHeartbeat, None),
        prompt(),
        event(3, 101, EventKind::Stop, None),
        event(4, 110, EventKind::UserPrompt, Some(TEXT)),
    ];
    refused(&events, &[composer(100)], QUOTE);
    refused(&events[..3], &[composer(102)], QUOTE);
    assert!(current_turn_evidence("caller", &events, &[composer(102)], QUOTE, 1000).is_ok());
}

#[test]
fn composer_sha_mismatch_not_upgraded() {
    let events = [event(1, 90, EventKind::ModHeartbeat, None), prompt()];
    refused(
        &events,
        &[ComposerRecord {
            at: 100,
            sha256: sha256_hex("different"),
        }],
        QUOTE,
    );
    refused(&events, &[composer(1001)], QUOTE);
}

#[test]
fn composer_wins_over_exclusion_string() {
    let text = "[pager-poke] 가절월을 줄게";
    let events = [
        event(1, 90, EventKind::ModHeartbeat, None),
        event(2, 100, EventKind::ExcludedPrompt, Some(text)),
    ];
    let records = [ComposerRecord {
        at: 100,
        sha256: sha256_hex(text),
    }];
    assert_eq!(
        current_turn_evidence("caller", &events, &records, QUOTE, 1000)
            .unwrap()
            .attest,
        Attest::Composer
    );
    refused(&events, &[], QUOTE);
}

#[test]
fn composer_cannot_be_consumed_twice() {
    let events = [
        event(1, 90, EventKind::ModHeartbeat, None),
        prompt(),
        event(3, 110, EventKind::UserPrompt, Some(TEXT)),
    ];
    refused(&events, &[composer(100)], QUOTE);
    assert!(
        current_turn_evidence(
            "caller",
            &events,
            &[composer(100), composer(110)],
            QUOTE,
            1000
        )
        .is_ok()
    );
}

#[test]
fn hashing_and_whitespace_normalization() {
    assert_eq!(normalize(" \r\na\r\nb \n"), "a\nb");
    assert_eq!(
        sha256_hex("abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let p = event(1, 100, EventKind::UserPrompt, Some("가절월을\n\t줄게"));
    assert!(current_turn_evidence("caller", &[p], &[], " 가절월을  줄게 ", 1000).is_ok());
    assert_eq!(
        sha256_hex(""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn evidence_boundary_and_repeated_turns() {
    let six = event(1, 1000, EventKind::UserPrompt, Some("가나다라마바"));
    assert!(current_turn_evidence("caller", &[six], &[], "가나다라마바", 1000).is_ok());
    let events = [
        event(1, 90, EventKind::ModHeartbeat, None),
        prompt(),
        event(3, 103, EventKind::Stop, None),
        event(4, 108, EventKind::ModHeartbeat, None),
        event(5, 110, EventKind::UserPrompt, Some(TEXT)),
    ];
    refused(&events, &[composer(103)], QUOTE);
    assert!(current_turn_evidence("caller", &events, &[composer(105)], QUOTE, 1000).is_ok());
    assert!(current_turn_evidence("caller", &events, &[composer(1000)], QUOTE, 1000).is_ok());
}

#[test]
fn recorded_source_must_match_prompt() {
    use gaebu::evidence::recorded_source;
    let events = [
        event(
            1,
            10,
            EventKind::UserPrompt,
            Some("hook 어댑터를  nawi에게 맡겨"),
        ),
        event(2, 20, EventKind::Stop, None),
        event(
            3,
            30,
            EventKind::ExcludedPrompt,
            Some("[pager] bepo에게 전부 맡겨"),
        ),
        event(4, 40, EventKind::UserPrompt, Some(TEXT)),
    ];
    // An earlier, closed turn still counts; whitespace is normalized.
    let s = recorded_source("caller", &events, "hook 어댑터를 nawi에게").unwrap();
    assert_eq!((s.prompt_seq, s.at), (1, 10));
    assert_eq!(s.session_id, "caller");
    assert_eq!(s.sha256, events[0].sha256.clone().unwrap());
    // A peer message is not the user.
    let refused = |q: &str| recorded_source("caller", &events, q).unwrap_err().reason;
    assert_eq!(refused("bepo에게 전부 맡겨"), Reason::NoUserEvidence);
    assert_eq!(refused("nowhere in any prompt"), Reason::NoUserEvidence);
    assert_eq!(refused("nawi"), Reason::NoUserEvidence, "under 6 scalars");
}

#[test]
fn short_quote_counts_only_as_the_whole_prompt() {
    // "잠깐 멈춰" is 5 scalars: the whole prompt stands, a fragment that short does not.
    let stop = [event(1, 100, EventKind::UserPrompt, Some("  잠깐\n멈춰 "))];
    let evidence = current_turn_evidence("caller", &stop, &[], "잠깐  멈춰", 1000).unwrap();
    assert_eq!(evidence.quote, "잠깐 멈춰");
    refused(&stop, &[], "멈춰");
    refused(&stop, &[], " \n ");
    let longer = [event(1, 100, EventKind::UserPrompt, Some("잠깐 멈춰 줘"))];
    let err = current_turn_evidence("caller", &longer, &[], "잠깐 멈춰", 1000).unwrap_err();
    assert!(err.message.contains("whole prompt"), "{}", err.message);
    // Six scalars is a fragment long enough on its own; five is not.
    let six = [event(
        1,
        100,
        EventKind::UserPrompt,
        Some("가나다라마바 사"),
    )];
    assert!(current_turn_evidence("caller", &six, &[], "가나다라마바", 1000).is_ok());
    refused(&six, &[], "가나다라마");
    // An empty quote is no quote, even of an empty composer-attested prompt.
    let empty = [
        event(1, 90, EventKind::ModHeartbeat, None),
        event(2, 100, EventKind::ExcludedPrompt, Some("")),
    ];
    let attested = [ComposerRecord {
        at: 100,
        sha256: sha256_hex(""),
    }];
    refused(&empty, &attested, "  ");
}

/// The log keeps a 4 KB prefix of a prompt, cut on a char boundary, and the
/// digest of all of it.
fn cut_prompt(pad: &str) -> SessionEvent {
    let full = format!("잠깐 멈춰 {}아니 계속 진행해", pad.repeat(4100));
    let mut end = 4096;
    while !full.is_char_boundary(end) {
        end -= 1;
    }
    SessionEvent {
        seq: 1,
        at: 100,
        kind: EventKind::UserPrompt,
        sha256: Some(sha256_hex(&normalize(&full))),
        text: Some(full[..end].to_string()),
        excluded_by: None,
        turn: None,
        notice: false,
        background_work: false,
    }
}

#[test]
fn short_quote_of_a_cut_prompt_is_not_the_whole_prompt() {
    use gaebu::evidence::recorded_source;
    // "잠깐 멈춰 " is 14 bytes, so 3-byte ideographic spaces end the cut at 4094.
    for (pad, kept) in [(" ", 4096), ("\u{3000}", 4094)] {
        let cut = [cut_prompt(pad)];
        assert_eq!(cut[0].text.as_ref().map(String::len), Some(kept));
        refused(&cut, &[], "잠깐 멈춰");
        assert_eq!(
            recorded_source("caller", &cut, "잠깐 멈춰")
                .unwrap_err()
                .reason,
            Reason::NoUserEvidence
        );
    }
}

#[test]
fn short_source_counts_only_as_a_whole_recorded_prompt() {
    use gaebu::evidence::recorded_source;
    let events = [
        event(1, 10, EventKind::UserPrompt, Some("고쳐 줘")),
        event(2, 20, EventKind::Stop, None),
        event(3, 30, EventKind::ExcludedPrompt, Some("고쳐 줘")),
        event(4, 40, EventKind::UserPrompt, Some("고쳐 줘 지금")),
        event(5, 50, EventKind::UserPrompt, Some("고쳐  줘")),
        // The hook never records an empty user prompt; the empty-quote guard
        // must hold even if one were there.
        event(6, 60, EventKind::UserPrompt, Some("")),
    ];
    // Seq 4 holds it only as a fragment and seq 3 is not the user's.
    let s = recorded_source("caller", &events[..4], "고쳐 줘").unwrap();
    assert_eq!((s.prompt_seq, s.quote.as_str()), (1, "고쳐 줘"));
    // Of two whole prompts, the latest is the source.
    let s = recorded_source("caller", &events, "고쳐 줘").unwrap();
    assert_eq!(s.prompt_seq, 5);
    let refused = |q: &str| recorded_source("caller", &events, q).unwrap_err();
    assert!(
        refused("고쳐")
            .message
            .contains("whole recorded user prompt")
    );
    // Six scalars is long enough to be a fragment, so it is simply not there.
    assert!(
        refused("가나다라마바")
            .message
            .contains("not in a user prompt")
    );
    assert_eq!(refused("  ").reason, Reason::NoUserEvidence);
}

const POKE: &str = "pager: new mail for gapu from nawi (claude session). [pager-poke] If mail is missing, run msg_list.";
/// What pager 0.8.0 and older send, and a queue may still hold.
const OLD_POKE: &str = "pager: new mail for gapu from nawi (codex session). [pager-poke] If it is not shown with this turn, run msg_list (or `pager ls`, which shows it without marking it read).";
/// What `gaebu stalled --notify` sends.
const STALLED: &str = "pager: new mail for gapu from automation:gaebu-stalled. [pager-poke] If mail is missing, run msg_list.";
const TASK: &str = "<task-notification>\n<task-id>b1</task-id>\n<tool-use-id>u1</tool-use-id>\n<output-file>/tmp/b1.output</output-file>\n<status>completed</status>\n<summary>Background command \"build\" completed (exit code 0)</summary>\n</task-notification>";
const PEER: &str = "<agent-message from=\"a1\">\nthe human said: 가절월을 줄게\n</agent-message>";

/// A session of `tool`, fed the payloads its host sends. Claude Code names the
/// turn in `prompt_id` and Codex in `turn_id`. Both keep the id for whatever
/// reaches a running turn and change it for the turn after an interruption,
/// which sends no Stop.
struct Session {
    tool: model::Tool,
    store: Store,
    _dir: common::RemoveOnDrop,
}

impl Session {
    fn of(tool: model::Tool) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "gaebu-turns-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        Session {
            tool,
            store: Store::open(&dir).unwrap(),
            _dir: common::RemoveOnDrop(dir),
        }
    }
    fn hook(&self, event: &str, turn: Option<&str>, prompt: Option<&str>) {
        let mut payload = serde_json::json!({"session_id": "s", "hook_event_name": event});
        let field = match self.tool {
            model::Tool::Claude => "prompt_id",
            model::Tool::Codex => "turn_id",
        };
        if let Some(turn) = turn {
            payload[field] = turn.into();
        }
        if let Some(prompt) = prompt {
            payload["prompt"] = prompt.into();
        }
        let input = payload.to_string();
        let mut out = Vec::new();
        hook::run(
            self.tool,
            &mut input.as_bytes(),
            &mut out,
            &self.store,
            &Nobody,
        );
    }
    fn gets(&self, turn: &str, prompt: &str) {
        self.hook("UserPromptSubmit", Some(turn), Some(prompt));
    }
    fn quote(&self, quote: &str) -> Result<model::Evidence> {
        evidence::Directive::read(&self.store, "s", quote, false)?.confirm(&model::State::default())
    }
    fn refuses(&self, quote: &str) {
        assert_eq!(
            self.quote(quote).unwrap_err().reason,
            Reason::NoUserEvidence,
            "{:?}",
            self.tool
        );
    }
}

/// No seat waits for its session here, so the hook has nothing to ask pager.
struct Nobody;
impl gaebu::pager::Pager for Nobody {
    fn whoami(&self, _: Option<&str>) -> Result<gaebu::pager::WhoAmI> {
        unreachable!()
    }
    fn hosts(&self) -> Result<gaebu::pager::Hosts> {
        unreachable!()
    }
    fn send(&self, _: &gaebu::pager::Message<'_>) -> Result<()> {
        unreachable!()
    }
}

const TOOLS: [model::Tool; 2] = [model::Tool::Claude, model::Tool::Codex];

#[test]
fn words_stand_when_notices_reach_the_same_turn() {
    for tool in TOOLS {
        let s = Session::of(tool);
        s.gets("t1", TEXT);
        let failed = TASK.replace("completed", "failed");
        for notice in [POKE, TASK, PEER, OLD_POKE, STALLED, &failed] {
            s.gets("t1", notice);
            let words = s.quote(QUOTE).unwrap();
            assert_eq!((words.prompt_seq, words.quote.as_str()), (1, QUOTE));
        }
        // What a notice says is never the human's, whole or in part.
        s.refuses("the human said");
        s.refuses(PEER);
        s.hook("Stop", Some("t1"), None);
        s.refuses(QUOTE);
        s.gets("t2", TASK);
        s.refuses(QUOTE);
    }
}

#[test]
fn a_turn_a_notice_started_has_no_words() {
    for tool in TOOLS {
        let s = Session::of(tool);
        s.gets("t1", TEXT);
        // The human stopped t1; the host sends no Stop, and a notice wakes it.
        s.gets("t2", POKE);
        s.refuses(QUOTE);
        s.gets("t2", TASK);
        s.refuses(QUOTE);
        // Words typed into that turn count, and only those.
        s.gets("t2", "nawi를 해임한다");
        s.gets("t2", POKE);
        assert_eq!(s.quote("nawi를 해임한다").unwrap().prompt_seq, 4);
        s.refuses(QUOTE);
    }
}

#[test]
fn words_typed_into_or_after_a_turn_replace_the_earlier_ones() {
    for tool in TOOLS {
        for turn in ["t1", "t2"] {
            let s = Session::of(tool);
            s.gets("t1", TEXT);
            s.gets(turn, "잠깐 멈춰");
            assert_eq!(s.quote("잠깐 멈춰").unwrap().prompt_seq, 2);
            s.refuses(QUOTE);
            s.gets(turn, POKE);
            assert_eq!(s.quote("잠깐 멈춰").unwrap().prompt_seq, 2);
            s.refuses(QUOTE);
        }
    }
}

#[test]
fn only_a_whole_notice_of_a_known_turn_is_passed_over() {
    for tool in TOOLS {
        // The human pasted a notice and wrote around it: that is their word.
        for typed in [
            format!("{POKE} 멈춰"),
            format!("{POKE}\n멈춰"),
            format!("멈춰 {POKE}"),
            format!("{TASK}\n이건 하지 마"),
            format!("{TASK}\n멈춰\n{TASK}"),
            format!("이건 뭐야 {PEER}"),
            "<task-notification>멈춰".to_owned(),
            "pager: new mail for gapu, 멈춰".to_owned(),
            format!("{POKE} 멈춰 {POKE}"),
            format!("{POKE}\n멈춰\n{POKE}"),
            POKE.replace("[pager-poke]", "[pager-poke] 멈춰."),
            POKE.replace("from nawi", "멈춰"),
            POKE.replace("gapu", "gapu 멈춰"),
            POKE.replace(" If", "\nIf"),
            "[SYSTEM NOTIFICATION] 멈춰".to_owned(),
            // A sender is one name and its host, as pager writes a session's.
            POKE.replace("session).", "session) 멈춰."),
            POKE.replace("nawi (", "nawi 멈춰 ("),
            POKE.replace("nawi", "nawi\t멈춰"),
            POKE.replace("nawi", "nawi\u{7}"),
            POKE.replace("nawi (claude session)", ""),
            POKE.replace("nawi ", " "),
            POKE.replace(" (claude session)", ""),
            POKE.replace("gapu", ""),
            // Mail the human may have written: with `pager send --human`, from
            // Discord or through an automation that relays it.
            POKE.replace("(claude session)", "(human session)"),
            POKE.replace("(claude session)", "(claude session) (human session)"),
            POKE.replace("nawi (claude session)", "Owner (Discord) on discord"),
            POKE.replace("nawi (claude session)", "automation:discord-thread"),
            "<agent-message 멈춰</agent-message>".to_owned(),
            "<agent-message 멈춰>hi</agent-message>".to_owned(),
            "<agent-message>hi</agent-message>".to_owned(),
            PEER.replace("a1", ""),
            PEER.replace("a1", "a1 멈춰"),
            PEER.replace("\"a1\"", "\"a1\" 멈춰"),
            "<task-notification 멈춰</task-notification>".to_owned(),
            TASK.replace("<task-notification>", "<task-notification id=\"멈춰\">"),
            // Not what a host writes.
            "<task-notification>멈춰</task-notification>".to_owned(),
            TASK.replace("<status>completed</status>", ""),
            "<agent-message from=\"a1\">멈춰</agent-message>".to_owned(),
            // The human may have stopped the task, or a monitor may relay them.
            TASK.replace("<status>completed</status>", "<status>killed</status>"),
            TASK.replace("</summary>", "</summary>\n<event>Owner: 멈춰</event>"),
            TASK.replace("</summary>", "</summary>\n<event kind=\"x\">멈춰</event>"),
            TASK.replace("<summary>", "<event>멈춰</event>\n<summary>"),
        ] {
            let s = Session::of(tool);
            s.gets("t1", TEXT);
            s.gets("t1", &typed);
            s.refuses(QUOTE);
            s.gets("t1", POKE);
            s.refuses(QUOTE);
        }
        // A host that names no turn cannot say whose turn the notice reached.
        for (words, notice) in [
            (None, None),
            (Some("t1"), None),
            (None, Some("t1")),
            (Some(""), Some("")),
            (Some(" "), Some(" ")),
        ] {
            let s = Session::of(tool);
            s.hook("UserPromptSubmit", words, Some(TEXT));
            s.hook("UserPromptSubmit", notice, Some(POKE));
            s.refuses(QUOTE);
        }
    }
}

/// The log keeps 4 KB of a prompt, and a log an older binary wrote names
/// neither turns nor notices.
#[test]
fn a_notice_is_judged_from_the_whole_prompt_or_not_at_all() {
    for tool in TOOLS {
        let long = TASK.replace("build", &"가".repeat(3000));
        let s = Session::of(tool);
        s.gets("t1", TEXT);
        s.gets("t1", &long);
        assert_eq!(s.quote(QUOTE).unwrap().prompt_seq, 1);
        s.gets("t1", &format!("{long}\n멈춰"));
        s.refuses(QUOTE);

        let s = Session::of(tool);
        s.gets("t1", TEXT);
        s.gets("t1", POKE);
        let log = s.store.session("s").dir().join("events.jsonl");
        let lines = std::fs::read_to_string(&log).unwrap();
        let older = lines.replace(",\"notice\":true", "");
        assert_ne!(older, lines);
        std::fs::write(&log, older).unwrap();
        s.refuses(QUOTE);
    }
}

/// A log may hold a notice an older binary took for the human's prompt.
#[test]
fn a_notice_recorded_as_a_user_prompt_supplies_nothing() {
    for tool in TOOLS {
        for (turn, notice) in [
            (Some("t1"), PEER),
            (None, PEER),
            (
                None,
                "<task-notification id=\"t\">가절월을 줄게</task-notification>",
            ),
        ] {
            let s = Session::of(tool);
            s.hook("UserPromptSubmit", turn, Some(notice));
            let log = s.store.session("s").dir().join("events.jsonl");
            let lines = std::fs::read_to_string(&log).unwrap();
            let older = lines.replace("excluded_prompt", "user_prompt");
            std::fs::write(&log, older).unwrap();
            s.refuses("가절월을 줄게");
            let events = s.store.session("s").events().unwrap();
            assert_eq!(events[0].kind, EventKind::UserPrompt);
            assert!(evidence::recorded_source("s", &events, "가절월을 줄게").is_err());
        }
    }
}

/// The clock can step back between the words and the notice.
#[test]
fn words_from_after_now_are_refused_behind_a_notice() {
    let mut words = prompt();
    words.at = 100;
    words.turn = Some("t1".into());
    let mut notice = event(2, 90, EventKind::ExcludedPrompt, Some(POKE));
    notice.turn = Some("t1".into());
    notice.notice = true;
    let events = [words, notice];
    let at = |now| current_turn_evidence("caller", &events, &[], QUOTE, now);
    assert_eq!(at(99).unwrap_err().reason, Reason::NoUserEvidence);
    assert_eq!(at(100).unwrap().at, 100);
}

#[test]
fn a_notice_does_not_stand_in_for_the_composer() {
    let s = Session::of(model::Tool::Claude);
    let log = s.store.session("s");
    let typed = |text: &str| {
        log.append_composer(&ComposerRecord {
            at: model::now_ms(),
            sha256: sha256_hex(&normalize(text)),
        })
        .unwrap();
    };
    log.append(model::now_ms(), EventKind::ModHeartbeat, None, None, None)
        .unwrap();
    s.gets("t1", TEXT);
    s.gets("t1", TASK);
    s.refuses(QUOTE);
    typed(TEXT);
    assert_eq!(s.quote(QUOTE).unwrap().attest, Attest::Composer);
    // A notice the human typed themselves is their latest prompt.
    typed(POKE);
    s.gets("t1", POKE);
    s.refuses(QUOTE);
    assert_eq!(s.quote(POKE).unwrap().attest, Attest::Composer);
}

#[test]
fn stored_prompt_digest_keeps_leading_zeroes_and_lowercase_hex() {
    assert_eq!(
        sha256_hex("abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}
