use gaebu::card::{self, MAX_LINES};
use gaebu::model::*;
use gaebu::{board, stage};
use std::collections::BTreeSet;

fn binding(alias: &str, session: &str) -> Binding {
    Binding {
        state: BindingState::Bound,
        alias: alias.into(),
        tool: Some(Tool::Codex),
        session_id: Some(session.into()),
        designated_at: 0,
        bound_at: Some(0),
        vacated_at: None,
        vacated_reason: None,
    }
}

fn member(id: &str, bu: &str, sup: Option<&str>, title: &str, alias: &str) -> Member {
    Member {
        id: id.into(),
        team: "t-1".into(),
        bu: bu.into(),
        superior: sup.map(Into::into),
        title: title.into(),
        status: MemberStatus::Active,
        binding: binding(alias, &format!("s-{alias}")),
        created_at: 0,
    }
}

/// 대장군 gapu commands 좌장군 nuzu, who heads 좌장군부 with 속관 주부 bepo.
fn fixture() -> State {
    let mut st = State {
        rev: 7,
        ..Default::default()
    };
    st.teams.insert(
        "t-1".into(),
        Team {
            id: "t-1".into(),
            name: "gaebu".into(),
            project: "gaebu".into(),
            commander: "m-1".into(),
            root_bu: "b-1".into(),
            status: TeamStatus::Active,
            created_at: 0,
            cancelled_at: None,
        },
    );
    for (id, parent, name, head) in [
        ("b-1", None, "대장군부", "m-1"),
        ("b-2", Some("b-1"), "좌장군부", "m-2"),
    ] {
        st.bus.insert(
            id.into(),
            Bu {
                id: id.into(),
                team: "t-1".into(),
                parent: parent.map(Into::into),
                name: name.into(),
                head: head.into(),
                status: BuStatus::Open,
                created_at: 0,
                hold: None,
            },
        );
    }
    st.members
        .insert("m-1".into(), member("m-1", "b-1", None, "대장군", "gapu"));
    st.members.insert(
        "m-2".into(),
        member("m-2", "b-2", Some("m-1"), "좌장군", "nuzu"),
    );
    st.members.insert(
        "m-3".into(),
        member("m-3", "b-2", Some("m-2"), "주부", "bepo"),
    );
    st.grants.insert(
        "g-1".into(),
        Grant {
            id: "g-1".into(),
            team: "t-1".into(),
            grantor: None,
            grantee: "m-1".into(),
            verbs: Verb::ALL.into_iter().collect::<BTreeSet<_>>(),
            scope: vec!["**".into(), "res:**".into()],
            status: GrantStatus::Active,
            evidence: None,
            created_at: 0,
        },
    );
    st.duties.insert(
        "d-1".into(),
        Duty {
            id: "d-1".into(),
            team: "t-1".into(),
            bu: "b-2".into(),
            assignee: "m-3".into(),
            issuer: "m-2".into(),
            intent: "hooks must never block a prompt".into(),
            outcome: "hook adapter for Claude and Codex".into(),
            scope: vec!["src/hook.rs".into()],
            decision_rights: "internal structure is yours".into(),
            escalate_on: vec!["changing public signatures".into()],
            done_criteria: "cargo test passes".into(),
            plan_ref: None,
            exec_root: None,
            status: DutyStatus::Accepted,
            version: 1,
            note: None,
            created_at: 0,
            updated_at: 0,
            hold: None,
            source: None,
            schedule_ref: None,
            wait: None,
        },
    );
    st.leases.insert(
        "l-1".into(),
        Lease {
            id: "l-1".into(),
            team: "t-1".into(),
            key: "src/hook.rs".into(),
            mode: LeaseMode::Exclusive,
            holder: "m-3".into(),
            holder_session: "s-bepo".into(),
            reason: "editing".into(),
            acquired_at: 0,
            expires_at: 30 * 60_000,
        },
    );
    st
}

#[test]
fn duty_view_preserves_the_full_contract_after_context_loss() {
    let mut st = fixture();
    let duty = st.duties.get_mut("d-1").unwrap();
    duty.plan_ref = Some(".agents/plans/hook-adapter.md".into());
    duty.exec_root = Some("checkout/hooks".into());
    duty.note = Some("waiting for shared interface decision".into());
    let view = card::duty_view(&st, &st.duties["d-1"], 1_000, Some(1_000));
    let value = serde_json::to_value(view).unwrap();
    assert_eq!(value["intent"], "hooks must never block a prompt");
    assert_eq!(value["plan_ref"], ".agents/plans/hook-adapter.md");
    assert_eq!(value["exec_root"], "checkout/hooks");
    assert_eq!(value["note"], "waiting for shared interface decision");
    assert_eq!(value["version"], 1);
    assert_eq!(value["escalate_on"][0], "changing public signatures");
    assert_eq!(value["origin_bu"], "좌장군부");
}

#[test]
fn commander_card_does_not_wait_for_a_nonexistent_superior() {
    let st = fixture();
    let text = card::render(&card::build(&st, "m-1", 1_000, Some(1_000)).unwrap());
    assert!(!text.contains("상관의 발령을 기다리거나"), "{text}");
    assert!(text.contains("배정") || text.contains("지휘"));
}

#[test]
fn board_orders_parent_before_child_independent_of_allocated_ids() {
    let mut st = fixture();
    let mut root = st.bus.remove("b-1").unwrap();
    root.id = "b-z".into();
    st.bus.insert("b-z".into(), root);
    st.bus.get_mut("b-2").unwrap().parent = Some("b-z".into());
    st.teams.get_mut("t-1").unwrap().root_bu = "b-z".into();
    st.members.get_mut("m-1").unwrap().bu = "b-z".into();
    let board = board::board(&st, 1_000, None, &|_| Some(1_000));
    assert_eq!(board.teams[0].bus[0].id, "b-z");
    assert_eq!(board.teams[0].bus[1].parent.as_deref(), Some("b-z"));
}

#[test]
fn card_at_most_12_lines() {
    let mut st = fixture();
    // Pile on duties to force truncation.
    for i in 2..10 {
        let mut d = st.duties["d-1"].clone();
        d.id = format!("d-{i}");
        st.duties.insert(d.id.clone(), d);
    }
    let c = card::build(&st, "m-3", 1_000, Some(1_000)).expect("card");
    let text = card::render(&c);
    assert!(
        text.lines().count() <= MAX_LINES,
        "{} lines:\n{text}",
        text.lines().count()
    );
}

#[test]
fn card_contains_chain_superior_duty_peers_leases() {
    let st = fixture();
    let c = card::build(&st, "m-3", 1_000, Some(1_000)).expect("card");
    let text = card::render(&c);
    assert!(
        text.contains("대협 → 가절월을 받은 대장군 gapu → 좌장군 nuzu → 좌장군부 속관 주부 bepo"),
        "{text}"
    );
    assert_eq!(c.superior.as_deref(), Some("좌장군 nuzu"));
    assert!(text.contains("hook adapter for Claude and Codex"));
    assert!(text.contains("cargo test passes"));
    assert!(c.peers.iter().any(|p| p == "좌장군 nuzu"));
    assert!(text.contains("src/hook.rs"));
    assert!(text.contains("l-1 src/hook.rs exclusive"));
    assert_eq!(c.leases, ["l-1 src/hook.rs exclusive"]);
    let board = board::board(&st, 1_000, None, &|_| None);
    let holder = board.teams[0]
        .bus
        .iter()
        .flat_map(|bu| &bu.members)
        .find(|m| m.id == "m-3")
        .unwrap();
    assert_eq!(holder.leases, ["l-1 src/hook.rs"]);
    let expired = board::board(&st, st.leases["l-1"].expires_at, None, &|_| None);
    assert!(
        expired.teams[0]
            .bus
            .iter()
            .flat_map(|bu| &bu.members)
            .all(|m| m.leases.is_empty())
    );
    assert_eq!(c.binding, "bound");
    assert_eq!(c.rev, 7);
}

#[test]
fn card_quiet_after_two_hours_unseen() {
    let st = fixture();
    let now = 3 * 60 * 60 * 1000;
    let c = card::build(&st, "m-3", now, Some(0)).expect("card");
    assert_eq!(c.binding, "quiet");
}

#[test]
fn card_hash_changes_only_with_content() {
    let mut st = fixture();
    let a = card::build(&st, "m-3", 1_000, Some(1_000)).unwrap();
    // An unrelated change elsewhere does not change bepo's card hash.
    st.records.push(Record {
        id: "r-1".into(),
        team: "t-1".into(),
        kind: RecordKind::Note,
        author: "m-1".into(),
        refs: vec![],
        text: "unrelated".into(),
        at: 0,
    });
    let b = card::build(&st, "m-3", 1_000, Some(1_000)).unwrap();
    assert_eq!(a.hash, b.hash);
    st.duties.get_mut("d-1").unwrap().outcome = "changed".into();
    let c = card::build(&st, "m-3", 1_000, Some(1_000)).unwrap();
    assert_ne!(a.hash, c.hash);
}

#[test]
fn card_json_fields_match_contract() {
    let st = fixture();
    let c = card::build(&st, "m-3", 1_000, Some(1_000)).unwrap();
    let v = serde_json::to_value(&c).unwrap();
    let mut keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    // Keep in sync with docs/model.md, section "Card JSON".
    let mut expected = vec![
        "rev",
        "member",
        "alias",
        "title",
        "team",
        "bu",
        "binding",
        "chain",
        "superior",
        "duties",
        "stuck",
        "peers",
        "leases",
        "escalations",
        "answer",
        "cancels",
        "norms",
        "hash",
    ];
    expected.sort();
    assert_eq!(keys, expected);
}

#[test]
fn card_lists_holders_of_overlapping_leases() {
    let mut st = fixture();
    let mut d = st.duties["d-1"].clone();
    d.id = "d-9".into();
    d.assignee = "m-1".into();
    d.scope = vec!["src/**".into()];
    st.duties.insert(d.id.clone(), d);
    let c = card::build(&st, "m-1", 1_000, Some(1_000)).unwrap();
    assert!(
        c.peers
            .iter()
            .any(|p| p.contains("bepo") && p.contains("src/hook.rs")),
        "{:?}",
        c.peers
    );
}

#[test]
fn dismissed_member_has_no_card() {
    let mut st = fixture();
    st.members.get_mut("m-3").unwrap().status = MemberStatus::Dismissed;
    assert!(card::build(&st, "m-3", 1_000, None).is_none());
}

#[test]
fn card_quiet_at_exactly_two_hours() {
    let st = fixture();
    let c = card::build(&st, "m-3", stage::QUIET_AFTER_MS, Some(0)).unwrap();
    assert_eq!(c.binding, "quiet");
    let c = card::build(&st, "m-3", stage::QUIET_AFTER_MS - 1, Some(0)).unwrap();
    assert_eq!(c.binding, "bound");
}

#[test]
fn card_keeps_cancels_when_truncated() {
    let mut st = fixture();
    for i in 2..9 {
        let mut d = st.duties["d-1"].clone();
        d.id = format!("d-{i}");
        st.duties.insert(d.id.clone(), d);
    }
    let mut gone = st.duties["d-1"].clone();
    gone.id = "d-99".into();
    gone.status = DutyStatus::Cancelled;
    gone.updated_at = 1_000;
    st.duties.insert(gone.id.clone(), gone);
    let c = card::build(&st, "m-3", 2_000, Some(2_000)).unwrap();
    let text = card::render(&c);
    assert!(text.lines().count() <= card::MAX_LINES, "{text}");
    assert!(text.contains("소임 d-99 취소됨"), "{text}");
}

#[test]
fn card_hash_stable_while_a_lease_counts_down() {
    let st = fixture();
    let a = card::build(&st, "m-3", 1_000, Some(1_000)).unwrap();
    let b = card::build(&st, "m-3", 10 * 60_000, Some(10 * 60_000)).unwrap();
    assert_eq!(a.hash, b.hash);
}

#[test]
fn card_header_names_the_bu() {
    let st = fixture();
    let c = card::build(&st, "m-2", 1_000, Some(1_000)).unwrap();
    let first = card::render(&c).lines().next().unwrap().to_string();
    assert!(first.contains("좌장군부"), "{first}");
}

// ----- stage table and holds on the card -----

fn hold(until: &str) -> Hold {
    Hold {
        evidence: Evidence {
            session_id: "s-gapu".into(),
            prompt_seq: 1,
            sha256: "h".into(),
            attest: Attest::HookFiltered,
            quote: "잠깐 멈춰".into(),
            at: 0,
            strength: Strength::Explicit,
        },
        until: until.into(),
        at: 0,
    }
}

fn escalation(duty: &str) -> Escalation {
    Escalation {
        id: "e-1".into(),
        team: "t-1".into(),
        from: "m-3".into(),
        to: Some("m-2".into()),
        duty: Some(duty.into()),
        question: "may I?".into(),
        status: EscalationStatus::Open,
        answer: None,
        created_at: 0,
        answered_at: None,
        closed_at: None,
        superseded_by: None,
    }
}

/// A commander's card shows no duty of its own, so without this line work that
/// cannot go on without them is only on the board.
#[test]
fn card_lists_the_duties_i_issued_that_cannot_go_on() {
    let mut st = fixture();
    let line = |st: &State| {
        let c = card::build(st, "m-2", 1_000, None).unwrap();
        let text = card::render(&c);
        assert!(text.lines().count() <= card::MAX_LINES, "{text}");
        let line = text
            .lines()
            .find(|l| l.starts_with("내 발령 중 "))
            .map(str::to_owned);
        assert_eq!(line.is_some(), !c.stuck.is_empty());
        line
    };
    st.duties.get_mut("d-1").unwrap().issuer = "m-2".into();
    assert_eq!(line(&st), None);
    let duty = st.duties.get_mut("d-1").unwrap();
    duty.status = DutyStatus::Blocked;
    duty.note = Some("needs\na token".into());
    assert_eq!(
        line(&st),
        Some("내 발령 중 멈춤: d-1 bepo [막힘] needs a token".into())
    );
    // Asking about it does not take the block off the issuer's list.
    st.escalations.insert("e-1".into(), escalation("d-1"));
    assert_eq!(
        line(&st),
        Some("내 발령 중 멈춤: d-1 bepo [막힘] needs a token".into())
    );
    // A hold is the human's to lift, and it wins over the block.
    let mut held = st.duties["d-1"].clone();
    held.id = "d-0".into();
    held.hold = Some(hold("대협 확인"));
    st.duties.insert("d-0".into(), held);
    assert_eq!(
        line(&st),
        Some("내 발령 중 멈춤: d-1 bepo [막힘] needs a token / d-0 bepo [보류] 대협 확인".into())
    );
    // Others see nothing of it, and neither does the issuer once it ended.
    assert!(
        card::build(&st, "m-3", 1_000, None)
            .unwrap()
            .stuck
            .is_empty()
    );
    st.duties.get_mut("d-1").unwrap().status = DutyStatus::Done;
    st.duties.get_mut("d-0").unwrap().status = DutyStatus::Cancelled;
    assert_eq!(line(&st), None);
}

/// The issuer's own holds and Schedule fill the card, and the line stays.
#[test]
fn card_keeps_the_stuck_duties_under_truncation() {
    let mut st = fixture();
    let base = st.duties["d-1"].clone();
    for n in 0..9 {
        let mut d = base.clone();
        d.id = format!("d-1{n}");
        d.hold = Some(hold("대협 확인"));
        let (issuer, assignee) = if n < 4 {
            ("m-1", "m-2")
        } else {
            ("m-2", "m-3")
        };
        d.issuer = issuer.into();
        d.assignee = assignee.into();
        st.duties.insert(d.id.clone(), d);
    }
    let mut c = card::build(&st, "m-2", 1_000, None).unwrap();
    assert_eq!(c.stuck.len(), 5);
    c.cancels = vec!["d-9".into()];
    c.escalations = vec!["e-1: 질문".into()];
    c.schedule = Some(serde_json::json!({
        "role": "manager", "counts": {"ready": 1}, "next_action": "검수"
    }));
    let text = card::render(&c);
    assert!(text.lines().count() <= MAX_LINES, "{text}");
    assert!(text.contains("보류 +1"), "{text}");
    let line = text.lines().find(|l| l.starts_with("내 발령 중 멈춤: "));
    let line = line.unwrap_or_else(|| panic!("{text}"));
    assert_eq!(line.matches("[보류]").count(), 3, "{line}");
    assert!(line.ends_with(" / +2 (gaebu board)"), "{line}");
    // Plain `gaebu me` prints this same cut card.
    assert!(text.contains("… (gaebu me --json으로 전체 보기)"), "{text}");
}

#[test]
fn card_puts_the_longest_stuck_duty_first() {
    let mut st = fixture();
    let mut d = st.duties["d-1"].clone();
    d.issuer = "m-2".into();
    d.status = DutyStatus::Blocked;
    for (id, at) in [("d-10", 30), ("d-11", 20), ("d-2", 10)] {
        d.id = id.into();
        d.note = Some("wait".into());
        d.updated_at = at;
        st.duties.insert(id.into(), d.clone());
    }
    let ids = |st: &State| -> Vec<String> {
        let c = card::build(st, "m-2", 1_000, None).unwrap();
        let id = |s: &String| s.split(' ').next().unwrap().to_owned();
        c.stuck.iter().map(id).collect()
    };
    assert_eq!(ids(&st), ["d-2", "d-11", "d-10"]);
}

#[test]
fn card_names_the_hold_a_stuck_duty_inherits() {
    let mut st = fixture();
    st.duties.get_mut("d-1").unwrap().issuer = "m-2".into();
    st.bus.get_mut("b-1").unwrap().hold = Some(hold("예산 확정"));
    let c = card::build(&st, "m-2", 1_000, None).unwrap();
    assert_eq!(c.stuck, ["d-1 bepo [보류] 예산 확정"]);
}

fn answered(id: &str, duty: Option<&str>, at: Ms) -> Escalation {
    Escalation {
        id: id.into(),
        duty: duty.map(Into::into),
        question: "which\nbranch?".into(),
        status: EscalationStatus::Answered,
        answer: Some("use\n  main".into()),
        answered_at: Some(at),
        closed_at: Some(at),
        ..escalation("d-1")
    }
}

#[test]
fn card_shows_the_newest_answer_on_one_line_after_the_duties() {
    let mut st = fixture();
    let line = |st: &State| {
        let text = card::render(&card::build(st, "m-3", 1_000, None).unwrap());
        assert!(text.lines().count() <= card::MAX_LINES, "{text}");
        let lines: Vec<_> = text.lines().map(str::to_owned).collect();
        let at = lines.iter().position(|l| l.starts_with("답 "));
        if let Some(at) = at {
            let duty = lines
                .iter()
                .rposition(|l| l.starts_with("소임 d-"))
                .unwrap();
            assert!(at > duty, "{text}");
        }
        at.map(|at| lines[at].clone())
    };
    assert_eq!(line(&st), None);
    // An answer about someone else's duty, or to someone else's question.
    let mut other = answered("e-0", None, 9);
    other.from = "m-2".into();
    st.escalations.insert("e-0".into(), other);
    assert_eq!(line(&st), None);

    st.escalations
        .insert("e-1".into(), answered("e-1", Some("d-1"), 5));
    // Whoever sits there since did not give the answer, so no alias.
    let by = format!("{} m-2", st.members["m-2"].title);
    assert_eq!(
        line(&st),
        Some(format!("답 e-1 (소임 d-1, {by}): which branch? → use main"))
    );
    // The human's words, on a question about no duty.
    let mut human = answered("e-2", None, 6);
    human.to = None;
    st.escalations.insert("e-2".into(), human);
    assert_eq!(
        line(&st),
        Some("답 e-2 (대협): which branch? → use main".into())
    );
    // Answered long ago about no duty: the archive has not taken it yet.
    st.escalations.get_mut("e-2").unwrap().answered_at = Some(6);
    let day = 24 * 3_600_000;
    let late = card::build(&st, "m-3", day + 6, None)
        .unwrap()
        .answer
        .unwrap();
    assert!(late.starts_with("e-1"), "{late}");
    // Whoever holds the duty now needs the answer the last assignee got.
    st.escalations.remove("e-2");
    st.escalations.get_mut("e-1").unwrap().from = "m-2".into();
    assert!(line(&st).unwrap().starts_with("답 e-1"));
    st.duties.get_mut("d-1").unwrap().status = DutyStatus::Done;
    assert_eq!(line(&st), None);
}

/// A name with two spaces is another file than the name with one.
#[test]
fn card_keeps_the_spaces_inside_a_path() {
    let mut st = fixture();
    st.duties.get_mut("d-1").unwrap().scope = vec!["src/a  b.rs".into()];
    let text = card::render(&card::build(&st, "m-3", 1_000, None).unwrap());
    assert!(text.contains("범위 src/a  b.rs"), "{text}");
}

#[test]
fn duty_detail_lists_open_and_answered_questions() {
    let mut st = fixture();
    let mut open = escalation("d-1");
    open.id = "e-9".into();
    open.created_at = 9;
    let mut human = answered("e-2", Some("d-1"), 6);
    human.to = None;
    let mut withdrawn = answered("e-3", Some("d-1"), 7);
    withdrawn.status = EscalationStatus::Withdrawn;
    for e in [open, human, withdrawn, answered("e-4", None, 8)] {
        st.escalations.insert(e.id.clone(), e);
    }
    let detail = serde_json::to_value(card::duty_detail(&st, st.duties["d-1"].clone())).unwrap();
    assert_eq!(detail["id"], "d-1");
    assert_eq!(
        detail["questions"],
        serde_json::json!([
            {"id": "e-2", "question": "which\nbranch?", "answer": "use\n  main",
             "answered_by": "대협", "answered_at": 6},
            {"id": "e-9", "question": "may I?", "answer": null,
             "answered_by": null, "answered_at": null},
        ])
    );
}

#[test]
fn stage_first_matching_row() {
    use stage::Stage::*;
    let now = 1_000;
    let stage = |st: &State, seen: Option<Ms>| stage::stage(st, &st.duties["d-1"], now, seen);
    let with = |f: &dyn Fn(&mut State)| {
        let mut st = fixture();
        f(&mut st);
        st
    };
    // 7 진행
    assert_eq!(stage(&fixture(), Some(now)), Working);
    // 6 자리 빔: vacant, pending, or quiet.
    let st = with(&|s| s.members.get_mut("m-3").unwrap().binding.state = BindingState::Vacant);
    assert_eq!(stage(&st, Some(now)), Vacant);
    let st = with(&|s| s.members.get_mut("m-3").unwrap().binding.state = BindingState::Pending);
    assert_eq!(stage(&st, Some(now)), Vacant);
    assert_eq!(
        stage::stage(&fixture(), &fixture().duties["d-1"], 3 * 3_600_000, Some(0)),
        Vacant
    );
    // 5 막힘, 4 수락 대기
    let st = with(&|s| s.duties.get_mut("d-1").unwrap().status = DutyStatus::Blocked);
    assert_eq!(stage(&st, Some(now)), Blocked);
    let st = with(&|s| s.duties.get_mut("d-1").unwrap().status = DutyStatus::Proposed);
    assert_eq!(stage(&st, Some(now)), AwaitingAcceptance);
    // 3 답변 대기 beats 수락 대기
    let st = with(&|s| {
        s.duties.get_mut("d-1").unwrap().status = DutyStatus::Proposed;
        s.escalations.insert("e-1".into(), escalation("d-1"));
    });
    assert_eq!(stage(&st, Some(now)), AwaitingAnswer);
    // 2 보류 beats 답변 대기 and 수락 대기; a bu hold counts too.
    let st = with(&|s| {
        s.duties.get_mut("d-1").unwrap().status = DutyStatus::Proposed;
        s.escalations.insert("e-1".into(), escalation("d-1"));
        s.duties.get_mut("d-1").unwrap().hold = Some(hold("대협 확인"));
    });
    assert_eq!(stage(&st, Some(now)), Held);
    let st = with(&|s| s.bus.get_mut("b-1").unwrap().hold = Some(hold("전체")));
    assert_eq!(stage(&st, Some(now)), Held);
    // 1 종료 beats everything, a hold included.
    for status in [
        DutyStatus::Done,
        DutyStatus::Declined,
        DutyStatus::Cancelled,
        DutyStatus::HandedOff,
    ] {
        let st = with(&|s| {
            let d = s.duties.get_mut("d-1").unwrap();
            d.status = status;
            d.hold = Some(hold("x"));
        });
        assert_eq!(stage(&st, Some(now)), Ended, "{status:?}");
    }
    let st = with(&|s| {
        s.bus.get_mut("b-2").unwrap().status = BuStatus::Cancelled;
        s.duties.get_mut("d-1").unwrap().hold = Some(hold("x"));
    });
    assert_eq!(stage(&st, Some(now)), Ended);
}

#[test]
fn card_keeps_holds_under_truncation() {
    let mut st = fixture();
    for i in 2..=5 {
        let mut d = st.duties["d-1"].clone();
        d.id = format!("d-{i}");
        st.duties.insert(d.id.clone(), d);
    }
    st.duties.get_mut("d-4").unwrap().hold = Some(hold("디자인 확정 후"));
    st.duties.get_mut("d-5").unwrap().hold = Some(hold("대협이 풀 때까지"));
    let text = card::render(&card::build(&st, "m-3", 1_000, Some(1_000)).unwrap());
    assert!(text.contains("보류: 소임 d-4 — 디자인 확정 후"), "{text}");
    assert!(text.contains("보류: 소임 d-5 — 대협이 풀 때까지"), "{text}");
    assert!(text.lines().count() <= MAX_LINES);
    // Five holds, a cancel and an open escalation at once.
    for i in 1..=5 {
        st.duties.get_mut(&format!("d-{i}")).unwrap().hold = Some(hold(&format!("조건 {i}")));
    }
    let mut cancelled = st.duties["d-1"].clone();
    cancelled.id = "d-9".into();
    cancelled.status = DutyStatus::Cancelled;
    cancelled.updated_at = 900;
    st.duties.insert("d-9".into(), cancelled);
    st.escalations.insert("e-1".into(), escalation("d-1"));
    let text = card::render(&card::build(&st, "m-3", 1_000, Some(1_000)).unwrap());
    assert_eq!(text.matches("보류: 소임").count(), 3, "{text}");
    assert!(text.contains("보류 +2"), "{text}");
    assert!(text.contains("취소: 소임 d-9 취소됨"), "{text}");
    assert!(text.contains("escalation: e-1"), "{text}");
    assert!(text.lines().count() <= MAX_LINES, "{text}");
}

#[test]
fn inferred_root_grant_render() {
    let mut st = fixture();
    let grant = |strength| Grant {
        id: "g-1".into(),
        team: "t-1".into(),
        grantor: None,
        grantee: "m-1".into(),
        verbs: Verb::ALL.into_iter().collect(),
        scope: vec!["**".into(), "res:**".into()],
        status: GrantStatus::Active,
        evidence: Some(Evidence {
            strength,
            ..hold("x").evidence
        }),
        created_at: 0,
    };
    st.grants.insert("g-1".into(), grant(Strength::Inferred));
    let text = card::render(&card::build(&st, "m-3", 1_000, Some(1_000)).unwrap());
    assert!(
        text.contains("대협 → 가절월(추론)을 받은 대장군 gapu"),
        "{text}"
    );
    st.grants.insert("g-1".into(), grant(Strength::Explicit));
    let text = card::render(&card::build(&st, "m-3", 1_000, Some(1_000)).unwrap());
    assert!(text.contains("대협 → 가절월을 받은 대장군 gapu"), "{text}");
}
