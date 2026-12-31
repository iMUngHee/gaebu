mod common;

use gaebu::{
    Reason, authz,
    model::*,
    ops::{self, DutySpec, SeedSpec},
};

fn setup() -> (State, Actor, Actor, Actor) {
    let mut st = State::default();
    ops::dev_seed(
        &mut st,
        10,
        &SeedSpec {
            team: "test".into(),
            project: "project".into(),
            commander_alias: "root".into(),
            commander_session: Some("root-session".into()),
            commander_tool: Some(Tool::Codex),
            members: vec![
                (
                    "child".into(),
                    Some("child-session".into()),
                    Some(Tool::Codex),
                ),
                (
                    "other".into(),
                    Some("other-session".into()),
                    Some(Tool::Codex),
                ),
            ],
        },
    )
    .unwrap();
    let actor = |session: &str| Actor {
        member: authz::member_for_session(&st, session).unwrap().id.clone(),
        session_id: session.into(),
    };
    let a = actor("root-session");
    let b = actor("child-session");
    let c = actor("other-session");
    (st, a, b, c)
}
fn scope() -> Vec<String> {
    vec!["src/**".into()]
}
/// A bu headed by `head` below `parent`, itself below the commander's bu.
/// `bu_open` refuses to make one; a state written before that limit can
/// still hold them, and closing or cancelling them has to keep working.
fn legacy_bu_below(s: &mut State, parent: &str, head: &str) -> String {
    let id = format!("b-legacy-{}", s.bus.len());
    let superior = s.bus[parent].head.clone();
    s.bus.insert(
        id.clone(),
        Bu {
            id: id.clone(),
            team: s.members[head].team.clone(),
            parent: Some(parent.into()),
            name: id.clone(),
            head: head.into(),
            status: BuStatus::Open,
            created_at: 13,
            hold: None,
        },
    );
    let member = s.members.get_mut(head).unwrap();
    member.bu = id.clone();
    member.superior = Some(superior);
    id
}
fn spec() -> DutySpec {
    DutySpec {
        intent: "why".into(),
        outcome: "deliver".into(),
        scope: scope(),
        done_criteria: "tests pass".into(),
        ..Default::default()
    }
}
fn accept(st: &mut State, a: &Actor, b: &Actor) -> String {
    let id = ops::duty_issue(st, 20, a, &b.member, spec()).unwrap().ids[0].clone();
    ops::duty_respond(st, 21, b, &id, Some(1), true, None).unwrap();
    id
}
fn ev(seq: u64) -> Evidence {
    Evidence {
        session_id: "user".into(),
        prompt_seq: seq,
        sha256: format!("hash{seq}"),
        attest: Attest::Fixture,
        quote: "user instruction".into(),
        at: seq,
        strength: Default::default(),
    }
}

#[test]
fn delegation_cannot_widen_verbs() {
    let (mut s, a, b, c) = setup();
    ops::grant(&mut s, 11, &a, &b.member, &[Verb::Assign], &scope()).unwrap();
    s.members.get_mut(&c.member).unwrap().superior = Some(b.member.clone());
    assert_eq!(
        ops::grant(&mut s, 13, &b, &c.member, &[Verb::Open], &scope())
            .unwrap_err()
            .reason,
        Reason::NoGrant
    );
}
fn s_bu(a: &Actor, s: &State) -> String {
    s.members[&a.member].bu.clone()
}
#[test]
fn delegation_cannot_widen_scope() {
    let (mut s, a, b, _) = setup();
    ops::grant(&mut s, 11, &a, &b.member, &[Verb::Assign], &scope()).unwrap();
    assert_eq!(
        authz::require(&s, &b.member, Verb::Assign, &["docs/**".into()])
            .unwrap_err()
            .reason,
        Reason::OutOfScope
    );
}
#[test]
fn open_requires_explicit_grant() {
    let (mut s, a, b, c) = setup();
    ops::grant(&mut s, 11, &a, &b.member, &[Verb::Assign], &scope()).unwrap();
    assert_eq!(
        ops::bu_open(&mut s, 12, &b, &c.member, None, &[], &scope())
            .unwrap_err()
            .reason,
        Reason::NoGrant
    );
}
#[test]
fn dismissed_issuer_revokes_downstream() {
    let (mut s, a, b, c) = setup();
    ops::grant(&mut s, 11, &a, &b.member, &[Verb::Assign], &scope()).unwrap();
    s.members.get_mut(&c.member).unwrap().superior = Some(b.member.clone());
    ops::grant(&mut s, 12, &b, &c.member, &[Verb::Assign], &scope()).unwrap();
    assert!(authz::require(&s, &c.member, Verb::Assign, &scope()).is_ok());
    s.members.get_mut(&b.member).unwrap().status = MemberStatus::Dismissed;
    assert!(authz::effective_grants(&s, &c.member).is_empty());
}
#[test]
fn cancelled_team_revokes_all() {
    let (mut s, a, _, _) = setup();
    let t = s.members[&a.member].team.clone();
    ops::root_cancel_team(&mut s, 30, &ev(30), &t).unwrap();
    assert!(authz::effective_grants(&s, &a.member).is_empty());
    assert_eq!(
        authz::check_actor(&s, &a).unwrap_err().reason,
        Reason::Cancelled
    );
}
#[test]
fn superior_cycle_rejected() {
    let (mut s, a, b, _) = setup();
    let bu = ops::bu_open(&mut s, 11, &a, &b.member, None, &[Verb::Reassign], &scope())
        .unwrap()
        .ids[0]
        .clone();
    assert_eq!(
        ops::member_move(&mut s, 12, &a, &a.member, &bu)
            .unwrap_err()
            .reason,
        Reason::Conflict
    );
}
#[test]
fn pending_binding_confirms_on_target_hook() {
    let mut s = State::default();
    ops::root_appoint(&mut s, 1, &ev(1), "alias", None, "project", None).unwrap();
    assert_eq!(
        ops::confirm_binding(&mut s, 2, "target", Tool::Codex, "wrong").unwrap(),
        None
    );
    let id = ops::confirm_binding(&mut s, 3, "target", Tool::Codex, "alias")
        .unwrap()
        .unwrap();
    assert!(
        authz::check_actor(
            &s,
            &Actor {
                member: id,
                session_id: "target".into()
            }
        )
        .is_ok()
    );
}
#[test]
fn other_session_is_stale_binding() {
    let (s, mut a, _, _) = setup();
    a.session_id = "stranger".into();
    assert_eq!(
        authz::check_actor(&s, &a).unwrap_err().reason,
        Reason::StaleBinding
    );
}
#[test]
fn rebind_requires_reassign() {
    let (mut s, _, b, c) = setup();
    assert_eq!(
        ops::member_rebind(&mut s, 12, &b, &c.member, "new")
            .unwrap_err()
            .reason,
        Reason::NoGrant
    );
}
#[test]
fn cancel_blocks_issue_accept_lease() {
    let (mut s, a, b, _) = setup();
    ops::bu_open(&mut s, 11, &a, &b.member, None, &[], &scope()).unwrap();
    let d = ops::duty_issue(&mut s, 20, &a, &b.member, spec())
        .unwrap()
        .ids[0]
        .clone();
    let bu = s_bu(&b, &s);
    ops::bu_cancel(&mut s, 21, &a, &bu, "stop").unwrap();
    assert_eq!(
        ops::duty_issue(&mut s, 22, &a, &b.member, spec())
            .unwrap_err()
            .reason,
        Reason::Cancelled
    );
    assert_eq!(
        ops::duty_respond(&mut s, 22, &b, &d, None, true, None)
            .unwrap_err()
            .reason,
        Reason::Cancelled
    );
    assert_eq!(
        ops::lease_acquire(&mut s, 22, &b, "src/a", LeaseMode::Exclusive, None, "work")
            .unwrap_err()
            .reason,
        Reason::Cancelled
    );
}
#[test]
fn vacant_releases_exclusive_leases() {
    let (mut s, a, b, _) = setup();
    accept(&mut s, &a, &b);
    ops::lease_acquire(&mut s, 22, &b, "src/a", LeaseMode::Exclusive, None, "work").unwrap();
    ops::mark_vacant(&mut s, 23, &b.member, "pager_gone").unwrap();
    assert!(s.leases.is_empty());
    assert_eq!(
        authz::check_actor(&s, &b).unwrap_err().reason,
        Reason::StaleBinding
    );
}
#[test]
fn exclusive_conflict_leased_by() {
    let (mut s, a, b, c) = setup();
    accept(&mut s, &a, &b);
    accept(&mut s, &a, &c);
    ops::lease_acquire(&mut s, 22, &b, "src/**", LeaseMode::Exclusive, None, "work").unwrap();
    assert_eq!(
        ops::lease_acquire(&mut s, 23, &c, "src/a", LeaseMode::Shared, None, "work")
            .unwrap_err()
            .reason,
        Reason::LeasedBy
    );
    assert!(
        ops::lease_acquire(&mut s, 23, &c, "src2/a", LeaseMode::Exclusive, None, "work").is_err()
    );
}

fn cross_team_setup() -> (State, Actor, Actor, String, String) {
    let (mut st, a, b, _) = setup();
    accept(&mut st, &a, &b);
    ops::dev_seed(
        &mut st,
        10,
        &SeedSpec {
            team: "second".into(),
            project: "project".into(),
            commander_alias: "second-root".into(),
            commander_session: Some("second-root".into()),
            commander_tool: Some(Tool::Codex),
            members: vec![(
                "second-worker".into(),
                Some("second-worker".into()),
                Some(Tool::Codex),
            )],
        },
    )
    .unwrap();
    let root = Actor {
        member: authz::member_for_session(&st, "second-root")
            .unwrap()
            .id
            .clone(),
        session_id: "second-root".into(),
    };
    let worker = Actor {
        member: authz::member_for_session(&st, "second-worker")
            .unwrap()
            .id
            .clone(),
        session_id: "second-worker".into(),
    };
    accept(&mut st, &root, &worker);
    let one = st.members[&b.member].team.clone();
    let two = st.members[&worker.member].team.clone();
    (st, b, worker, one, two)
}

#[test]
fn cross_team_lease_same_project_conflict_names_owner_team() {
    for (first, second) in [
        (LeaseMode::Exclusive, LeaseMode::Exclusive),
        (LeaseMode::Exclusive, LeaseMode::Shared),
        (LeaseMode::Shared, LeaseMode::Exclusive),
    ] {
        let (mut st, one, two, first_team, _) = cross_team_setup();
        ops::lease_acquire(&mut st, 30, &one, "src/**", first, None, "work").unwrap();
        let error =
            ops::lease_acquire(&mut st, 31, &two, "src/a", second, None, "work").unwrap_err();
        assert_eq!(error.reason, Reason::LeasedBy);
        assert!(error.message.contains(&st.teams[&first_team].name));
        assert!(error.message.contains(&first_team));
        assert!(ops::lease_acquire(&mut st, 32, &two, "src/other", second, None, "work").is_err());
    }
}

#[test]
fn cross_team_lease_shared_and_nonoverlapping_keys_are_allowed() {
    let (mut st, one, two, _, _) = cross_team_setup();
    ops::lease_acquire(&mut st, 30, &one, "src/a", LeaseMode::Shared, None, "read").unwrap();
    ops::lease_acquire(&mut st, 31, &two, "src/a", LeaseMode::Shared, None, "read").unwrap();
    ops::lease_acquire(
        &mut st,
        32,
        &two,
        "src/b",
        LeaseMode::Exclusive,
        None,
        "write",
    )
    .unwrap();
}

#[test]
fn cross_team_lease_different_empty_projects_and_cancelled_teams_are_independent() {
    for (first_project, second_project, status) in [
        ("project", "other", TeamStatus::Active),
        ("", "project", TeamStatus::Active),
        ("project", "", TeamStatus::Active),
        ("", "", TeamStatus::Active),
        ("project", "project", TeamStatus::Cancelled),
    ] {
        let (mut st, one, two, first_team, second_team) = cross_team_setup();
        st.teams.get_mut(&first_team).unwrap().project = first_project.into();
        st.teams.get_mut(&second_team).unwrap().project = second_project.into();
        ops::lease_acquire(
            &mut st,
            30,
            &one,
            "src/a",
            LeaseMode::Exclusive,
            None,
            "write",
        )
        .unwrap();
        st.teams.get_mut(&first_team).unwrap().status = status;
        ops::lease_acquire(
            &mut st,
            31,
            &two,
            "src/a",
            LeaseMode::Exclusive,
            None,
            "write",
        )
        .unwrap();
    }
}
#[test]
fn ttl_expiry_allows_acquire() {
    let (mut s, a, b, c) = setup();
    accept(&mut s, &a, &b);
    accept(&mut s, &a, &c);
    ops::lease_acquire(
        &mut s,
        22,
        &b,
        "src/a",
        LeaseMode::Exclusive,
        Some(10),
        "work",
    )
    .unwrap();
    assert!(
        ops::lease_acquire(&mut s, 32, &c, "src/a", LeaseMode::Exclusive, None, "work").is_ok()
    );
}
#[test]
fn arbitrate_force_release() {
    let (mut s, a, b, c) = setup();
    accept(&mut s, &a, &b);
    let id = ops::lease_acquire(&mut s, 22, &b, "src/a", LeaseMode::Exclusive, None, "work")
        .unwrap()
        .ids[0]
        .clone();
    assert_eq!(
        ops::lease_force_release(&mut s, 23, &c, &id, "dispute")
            .unwrap_err()
            .reason,
        Reason::NoGrant
    );
    ops::lease_force_release(&mut s, 24, &a, &id, "dispute").unwrap();
    assert!(s.leases.is_empty());
}
#[test]
fn lease_requires_duty_scope() {
    let (mut s, _, b, _) = setup();
    assert_eq!(
        ops::lease_acquire(&mut s, 22, &b, "src/a", LeaseMode::Exclusive, None, "work")
            .unwrap_err()
            .reason,
        Reason::OutOfScope
    );
}
#[test]
fn same_prompt_multi_target_idempotent() {
    let mut s = State::default();
    let e = ev(1);
    ops::root_appoint(&mut s, 1, &e, "root", None, "p", None).unwrap();
    ops::root_assign(&mut s, 2, &e, &["a".into(), "b".into()], "root").unwrap();
    let n = s.next_id;
    ops::root_assign(&mut s, 2, &e, &["a".into(), "b".into()], "root").unwrap();
    assert_eq!(s.members.len(), 3);
    assert_eq!(s.next_id, n);
}
#[test]
fn scoped_verbs_cannot_be_delegated_over_no_scope() {
    let (mut s, a, b, _) = setup();
    for r in [
        ops::bu_open(&mut s, 11, &a, &b.member, None, &[Verb::Assign], &[]),
        ops::grant(&mut s, 11, &a, &b.member, &[Verb::Arbitrate], &[]),
    ] {
        let e = r.unwrap_err();
        assert_eq!(e.reason, Reason::InvalidArgument);
        assert!(e.message.contains("need a scope"), "{}", e.message);
    }
    // Verbs that also work unscoped still delegate without one.
    ops::bu_open(
        &mut s,
        12,
        &a,
        &b.member,
        None,
        &[Verb::Open, Verb::Reassign],
        &[],
    )
    .unwrap();
}

#[test]
fn missing_grant_names_the_verb_and_requested_scope() {
    let (s, _, b, _) = setup();
    let requested = ["Src/**".into(), "res:Cargo".into()];
    let err = authz::require(&s, &b.member, Verb::Assign, &requested).unwrap_err();
    assert_eq!(err.reason, Reason::NoGrant);
    assert_eq!(err.message, "missing assign grant for src/**, res:cargo");
    let err = authz::require(&s, &b.member, Verb::Open, &[]).unwrap_err();
    assert_eq!(err.reason, Reason::NoGrant);
    assert_eq!(err.message, "missing open grant");
}

#[test]
fn scope_refusals_say_what_is_allowed() {
    let (mut s, a, b, c) = setup();
    let msg = |r: Result<ops::Outcome, gaebu::Error>| {
        let e = r.unwrap_err();
        (e.reason, e.message)
    };
    // No accepted duty at all.
    let (reason, text) = msg(ops::lease_acquire(
        &mut s,
        11,
        &b,
        "src/a",
        LeaseMode::Exclusive,
        None,
        "w",
    ));
    assert_eq!(reason, Reason::OutOfScope);
    assert!(text.contains("no accepted duty"), "{text}");
    // A bare path is one file, not a directory.
    let bare = DutySpec {
        scope: vec!["src".into()],
        ..spec()
    };
    let d = ops::duty_issue(&mut s, 12, &a, &b.member, bare)
        .unwrap()
        .ids[0]
        .clone();
    ops::duty_respond(&mut s, 13, &b, &d, Some(1), true, None).unwrap();
    let (reason, text) = msg(ops::lease_acquire(
        &mut s,
        14,
        &b,
        "src/a.rs",
        LeaseMode::Exclusive,
        None,
        "w",
    ));
    assert_eq!(reason, Reason::OutOfScope);
    assert!(text.contains("src/a.rs not within src"), "{text}");
    assert!(text.contains("its directory is `src/**`"), "{text}");
    // A grant refusal names the verb and both sides.
    ops::grant(&mut s, 15, &a, &b.member, &[Verb::Assign], &scope()).unwrap();
    s.members.get_mut(&c.member).unwrap().superior = Some(b.member.clone());
    let wide = DutySpec {
        scope: vec!["docs/x.md".into()],
        ..spec()
    };
    let (reason, text) = msg(ops::duty_issue(&mut s, 16, &b, &c.member, wide));
    assert_eq!(reason, Reason::OutOfScope);
    assert!(
        text.contains("scope exceeds assign grant: docs/x.md not within src/**"),
        "{text}"
    );
    // A malformed pattern says what the grammar is.
    let glob = DutySpec {
        scope: vec!["src/*.rs".into()],
        ..spec()
    };
    let (reason, text) = msg(ops::duty_issue(&mut s, 17, &a, &b.member, glob));
    assert_eq!(reason, Reason::InvalidScope);
    assert!(text.contains("a directory as src/**"), "{text}");
    // An unscoped duty is allowed, with a warning.
    let none = DutySpec {
        scope: vec![],
        ..spec()
    };
    let out = ops::duty_issue(&mut s, 18, &a, &b.member, none).unwrap();
    assert!(out.summary.contains("no scope"), "{}", out.summary);
}
#[test]
fn explicit_reappoint_confirms_an_inferred_seat() {
    let explicit = |seq: u64| Evidence {
        strength: Strength::Explicit,
        quote: "너 가절월 맞아".into(),
        ..ev(seq)
    };
    let mut s = State::default();
    let first = ops::root_appoint(&mut s, 1, &ev(1), "root", Some("t"), "p", None).unwrap();
    let mid = first.ids[0].clone();
    assert_eq!(gaebu::card::root_title(&s, &mid), "가절월(추론)");

    // Inferred words again: still the old refusal, and no downgrade path.
    assert_eq!(
        ops::root_appoint(&mut s, 2, &ev(2), "root", None, "p", None)
            .unwrap_err()
            .reason,
        Reason::Conflict
    );
    // Another team's name is a different appointment.
    assert_eq!(
        ops::root_appoint(&mut s, 3, &explicit(3), "root", Some("other"), "p", None)
            .unwrap_err()
            .reason,
        Reason::Conflict
    );
    // Evidence not newer than the appointment's cannot confirm it.
    let mut stale = explicit(4);
    stale.at = 1;
    assert_eq!(
        ops::root_appoint(&mut s, 4, &stale, "root", None, "p", None)
            .unwrap_err()
            .reason,
        Reason::NoUserEvidence
    );

    let (members, grants, records) = (s.members.len(), s.grants.len(), s.records.len());
    let done = ops::root_appoint(&mut s, 5, &explicit(5), "root", None, "p", None).unwrap();
    assert_eq!(done.summary, "appointment confirmed explicitly");
    assert_eq!(done.ids, first.ids);
    assert_eq!((s.members.len(), s.grants.len()), (members, grants));
    assert_eq!(gaebu::card::root_title(&s, &mid), "가절월");
    let note = &s.records[records..];
    assert_eq!(note.len(), 1);
    assert!(
        note[0].text.contains("was inferred: user instruction"),
        "{}",
        note[0].text
    );

    // The same prompt again is idempotent; a later explicit one is a no-op.
    let retry = ops::root_appoint(&mut s, 6, &explicit(5), "root", None, "p", None).unwrap();
    assert_eq!(retry.summary, "already appointed");
    let again = ops::root_appoint(&mut s, 7, &explicit(7), "root", None, "p", None).unwrap();
    assert_eq!(again.summary, "already appointed explicitly");
    assert_eq!(s.records.len(), records + 1);
}
#[test]
fn dismiss_requires_newer_evidence() {
    let mut s = State::default();
    ops::root_appoint(&mut s, 1, &ev(1), "root", None, "p", None).unwrap();
    assert_eq!(
        ops::root_dismiss(&mut s, 2, &ev(1), "root")
            .unwrap_err()
            .reason,
        Reason::NoUserEvidence
    );
    ops::root_dismiss(&mut s, 3, &ev(3), "root").unwrap();
}
#[test]
fn title_change_does_not_change_authority() {
    let (mut s, a, b, _) = setup();
    let grants = s.grants.clone();
    ops::title_set(&mut s, 11, &a, &b.member, "대장군").unwrap();
    assert_eq!(s.grants, grants);
    assert!(authz::effective_grants(&s, &b.member).is_empty());
}
#[test]
fn duty_cas_and_escalation_flow() {
    let (mut s, a, b, _) = setup();
    let d = accept(&mut s, &a, &b);
    assert_eq!(
        ops::duty_amend(&mut s, 22, &a, &d, 1, spec())
            .unwrap_err()
            .reason,
        Reason::Conflict
    );
    let e = ops::escalate(&mut s, 23, &b, Some(&d), "decision?")
        .unwrap()
        .ids[0]
        .clone();
    ops::escalation_answer(&mut s, 24, &a, &e, "proceed").unwrap();
    assert_eq!(s.escalations[&e].answer.as_deref(), Some("proceed"));
    ops::duty_progress(&mut s, 25, &b, &d, DutyStatus::Done, Some("tested")).unwrap();
    assert_eq!(s.duties[&d].status, DutyStatus::Done);
    assert!(!s.outbox.is_empty());
}

#[test]
fn concurrent_cancel_vs_issue_is_serialized() {
    use gaebu::store::Store;
    use std::{
        sync::{Arc, Barrier},
        time::Duration,
    };
    let home = std::env::temp_dir().join(format!("gaebu-cancel-race-{}", std::process::id()));
    let _cleanup = common::RemoveOnDrop(home.clone());
    std::fs::create_dir_all(&home).unwrap();
    for n in 0..100 {
        let path = home.join(n.to_string());
        let store = Store::open(&path).unwrap();
        let (mut s, a, b, _) = setup();
        let bu = ops::bu_open(&mut s, 11, &a, &b.member, None, &[], &scope())
            .unwrap()
            .ids[0]
            .clone();
        store
            .transact(Duration::from_secs(1), |state| {
                *state = s;
                Ok(())
            })
            .unwrap();
        let gate = Arc::new(Barrier::new(2));
        std::thread::scope(|threads| {
            let gate2 = gate.clone();
            let path2 = &path;
            let a2 = &a;
            let b2 = &b;
            threads.spawn(move || {
                gate2.wait();
                let r = Store::open(path2)
                    .unwrap()
                    .transact(Duration::from_secs(5), |s| {
                        ops::duty_issue(s, 30, a2, &b2.member, spec())
                    });
                if let Err(e) = r {
                    assert_eq!(e.reason, Reason::Cancelled);
                }
            });
            gate.wait();
            store
                .transact(Duration::from_secs(5), |s| {
                    ops::bu_cancel(s, 30, &a, &bu, "cancel")
                })
                .unwrap();
        });
        let state = store.read().unwrap();
        assert!(
            state
                .duties
                .values()
                .all(|d| d.status == DutyStatus::Cancelled)
        );
    }
}

#[test]
fn revoked_parent_grant_invalidates_child_without_binding_authority() {
    let (mut s, a, b, c) = setup();
    let g = ops::grant(&mut s, 11, &a, &b.member, &[Verb::Assign], &scope())
        .unwrap()
        .ids[0]
        .clone();
    s.members.get_mut(&c.member).unwrap().superior = Some(b.member.clone());
    ops::grant(&mut s, 12, &b, &c.member, &[Verb::Assign], &scope()).unwrap();
    ops::mark_vacant(&mut s, 13, &b.member, "pager_gone").unwrap();
    assert!(authz::require(&s, &c.member, Verb::Assign, &scope()).is_ok());
    ops::revoke(&mut s, 14, &a, &g).unwrap();
    assert!(authz::effective_grants(&s, &c.member).is_empty());
}

#[test]
fn actor_pending_dismissed_and_missing_refusals() {
    let (mut s, _, b, _) = setup();
    s.members.get_mut(&b.member).unwrap().binding.state = BindingState::Pending;
    assert_eq!(
        authz::check_actor(&s, &b).unwrap_err().reason,
        Reason::Pending
    );
    s.members.get_mut(&b.member).unwrap().status = MemberStatus::Dismissed;
    assert_eq!(
        authz::check_actor(&s, &b).unwrap_err().reason,
        Reason::NotMember
    );
    assert_eq!(
        authz::check_actor(
            &s,
            &Actor {
                member: "absent".into(),
                session_id: "x".into()
            }
        )
        .unwrap_err()
        .reason,
        Reason::NotMember
    );
}

#[test]
fn grant_missing_cross_team_and_cyclic_lineage_fail_closed() {
    let (mut s, a, b, c) = setup();
    let g = ops::grant(&mut s, 11, &a, &b.member, &[Verb::Assign], &scope())
        .unwrap()
        .ids[0]
        .clone();
    s.grants.get_mut(&g).unwrap().grantor = Some(c.member.clone());
    assert!(authz::effective_grants(&s, &b.member).is_empty());
    s.grants.get_mut(&g).unwrap().grantor = Some(a.member.clone());
    s.members.get_mut(&b.member).unwrap().team = "foreign".into();
    assert!(authz::effective_grants(&s, &b.member).is_empty());
    s.members.get_mut(&b.member).unwrap().team = s.members[&a.member].team.clone();
    s.grants.get_mut(&g).unwrap().grantor = Some(b.member.clone());
    assert!(authz::effective_grants(&s, &b.member).is_empty());
    s.members.get_mut(&b.member).unwrap().superior = Some(c.member.clone());
    s.members.get_mut(&c.member).unwrap().superior = Some(b.member.clone());
    assert!(!authz::is_below(&s, &a.member, &b.member));
}

#[test]
fn cancelled_or_missing_ancestor_bu_is_rejected() {
    let (mut s, a, b, _) = setup();
    let bu = ops::bu_open(&mut s, 11, &a, &b.member, None, &[Verb::Assign], &scope())
        .unwrap()
        .ids[0]
        .clone();
    let root = s.members[&a.member].bu.clone();
    s.bus.get_mut(&root).unwrap().status = BuStatus::Cancelled;
    assert!(authz::bu_cancelled(&s, &bu));
    assert!(authz::effective_grants(&s, &b.member).is_empty());
    assert!(authz::bu_cancelled(&s, "missing"));
    s.bus.get_mut(&root).unwrap().status = BuStatus::Open;
    s.bus.get_mut(&bu).unwrap().parent = Some(bu.clone());
    assert!(authz::bu_cancelled(&s, &bu));
}

#[test]
fn grant_covers_all_patterns_and_resources_separately() {
    let (mut s, a, b, _) = setup();
    let both = vec!["src/**".into(), "res:gpu".into()];
    ops::grant(&mut s, 11, &a, &b.member, &[Verb::Assign], &both).unwrap();
    authz::require(
        &s,
        &b.member,
        Verb::Assign,
        &["src/a".into(), "res:gpu".into()],
    )
    .unwrap();
    assert_eq!(
        authz::require(
            &s,
            &b.member,
            Verb::Assign,
            &["src/a".into(), "res:cpu".into()]
        )
        .unwrap_err()
        .reason,
        Reason::OutOfScope
    );
    assert_eq!(
        authz::require(
            &s,
            &b.member,
            Verb::Assign,
            &["src/a".into(), "../bad".into()]
        )
        .unwrap_err()
        .reason,
        Reason::InvalidScope
    );
}

#[test]
fn lease_shared_overlap_is_allowed_and_rebind_invalidates_old_session() {
    let (mut s, a, b, c) = setup();
    accept(&mut s, &a, &b);
    accept(&mut s, &a, &c);
    ops::lease_acquire(
        &mut s,
        22,
        &b,
        "src/**",
        LeaseMode::Shared,
        Some(1_000),
        "read",
    )
    .unwrap();
    ops::lease_acquire(&mut s, 22, &c, "src/a", LeaseMode::Shared, None, "read").unwrap();
    ops::member_rebind(&mut s, 23, &a, &b.member, "new-alias").unwrap();
    assert!(!s.leases.values().any(|l| l.holder == b.member));
    ops::confirm_binding(&mut s, 24, "new-session", Tool::Codex, "new-alias").unwrap();
    assert_eq!(
        authz::check_actor(&s, &b).unwrap_err().reason,
        Reason::StaleBinding
    );
}

#[test]
fn quiet_after_no_sighting() {
    let (s, a, _, _) = setup();
    let card = gaebu::card::build(&s, &a.member, 7_200_001, Some(0)).unwrap();
    assert_eq!(card.binding, "quiet");
    assert!(authz::check_actor(&s, &a).is_ok());
}

#[test]
fn root_grant_needs_evidence_and_commander_seat() {
    let (mut s, a, b, _) = setup();
    let root = s
        .grants
        .values()
        .find(|g| g.grantee == a.member)
        .unwrap()
        .id
        .clone();
    let evidence = s.grants[&root].evidence.clone();
    s.grants.get_mut(&root).unwrap().evidence = None;
    assert!(authz::effective_grants(&s, &a.member).is_empty());
    s.grants.get_mut(&root).unwrap().evidence = evidence;
    s.grants.get_mut(&root).unwrap().grantee = b.member.clone();
    assert!(authz::effective_grants(&s, &b.member).is_empty());
}

#[test]
fn grant_revalidates_own_status_team_and_cancelled_bu() {
    let (mut s, a, b, _) = setup();
    let id = ops::grant(&mut s, 11, &a, &b.member, &[Verb::Assign], &scope())
        .unwrap()
        .ids[0]
        .clone();
    s.grants.get_mut(&id).unwrap().status = GrantStatus::Revoked;
    assert!(authz::effective_grants(&s, &b.member).is_empty());
    s.grants.get_mut(&id).unwrap().status = GrantStatus::Active;
    s.members.get_mut(&b.member).unwrap().status = MemberStatus::Dismissed;
    assert!(authz::effective_grants(&s, &b.member).is_empty());
    s.members.get_mut(&b.member).unwrap().status = MemberStatus::Active;
    let oldteam = s.members[&b.member].team.clone();
    s.members.get_mut(&b.member).unwrap().team = "foreign".into();
    assert!(authz::effective_grants(&s, &b.member).is_empty());
    s.members.get_mut(&b.member).unwrap().team = oldteam;
    let bu = ops::bu_open(&mut s, 12, &a, &b.member, None, &[Verb::Assign], &scope())
        .unwrap()
        .ids[0]
        .clone();
    s.bus.get_mut(&bu).unwrap().status = BuStatus::Cancelled;
    assert!(authz::effective_grants(&s, &b.member).is_empty());
}

#[test]
fn persisted_delegation_is_revalidated_against_issuers_own_scope() {
    let (mut s, a, b, c) = setup();
    ops::grant(&mut s, 11, &a, &b.member, &[Verb::Assign], &scope()).unwrap();
    s.members.get_mut(&c.member).unwrap().superior = Some(b.member.clone());
    let id = ops::grant(&mut s, 12, &b, &c.member, &[Verb::Assign], &scope())
        .unwrap()
        .ids[0]
        .clone();
    s.grants.get_mut(&id).unwrap().scope = vec!["docs/**".into()];
    assert!(authz::effective_grants(&s, &c.member).is_empty());
    s.grants.get_mut(&id).unwrap().scope = scope();
    s.grants.get_mut(&id).unwrap().verbs.insert(Verb::Open);
    assert!(authz::effective_grants(&s, &c.member).is_empty());
}

#[test]
fn empty_delegation_has_no_effective_authority() {
    let (mut s, a, b, _) = setup();
    let id = ops::grant(&mut s, 11, &a, &b.member, &[Verb::Assign], &scope())
        .unwrap()
        .ids[0]
        .clone();
    s.grants.get_mut(&id).unwrap().verbs.clear();
    assert!(authz::effective_grants(&s, &b.member).is_empty());
}

#[test]
fn session_lookup_prefers_current_binding_after_dismissal() {
    let (mut s, a, mut b, _) = setup();
    let mut old = s.members.remove(&b.member).unwrap();
    old.id = "m-0".into();
    b.member = old.id.clone();
    s.members.insert(old.id.clone(), old);
    ops::root_dismiss(&mut s, 30, &ev(30), "child").unwrap();
    let bu = s.members[&a.member].bu.clone();
    let id = ops::member_add(&mut s, 31, &a, &bu, "replacement", None)
        .unwrap()
        .ids[0]
        .clone();
    ops::confirm_binding(&mut s, 32, "child-session", Tool::Codex, "replacement").unwrap();
    assert_eq!(
        authz::member_for_session(&s, "child-session").unwrap().id,
        id
    );
    assert_eq!(
        authz::check_actor(&s, &b).unwrap_err().reason,
        Reason::NotMember
    );
}

#[test]
fn root_grant_does_not_cross_team_membership() {
    let (mut s, a, _, _) = setup();
    s.members.get_mut(&a.member).unwrap().team = "other-team".into();
    assert!(authz::effective_grants(&s, &a.member).is_empty());
}

#[test]
fn lease_cannot_borrow_another_members_accepted_duty() {
    let (mut s, a, b, c) = setup();
    accept(&mut s, &a, &b);
    assert_eq!(
        ops::lease_acquire(&mut s, 22, &c, "src/a", LeaseMode::Exclusive, None, "work")
            .unwrap_err()
            .reason,
        Reason::OutOfScope
    );
    ops::duty_issue(&mut s, 23, &a, &c.member, spec()).unwrap();
    assert_eq!(
        ops::lease_acquire(&mut s, 24, &c, "src/a", LeaseMode::Exclusive, None, "work")
            .unwrap_err()
            .reason,
        Reason::OutOfScope
    );
}

#[test]
fn lease_cannot_reuse_duty_from_cancelled_bu_after_move() {
    let (mut s, a, b, c) = setup();
    let root = s.members[&a.member].bu.clone();
    let child = ops::bu_open(&mut s, 11, &a, &b.member, None, &[], &scope())
        .unwrap()
        .ids[0]
        .clone();
    ops::member_move(&mut s, 12, &a, &c.member, &child).unwrap();
    accept(&mut s, &a, &c);
    ops::member_move(&mut s, 22, &a, &c.member, &root).unwrap();
    ops::bu_cancel(&mut s, 23, &a, &child, "stop").unwrap();
    assert_eq!(
        ops::lease_acquire(&mut s, 24, &c, "src/a", LeaseMode::Exclusive, None, "work")
            .unwrap_err()
            .reason,
        Reason::OutOfScope
    );
}

#[test]
fn bu_cancel_checks_descendant_duty_scopes() {
    let (mut s, a, b, c) = setup();
    let bu = ops::bu_open(
        &mut s,
        11,
        &a,
        &b.member,
        None,
        &[Verb::Open, Verb::Cancel],
        &scope(),
    )
    .unwrap()
    .ids[0]
        .clone();
    ops::member_move(&mut s, 12, &a, &c.member, &bu).unwrap();
    let child = legacy_bu_below(&mut s, &bu, &c.member);
    ops::grant(&mut s, 14, &a, &c.member, &[Verb::Open], &scope()).unwrap();
    let grand = ops::member_add(&mut s, 14, &a, &child, "grandchild", None)
        .unwrap()
        .ids[0]
        .clone();
    legacy_bu_below(&mut s, &child, &grand);
    let mut wide = spec();
    wide.scope = vec!["docs/**".into()];
    ops::duty_issue(&mut s, 14, &a, &grand, wide).unwrap();
    assert_eq!(
        ops::bu_cancel(&mut s, 15, &b, &child, "stop")
            .unwrap_err()
            .reason,
        Reason::OutOfScope
    );
}

#[test]
fn notice_not_sent_to_actor() {
    let (mut s, a, _, _) = setup();
    s.outbox.clear();
    ops::root_assign(&mut s, 30, &ev(30), &["new-staff".into()], "root").unwrap();
    assert_eq!(
        s.outbox
            .iter()
            .map(|n| n.target.as_str())
            .collect::<Vec<_>>(),
        ["new-staff"],
        "the pending seat is paged at its alias; the root actor receives nothing"
    );
    let records = s.records.len();
    ops::confirm_binding(&mut s, 31, "new-staff-session", Tool::Codex, "new-staff")
        .unwrap()
        .unwrap();
    // A confirmed seat is Record-only: the commander sees it on the next
    // card, and the page still queued for the seat is moot.
    assert!(s.outbox.is_empty());
    assert_eq!(s.records.len(), records + 1);
    // An Act change from the commander still skips the commander's session.
    let d = ops::duty_issue(&mut s, 31, &a, &a.member, spec());
    assert!(d.is_err(), "nobody issues a duty to themself");
    s.outbox.clear();
    let id = ops::root_assign(&mut s, 32, &ev(32), &["same-session".into()], "root")
        .unwrap()
        .ids[0]
        .clone();
    s.outbox.clear();
    s.members.get_mut(&id).unwrap().binding.session_id = Some(a.session_id.clone());
    ops::title_set(&mut s, 33, &a, &id, "참군").unwrap();
    assert!(
        s.outbox.is_empty(),
        "same actor session must be excluded too"
    );
    ops::member_rebind(&mut s, 34, &a, "child", "new-child").unwrap();
    assert!(
        s.outbox.iter().all(|n| n.target != a.session_id),
        "rebind must not notify its actual actor"
    );
}

/// (target, to_member) of every queued notice, in order.
fn pages(s: &State) -> Vec<(String, String)> {
    s.outbox
        .iter()
        .map(|n| (n.target.clone(), n.to_member.clone()))
        .collect()
}

#[test]
fn pending_seat_is_paged_by_alias() {
    // The commander is itself still pending: it must not be paged about its
    // new staff, and each new seat is paged once at its own alias.
    let mut s = State::default();
    ops::root_appoint(&mut s, 10, &ev(10), "boss", Some("t"), "p", None).unwrap();
    s.outbox.clear();
    let aliases = ["fasa".to_string(), "cazi".into(), "roza".into()];
    let ids = ops::root_assign(&mut s, 11, &ev(11), &aliases, "boss")
        .unwrap()
        .ids;
    let want: Vec<_> = aliases.iter().cloned().zip(ids).collect();
    assert_eq!(pages(&s), want);
    let body = &s.outbox[0].body;
    assert!(
        body.contains("(fasa) assigned; confirmation pending"),
        "{body}"
    );
    assert!(body.ends_with("gaebu me"), "{body}");
}

#[test]
fn seat_notice_covers_every_pending_origin() {
    // root_appoint: the new commander's alias.
    let mut s = State::default();
    let out = ops::root_appoint(&mut s, 10, &ev(10), "boss", Some("t"), "p", None).unwrap();
    assert_eq!(pages(&s), [("boss".to_string(), out.ids[0].clone())]);

    // member_add: the added alias, not the bu head.
    let (mut s, a, b, c) = setup();
    s.outbox.clear();
    let bu = s.members[&b.member].bu.clone();
    let id = ops::member_add(&mut s, 30, &a, &bu, "added", None)
        .unwrap()
        .ids[0]
        .clone();
    assert_eq!(pages(&s), [("added".to_string(), id)]);

    // member_rebind: the new alias of the reset seat.
    s.outbox.clear();
    ops::member_rebind(&mut s, 31, &a, &b.member, "child-next").unwrap();
    assert_eq!(pages(&s), [("child-next".to_string(), b.member.clone())]);

    // root_rebind: authored by the commander here, whose bound session is
    // the seat's superior and still gets nothing.
    s.outbox.clear();
    ops::root_rebind(&mut s, 32, &ev(32), &c.member, "other-next").unwrap();
    assert_eq!(pages(&s), [("other-next".to_string(), c.member.clone())]);
}

#[test]
fn confirmed_seat_drops_its_queued_page() {
    let (mut s, a, b, _) = setup();
    let d = ops::duty_issue(&mut s, 20, &a, &b.member, spec())
        .unwrap()
        .ids[0]
        .clone();
    s.outbox.clear();
    ops::root_assign(&mut s, 30, &ev(30), &["late".into()], "root").unwrap();
    ops::duty_cancel(&mut s, 31, &a, &d, "moot").unwrap();
    assert_eq!(s.outbox.len(), 2);
    ops::confirm_binding(&mut s, 32, "late-session", Tool::Codex, "late")
        .unwrap()
        .unwrap();
    // Only the page for the confirmed seat goes; other notices stay queued.
    assert_eq!(pages(&s), [(b.session_id.clone(), b.member.clone())]);

    // A seat rebound twice is paged at its last alias only, and confirming it
    // leaves the notice its former session was still owed.
    ops::member_rebind(&mut s, 33, &a, &b.member, "child-a").unwrap();
    ops::member_rebind(&mut s, 34, &a, &b.member, "child-b").unwrap();
    let owed = (b.session_id.clone(), b.member.clone());
    assert_eq!(
        pages(&s),
        [owed.clone(), ("child-b".to_string(), b.member.clone())]
    );
    ops::confirm_binding(&mut s, 35, "child-b-session", Tool::Codex, "child-b")
        .unwrap()
        .unwrap();
    assert_eq!(pages(&s), [owed]);
}

#[test]
fn notice_body_names_team_and_actor() {
    let (mut s, a, b, _) = setup();
    s.outbox.clear();
    let duty = ops::duty_issue(&mut s, 20, &a, &b.member, spec())
        .unwrap()
        .ids[0]
        .clone();
    assert_eq!(s.outbox.len(), 1);
    let body = &s.outbox[0].body;
    let actor = format!("[gaebu test] {} root:", s.members[&a.member].title);
    assert!(body.starts_with(&actor), "{body}");
    assert!(body.contains(&duty), "{body}");
    assert!(body.contains("deliver"), "{body}");
    assert!(body.contains("gaebu me"), "{body}");
}

#[test]
fn cancel_notices_name_actual_actor_once_per_recipient() {
    let (mut s, a, b, c) = setup();
    let bu = ops::bu_open(&mut s, 11, &a, &b.member, None, &[], &scope())
        .unwrap()
        .ids[0]
        .clone();
    ops::member_move(&mut s, 12, &a, &c.member, &bu).unwrap();
    s.outbox.clear();
    ops::bu_cancel(&mut s, 13, &a, &bu, "pause").unwrap();
    assert_eq!(s.outbox.len(), 2);
    let actor = format!("[gaebu test] {} root:", s.members[&a.member].title);
    assert!(
        s.outbox
            .iter()
            .all(|n| n.to_member != a.member && n.body.starts_with(&actor))
    );
    let recipients: std::collections::BTreeSet<_> =
        s.outbox.iter().map(|n| n.to_member.clone()).collect();
    assert_eq!(recipients.len(), 2);
}

#[test]
fn root_key_distinguishes_new_prompt_same_text() {
    let (mut s, _, _, _) = setup();
    let mut first = ev(30);
    first.sha256 = "identical-text".into();
    ops::root_assign(&mut s, 30, &first, &["target".into()], "root").unwrap();
    ops::root_dismiss(&mut s, 40, &ev(40), "target").unwrap();
    let mut later = ev(50);
    later.sha256 = first.sha256.clone();
    ops::root_assign(&mut s, 50, &later, &["target".into()], "root").unwrap();
    assert_eq!(
        s.members
            .values()
            .filter(|m| m.binding.alias == "target" && m.status == MemberStatus::Active)
            .count(),
        1
    );
}

#[test]
fn same_prompt_retry_idempotent() {
    let mut s = State::default();
    let e = ev(1);
    let first = ops::root_appoint(&mut s, 1, &e, "root", None, "p", None).unwrap();
    let after = s.clone();
    let retry = ops::root_appoint(&mut s, 2, &e, "root", None, "p", None).unwrap();
    assert_eq!(s, after);
    assert_eq!(first.ids, retry.ids);
}

#[test]
fn commander_cannot_cancel_root_bu() {
    let (mut s, a, _, _) = setup();
    let root = s.members[&a.member].bu.clone();
    assert_eq!(
        ops::bu_cancel(&mut s, 20, &a, &root, "stop")
            .unwrap_err()
            .reason,
        Reason::NoGrant
    );
    assert_eq!(
        ops::bu_close(&mut s, 20, &a, &root).unwrap_err().reason,
        Reason::NoGrant
    );
    assert_eq!(s.bus[&root].status, BuStatus::Open);
}

#[test]
fn head_cannot_cancel_own_bu() {
    let (mut s, a, b, _) = setup();
    let bu = ops::bu_open(
        &mut s,
        11,
        &a,
        &b.member,
        None,
        &[Verb::Open, Verb::Cancel],
        &scope(),
    )
    .unwrap()
    .ids[0]
        .clone();
    assert_eq!(
        ops::bu_cancel(&mut s, 20, &b, &bu, "stop")
            .unwrap_err()
            .reason,
        Reason::NoGrant
    );
    assert_eq!(
        ops::bu_close(&mut s, 20, &b, &bu).unwrap_err().reason,
        Reason::NoGrant
    );
}

#[test]
fn root_grant_cannot_be_revoked_by_member() {
    let (mut s, a, _, _) = setup();
    let root = s
        .grants
        .values()
        .find(|g| g.grantor.is_none())
        .unwrap()
        .id
        .clone();
    assert_eq!(
        ops::revoke(&mut s, 20, &a, &root).unwrap_err().reason,
        Reason::NoGrant
    );
    assert_eq!(s.grants[&root].status, GrantStatus::Active);
}

#[test]
fn bu_open_cannot_move_an_existing_head() {
    let (mut s, a, b, _) = setup();
    ops::bu_open(&mut s, 11, &a, &b.member, None, &[], &scope()).unwrap();
    assert_eq!(
        ops::bu_open(&mut s, 12, &a, &b.member, None, &[], &scope())
            .unwrap_err()
            .reason,
        Reason::Conflict
    );
}

#[test]
fn cancelled_notice_has_fallback_for_empty_reason() {
    let (mut s, a, b, _) = setup();
    let bu = ops::bu_open(&mut s, 11, &a, &b.member, None, &[], &scope())
        .unwrap()
        .ids[0]
        .clone();
    let d = ops::duty_issue(&mut s, 12, &a, &b.member, spec())
        .unwrap()
        .ids[0]
        .clone();
    s.outbox.clear();
    ops::duty_cancel(&mut s, 13, &a, &d, "").unwrap();
    assert!(s.outbox.iter().any(|n| n.body.contains("사유 없음")));
    s.outbox.clear();
    ops::bu_cancel(&mut s, 14, &a, &bu, "  ").unwrap();
    assert!(s.outbox.iter().any(|n| n.body.contains("사유 없음")));
}

#[test]
fn superior_closes_only_clean_subordinate_bu() {
    let (mut s, a, b, _) = setup();
    let bu = ops::bu_open(&mut s, 11, &a, &b.member, None, &[], &scope())
        .unwrap()
        .ids[0]
        .clone();
    let duty = ops::duty_issue(&mut s, 12, &a, &b.member, spec())
        .unwrap()
        .ids[0]
        .clone();
    assert_eq!(
        ops::bu_close(&mut s, 13, &a, &bu).unwrap_err().reason,
        Reason::Conflict
    );
    ops::duty_respond(&mut s, 14, &b, &duty, Some(1), false, Some("handoff")).unwrap();
    ops::bu_close(&mut s, 15, &a, &bu).unwrap();
    assert_eq!(s.bus[&bu].status, BuStatus::Closed);
}

#[test]
fn bu_close_returns_active_seats_without_rewriting_authority_or_duty_origin() {
    let (mut s, a, b, c) = setup();
    let parent = s_bu(&a, &s);
    let bu = ops::bu_open(
        &mut s,
        11,
        &a,
        &b.member,
        None,
        &[Verb::Assign, Verb::Open],
        &scope(),
    )
    .unwrap()
    .ids[0]
        .clone();
    ops::member_move(&mut s, 12, &a, &c.member, &bu).unwrap();
    ops::grant(&mut s, 13, &b, &c.member, &[Verb::Assign], &scope()).unwrap();
    let duty = accept(&mut s, &b, &c);
    ops::duty_progress(&mut s, 22, &c, &duty, DutyStatus::Done, None).unwrap();
    // A state written before holds were refused on ended work can carry one.
    s.duties.get_mut(&duty).unwrap().hold = Some(Hold {
        evidence: hev("root-session", 1),
        until: "keep history".into(),
        at: 23,
    });
    ops::root_hold(&mut s, 24, &hev("root-session", 2), &bu, "unit history").unwrap();
    let prior_duty = s.duties[&duty].clone();
    let prior_grants = s.grants.clone();
    let prior_binding = s.members[&c.member].binding.clone();
    let effective_grants: Vec<_> = authz::effective_grants(&s, &c.member)
        .iter()
        .map(|g| g.id.clone())
        .collect();
    s.outbox.clear();

    ops::bu_close(&mut s, 25, &a, &bu).unwrap();

    assert_eq!(s.bus[&bu].status, BuStatus::Closed);
    assert_eq!(s.members[&b.member].bu, parent);
    assert_eq!(s.members[&c.member].bu, parent);
    assert_eq!(
        s.members[&b.member].superior.as_deref(),
        Some(a.member.as_str())
    );
    assert_eq!(
        s.members[&c.member].superior.as_deref(),
        Some(b.member.as_str())
    );
    assert!(authz::check_actor(&s, &b).is_ok());
    assert!(authz::check_actor(&s, &c).is_ok());
    assert_eq!(s.members[&c.member].binding, prior_binding);
    assert_eq!(s.grants, prior_grants);
    assert_eq!(s.duties[&duty], prior_duty);
    assert!(s.bus[&bu].hold.is_some());
    assert_eq!(
        authz::effective_grants(&s, &c.member)
            .iter()
            .map(|g| g.id.clone())
            .collect::<Vec<_>>(),
        effective_grants
    );
    let recipients: std::collections::BTreeSet<_> =
        s.outbox.iter().map(|n| n.to_member.as_str()).collect();
    assert_eq!(recipients, [b.member.as_str(), c.member.as_str()].into());
}

#[test]
fn bu_close_recovers_members_left_in_a_legacy_closed_unit() {
    let (mut s, a, b, c) = setup();
    let parent = s_bu(&a, &s);
    let bu = ops::bu_open(&mut s, 11, &a, &b.member, None, &[], &[])
        .unwrap()
        .ids[0]
        .clone();
    ops::member_move(&mut s, 12, &a, &c.member, &bu).unwrap();
    s.bus.get_mut(&bu).unwrap().status = BuStatus::Closed;
    s.outbox.clear();

    assert_eq!(
        ops::bu_close(&mut s, 13, &a, &bu).unwrap().summary,
        "bu closed"
    );

    assert_eq!(s.members[&b.member].bu, parent);
    assert_eq!(s.members[&c.member].bu, parent);
    assert!(authz::check_actor(&s, &b).is_ok());
    assert!(authz::check_actor(&s, &c).is_ok());
    assert_eq!(
        s.members[&c.member].superior.as_deref(),
        Some(b.member.as_str())
    );
    let recipients: std::collections::BTreeSet<_> =
        s.outbox.iter().map(|n| n.to_member.as_str()).collect();
    assert_eq!(recipients, [b.member.as_str(), c.member.as_str()].into());
}

#[test]
fn bu_close_refuses_a_non_live_parent_without_mutation() {
    let (mut s, a, b, c) = setup();
    let parent = ops::bu_open(&mut s, 11, &a, &b.member, None, &[Verb::Open], &[])
        .unwrap()
        .ids[0]
        .clone();
    ops::member_move(&mut s, 12, &a, &c.member, &parent).unwrap();
    let child = legacy_bu_below(&mut s, &parent, &c.member);
    s.bus.get_mut(&parent).unwrap().status = BuStatus::Closed;
    let before = s.clone();

    assert_eq!(
        ops::bu_close(&mut s, 14, &a, &child).unwrap_err().reason,
        Reason::Cancelled
    );
    assert_eq!(s, before);
}

#[test]
fn bu_close_keeps_root_and_cancelled_units_terminal() {
    let (mut s, a, b, _) = setup();
    let root = s_bu(&a, &s);
    let before = s.clone();
    assert_eq!(
        ops::bu_close(&mut s, 11, &a, &root).unwrap_err().reason,
        Reason::NoGrant
    );
    assert_eq!(s, before);
    let bu = ops::bu_open(&mut s, 12, &a, &b.member, None, &[], &[])
        .unwrap()
        .ids[0]
        .clone();
    ops::bu_cancel(&mut s, 13, &a, &bu, "human cancelled").unwrap();
    let cancelled = s.clone();
    assert_eq!(
        ops::bu_close(&mut s, 14, &a, &bu).unwrap_err().reason,
        Reason::Cancelled
    );
    assert_eq!(s, cancelled);
}

#[test]
fn bu_close_does_not_return_dismissed_seats_or_change_pending_binding() {
    let (mut s, a, b, _) = setup();
    let root = s_bu(&a, &s);
    let bu = ops::bu_open(&mut s, 11, &a, &b.member, None, &[], &[])
        .unwrap()
        .ids[0]
        .clone();
    let pending = ops::member_add(&mut s, 12, &a, &bu, "pending-worker", None)
        .unwrap()
        .ids[0]
        .clone();
    let dismissed = ops::member_add(&mut s, 13, &a, &bu, "dismissed-worker", None)
        .unwrap()
        .ids[0]
        .clone();
    ops::root_dismiss(&mut s, 15, &ev(15), "dismissed-worker").unwrap();
    let pending_binding = s.members[&pending].binding.clone();
    let dismissed_seat = s.members[&dismissed].clone();
    ops::bu_close(&mut s, 16, &a, &bu).unwrap();

    assert_eq!(s.members[&pending].bu, root);
    assert_eq!(s.members[&pending].binding, pending_binding);
    assert_eq!(s.members[&dismissed], dismissed_seat);
    let after_close = s.clone();
    assert_eq!(
        ops::bu_close(&mut s, 17, &a, &bu).unwrap().summary,
        "already closed"
    );
    assert_eq!(s, after_close);
}

#[test]
fn bu_close_sets_former_head_superior_to_the_parent_head() {
    let (mut s, a, b, c) = setup();
    let first = ops::bu_open(
        &mut s,
        11,
        &a,
        &b.member,
        None,
        &[Verb::Open, Verb::Assign],
        &scope(),
    )
    .unwrap()
    .ids[0]
        .clone();
    ops::member_move(&mut s, 12, &a, &c.member, &first).unwrap();
    ops::bu_close(&mut s, 13, &a, &first).unwrap();
    let second = ops::bu_open(&mut s, 14, &b, &c.member, None, &[], &[])
        .unwrap()
        .ids[0]
        .clone();
    assert_eq!(
        s.members[&c.member].superior.as_deref(),
        Some(b.member.as_str())
    );

    ops::bu_close(&mut s, 15, &a, &second).unwrap();

    assert_eq!(
        s.members[&c.member].superior.as_deref(),
        Some(a.member.as_str())
    );
    assert_eq!(s.members[&c.member].bu, s_bu(&a, &s));
    assert!(authz::check_actor(&s, &c).is_ok());
}

#[test]
fn bu_form_organizes_selected_workers_without_moving_existing_duties() {
    let (mut s, a, b, c) = setup();
    let parent = s_bu(&a, &s);
    let duty = accept(&mut s, &a, &c);
    ops::root_hold(&mut s, 22, &hev("root-session", 1), &duty, "original stop").unwrap();
    let prior_duty = s.duties[&duty].clone();
    s.outbox.clear();

    let result = ops::bu_form(
        &mut s,
        23,
        &a,
        &ops::BuFormSpec {
            head: "child".into(),
            members: vec!["other".into()],
            name: Some("Delivery unit".into()),
            verbs: vec![Verb::Assign, Verb::Open],
            scope: scope(),
        },
    )
    .unwrap();
    let bu = &result.ids[0];

    assert_eq!(s.bus[bu].name, "Delivery unit");
    assert_eq!(s.bus[bu].parent.as_deref(), Some(parent.as_str()));
    assert_eq!(s.bus[bu].head, b.member);
    assert_eq!(s.members[&b.member].bu, *bu);
    assert_eq!(s.members[&c.member].bu, *bu);
    assert_eq!(
        s.members[&c.member].superior.as_deref(),
        Some(b.member.as_str())
    );
    assert_eq!(s.duties[&duty], prior_duty);
    assert!(
        authz::holds(&s, &s.duties[&duty])
            .iter()
            .any(|h| h.until == "original stop")
    );
    assert!(authz::require(&s, &b.member, Verb::Assign, &scope()).is_ok());
    assert_eq!(
        authz::require(&s, &b.member, Verb::Assign, &["docs/**".into()])
            .unwrap_err()
            .reason,
        Reason::OutOfScope
    );
    ops::duty_issue(&mut s, 24, &b, &c.member, spec()).unwrap();
    assert!(result.summary.contains("origin"), "{}", result.summary);
}

#[test]
fn bu_form_rolls_back_created_unit_grants_ids_and_notices_on_failure() {
    let (mut s, a, b, c) = setup();
    ops::bu_open(&mut s, 11, &a, &c.member, None, &[], &[]).unwrap();
    let before = s.clone();

    assert_eq!(
        ops::bu_form(
            &mut s,
            12,
            &a,
            &ops::BuFormSpec {
                head: b.member,
                members: vec![c.member],
                verbs: vec![Verb::Assign],
                scope: scope(),
                ..Default::default()
            },
        )
        .unwrap_err()
        .reason,
        Reason::Conflict
    );
    assert_eq!(s, before);
}

#[test]
fn bu_form_rejects_duplicate_aliases_and_head_in_worker_list() {
    let (mut s, a, b, c) = setup();
    for members in [vec!["other".into(), c.member], vec!["child".into()]] {
        let before = s.clone();
        assert_eq!(
            ops::bu_form(
                &mut s,
                11,
                &a,
                &ops::BuFormSpec {
                    head: b.member.clone(),
                    members,
                    ..Default::default()
                },
            )
            .unwrap_err()
            .reason,
            Reason::InvalidArgument
        );
        assert_eq!(s, before);
    }
}

#[test]
fn bu_form_requires_reassign_for_workers_and_cannot_widen_delegated_scope() {
    let (mut s, a, b, c) = setup();
    ops::grant(
        &mut s,
        11,
        &a,
        &b.member,
        &[Verb::Assign, Verb::Open],
        &scope(),
    )
    .unwrap();
    s.members.get_mut(&c.member).unwrap().superior = Some(b.member.clone());
    let parent = s_bu(&a, &s);
    let worker = ops::member_add(&mut s, 12, &a, &parent, "fourth", None)
        .unwrap()
        .ids[0]
        .clone();
    s.members.get_mut(&worker).unwrap().superior = Some(b.member.clone());
    let before = s.clone();

    assert_eq!(
        ops::bu_form(
            &mut s,
            13,
            &b,
            &ops::BuFormSpec {
                head: c.member.clone(),
                members: vec![worker],
                verbs: vec![Verb::Assign],
                scope: scope(),
                ..Default::default()
            },
        )
        .unwrap_err()
        .reason,
        Reason::NoGrant
    );
    assert_eq!(s, before);
    assert_eq!(
        ops::bu_form(
            &mut s,
            14,
            &b,
            &ops::BuFormSpec {
                head: c.member,
                verbs: vec![Verb::Assign],
                scope: vec!["docs/**".into()],
                ..Default::default()
            },
        )
        .unwrap_err()
        .reason,
        Reason::OutOfScope
    );
    assert_eq!(s, before);
}

#[test]
fn bu_form_reuses_closed_head_and_workers_with_same_grants_and_seats() {
    let (mut s, a, b, c) = setup();
    let bu = ops::bu_open(&mut s, 11, &a, &b.member, None, &[Verb::Assign], &scope())
        .unwrap()
        .ids[0]
        .clone();
    ops::member_move(&mut s, 12, &a, &c.member, &bu).unwrap();
    let grants = s.grants.clone();
    ops::bu_close(&mut s, 13, &a, &bu).unwrap();

    let formed = ops::bu_form(
        &mut s,
        14,
        &a,
        &ops::BuFormSpec {
            head: b.member.clone(),
            members: vec![c.member.clone()],
            ..Default::default()
        },
    )
    .unwrap();

    assert_ne!(formed.ids[0], bu);
    assert_eq!(s.members[&b.member].bu, formed.ids[0]);
    assert_eq!(s.members[&c.member].bu, formed.ids[0]);
    assert_eq!(s.grants, grants);
    assert!(authz::check_actor(&s, &b).is_ok());
    assert!(authz::require(&s, &b.member, Verb::Assign, &scope()).is_ok());
    ops::duty_issue(&mut s, 15, &b, &c.member, spec()).unwrap();
}

// ----- human holds -----

/// Root evidence quoted in `session`'s current prompt.
fn hev(session: &str, seq: u64) -> Evidence {
    Evidence {
        session_id: session.into(),
        ..ev(seq)
    }
}
fn root_bu(s: &State) -> String {
    s.teams.values().next().unwrap().root_bu.clone()
}
fn held(r: Result<ops::Outcome, gaebu::Error>) -> bool {
    r.is_err_and(|e| e.reason == Reason::Held)
}

#[test]
fn hold_guard_matrix() {
    let (mut s, a, b, _) = setup();
    let done = accept(&mut s, &a, &b);
    let blocked = accept(&mut s, &a, &b);
    ops::duty_progress(&mut s, 22, &b, &blocked, DutyStatus::Blocked, Some("stuck")).unwrap();
    let proposed = ops::duty_issue(&mut s, 23, &a, &b.member, spec())
        .unwrap()
        .ids[0]
        .clone();
    let declined = ops::duty_issue(&mut s, 23, &a, &b.member, spec())
        .unwrap()
        .ids[0]
        .clone();
    let lease = ops::lease_acquire(&mut s, 24, &b, "src/a", LeaseMode::Exclusive, None, "w")
        .unwrap()
        .ids[0]
        .clone();
    for (i, d) in [&done, &blocked, &proposed, &declined]
        .into_iter()
        .enumerate()
    {
        ops::root_hold(
            &mut s,
            30,
            &hev("root-session", 100 + i as u64),
            d,
            "대협 확인",
        )
        .unwrap();
    }
    // Refused for the assignee while held.
    assert!(held(ops::duty_respond(
        &mut s, 31, &b, &proposed, None, true, None
    )));
    assert!(held(ops::duty_progress(
        &mut s,
        31,
        &b,
        &done,
        DutyStatus::Done,
        None
    )));
    assert!(held(ops::duty_progress(
        &mut s,
        31,
        &b,
        &done,
        DutyStatus::Blocked,
        Some("x")
    )));
    assert!(held(ops::duty_progress(
        &mut s,
        31,
        &b,
        &done,
        DutyStatus::HandedOff,
        Some("x")
    )));
    assert!(held(ops::duty_progress(
        &mut s,
        31,
        &b,
        &blocked,
        DutyStatus::Accepted,
        None
    )));
    assert!(held(ops::lease_acquire(
        &mut s,
        31,
        &b,
        "src/b",
        LeaseMode::Exclusive,
        None,
        "w"
    )));
    let err = ops::duty_progress(&mut s, 31, &b, &done, DutyStatus::Done, None).unwrap_err();
    assert!(err.message.contains("대협 확인"), "{}", err.message);
    // Allowed while held: letting go and asking.
    ops::duty_respond(&mut s, 32, &b, &declined, None, false, Some("no")).unwrap();
    ops::escalate(&mut s, 32, &b, Some(&done), "may I?").unwrap();
    ops::record_add(&mut s, 32, &b, RecordKind::Note, &[], "noted").unwrap();
    ops::lease_release(&mut s, 32, &b, &lease).unwrap();
    // The superior may still amend and cancel; neither lifts the hold.
    let v = s.duties[&done].version;
    ops::duty_amend(&mut s, 33, &a, &done, v, spec()).unwrap();
    assert!(s.duties[&done].hold.is_some());
    ops::duty_cancel(&mut s, 33, &a, &blocked, "drop").unwrap();
    assert!(s.duties[&blocked].hold.is_some());
    // Released: back to what it was.
    ops::root_release(&mut s, 34, &hev("root-session", 200), &done).unwrap();
    assert!(
        s.records
            .iter()
            .any(|r| r.kind == RecordKind::Decision && r.text.contains("released"))
    );
    assert_eq!(
        s.duties[&done].status,
        DutyStatus::Proposed,
        "the amend asked again"
    );
    ops::duty_respond(&mut s, 35, &b, &done, None, true, None).unwrap();
    ops::duty_progress(&mut s, 35, &b, &done, DutyStatus::Done, None).unwrap();
}

#[test]
fn hold_needs_a_team_session_and_refuses_duplicates() {
    let (mut s, a, b, _) = setup();
    let d = accept(&mut s, &a, &b);
    let e = ops::root_hold(&mut s, 30, &hev("stranger", 1), &d, "later").unwrap_err();
    assert_eq!(e.reason, Reason::NotMember);
    let e = ops::root_hold(&mut s, 30, &hev("child-session", 1), &d, "").unwrap_err();
    assert_eq!(e.reason, Reason::InvalidArgument);
    // The assignee's own session may hold (the human spoke there).
    ops::root_hold(&mut s, 30, &hev("child-session", 2), &d, "later").unwrap();
    let e = ops::root_hold(&mut s, 31, &hev("root-session", 3), &d, "again").unwrap_err();
    assert_eq!(e.reason, Reason::Conflict);
    // Same prompt, same target: idempotent.
    ops::root_hold(&mut s, 31, &hev("child-session", 2), &d, "later").unwrap();
    let e = ops::root_release(&mut s, 32, &hev("root-session", 4), "d-999").unwrap_err();
    assert_eq!(e.reason, Reason::NotFound);
    ops::root_release(&mut s, 32, &hev("root-session", 5), &d).unwrap();
    let e = ops::root_release(&mut s, 33, &hev("root-session", 6), &d).unwrap_err();
    assert_eq!(e.reason, Reason::NotFound);
}

#[test]
fn bu_hold_covers_descendant_duties() {
    let (mut s, a, b, _) = setup();
    ops::bu_open(&mut s, 15, &a, &b.member, None, &[], &[]).unwrap();
    let d = accept(&mut s, &a, &b);
    let rb = root_bu(&s);
    assert_ne!(s.duties[&d].bu, rb, "duty lives in the child bu");
    ops::root_hold(&mut s, 30, &hev("root-session", 1), &rb, "전체 대기").unwrap();
    assert!(held(ops::duty_progress(
        &mut s,
        31,
        &b,
        &d,
        DutyStatus::Done,
        None
    )));
    ops::root_release(&mut s, 32, &hev("root-session", 2), &rb).unwrap();
    ops::duty_progress(&mut s, 33, &b, &d, DutyStatus::Done, None).unwrap();
}

#[test]
fn amend_keeps_hold() {
    let (mut s, a, b, _) = setup();
    let d = accept(&mut s, &a, &b);
    ops::root_hold(&mut s, 30, &hev("root-session", 1), &d, "wait").unwrap();
    let v = s.duties[&d].version;
    ops::duty_amend(&mut s, 31, &a, &d, v, spec()).unwrap();
    assert_eq!(s.duties[&d].hold.as_ref().unwrap().until, "wait");
    assert!(held(ops::duty_respond(
        &mut s, 32, &b, &d, None, true, None
    )));
}

#[test]
fn nested_holds_release_independently() {
    let (mut s, a, b, _) = setup();
    let d = accept(&mut s, &a, &b);
    let rb = root_bu(&s);
    ops::root_hold(&mut s, 30, &hev("root-session", 1), &d, "own").unwrap();
    ops::root_hold(&mut s, 30, &hev("root-session", 2), &rb, "unit").unwrap();
    let e = ops::duty_progress(&mut s, 31, &b, &d, DutyStatus::Done, None).unwrap_err();
    assert!(
        e.message.contains("own") && e.message.contains("(+1)"),
        "{}",
        e.message
    );
    ops::root_release(&mut s, 32, &hev("root-session", 3), &d).unwrap();
    let e = ops::duty_progress(&mut s, 33, &b, &d, DutyStatus::Done, None).unwrap_err();
    assert_eq!(e.reason, Reason::Held);
    assert!(e.message.contains("unit"), "{}", e.message);
    ops::root_release(&mut s, 34, &hev("root-session", 4), &rb).unwrap();
    ops::duty_progress(&mut s, 35, &b, &d, DutyStatus::Done, None).unwrap();
}

#[test]
fn lease_scope_excludes_held_duties() {
    let (mut s, a, b, _) = setup();
    let free = ops::duty_issue(
        &mut s,
        20,
        &a,
        &b.member,
        DutySpec {
            scope: vec!["docs/**".into()],
            ..spec()
        },
    )
    .unwrap()
    .ids[0]
        .clone();
    ops::duty_respond(&mut s, 21, &b, &free, None, true, None).unwrap();
    let held_duty = accept(&mut s, &a, &b);
    let renewable = ops::lease_acquire(&mut s, 22, &b, "src/r", LeaseMode::Exclusive, None, "w")
        .unwrap()
        .ids[0]
        .clone();
    ops::root_hold(&mut s, 30, &hev("root-session", 1), &held_duty, "확인 후").unwrap();
    assert!(held(ops::lease_acquire(
        &mut s,
        31,
        &b,
        "src/x",
        LeaseMode::Exclusive,
        None,
        "w"
    )));
    assert!(ops::lease_acquire(&mut s, 31, &b, "docs/x", LeaseMode::Exclusive, None, "w").is_ok());
    let e =
        ops::lease_acquire(&mut s, 31, &b, "other/x", LeaseMode::Exclusive, None, "w").unwrap_err();
    assert_eq!(e.reason, Reason::OutOfScope);
    assert!(held(ops::lease_renew(&mut s, 32, &b, &renewable, None)));
}

#[test]
fn lease_expiry_keeps_hold() {
    let (mut s, a, b, _) = setup();
    let d = accept(&mut s, &a, &b);
    ops::lease_acquire(&mut s, 22, &b, "src/a", LeaseMode::Exclusive, Some(10), "w").unwrap();
    ops::root_hold(&mut s, 25, &hev("root-session", 1), &d, "wait").unwrap();
    ops::expire_leases(&mut s, 1_000);
    assert!(s.leases.is_empty());
    assert!(s.duties[&d].hold.is_some());
    assert!(held(ops::duty_progress(
        &mut s,
        1_001,
        &b,
        &d,
        DutyStatus::Done,
        None
    )));
}

// ----- structured escalations -----

/// a commands b, who heads a child bu that c belongs to (a → b → c).
fn chain() -> (State, Actor, Actor, Actor) {
    let (mut s, a, b, c) = setup();
    let bu = ops::bu_open(&mut s, 15, &a, &b.member, None, &[], &[])
        .unwrap()
        .ids[0]
        .clone();
    ops::member_move(&mut s, 16, &a, &c.member, &bu).unwrap();
    assert_eq!(
        s.members[&c.member].superior.as_deref(),
        Some(b.member.as_str())
    );
    (s, a, b, c)
}

#[test]
fn escalation_reuse_and_supersede() {
    let (mut s, a, b, _) = setup();
    let d = accept(&mut s, &a, &b);
    let first = ops::escalate(&mut s, 30, &b, Some(&d), "may I change the API?").unwrap();
    let id = first.ids[0].clone();
    let queued = s.outbox.len();
    // The same question (whitespace aside) is the same request: no new notice.
    let again = ops::escalate(&mut s, 31, &b, Some(&d), "may I  change the API?").unwrap();
    assert_eq!(again.ids, vec![id.clone()]);
    assert!(again.summary.contains("reused"));
    assert_eq!(s.outbox.len(), queued);
    // A different question replaces it, with one notice.
    let other = ops::escalate(&mut s, 32, &b, Some(&d), "may I drop the API?").unwrap();
    let new = other.ids[0].clone();
    assert_ne!(new, id);
    assert!(other.summary.contains(&format!("superseded {id}")));
    assert_eq!(s.outbox.len(), queued + 1);
    assert_eq!(s.escalations[&id].status, EscalationStatus::Superseded);
    assert_eq!(
        s.escalations[&id].superseded_by.as_deref(),
        Some(new.as_str())
    );
    assert_eq!(s.escalations[&new].status, EscalationStatus::Open);
    // A question on another duty (or none) is a separate request.
    ops::escalate(&mut s, 33, &b, None, "may I drop the API?").unwrap();
    let open = s
        .escalations
        .values()
        .filter(|e| e.status == EscalationStatus::Open)
        .count();
    assert_eq!(open, 2);
}

#[test]
fn escalation_withdraw_only_by_asker() {
    let (mut s, a, b, c) = setup();
    let e = ops::escalate(&mut s, 30, &b, None, "which branch?")
        .unwrap()
        .ids[0]
        .clone();
    for who in [&a, &c] {
        let err = ops::escalation_withdraw(&mut s, 31, who, &e, None).unwrap_err();
        assert_eq!(err.reason, Reason::NoGrant);
    }
    let queued = s.outbox.len();
    ops::escalation_withdraw(&mut s, 32, &b, &e, Some("found it")).unwrap();
    assert_eq!(s.escalations[&e].status, EscalationStatus::Withdrawn);
    assert_eq!(
        s.outbox.len(),
        queued + 1,
        "the recipient stops considering it"
    );
    let err = ops::escalation_withdraw(&mut s, 33, &b, &e, None).unwrap_err();
    assert_eq!(err.reason, Reason::Conflict);
    let err = ops::escalation_answer(&mut s, 34, &a, &e, "main").unwrap_err();
    assert_eq!(err.reason, Reason::Conflict);
}

#[test]
fn escalation_reuse_reroutes_when_recipient_unavailable() {
    let (mut s, a, b, c) = chain();
    let e = ops::escalate(&mut s, 30, &c, None, "is the schema frozen?")
        .unwrap()
        .ids[0]
        .clone();
    assert_eq!(s.escalations[&e].to.as_deref(), Some(b.member.as_str()));
    // b's seat goes vacant without any commit hook running.
    s.members.get_mut(&b.member).unwrap().binding.state = BindingState::Vacant;
    let queued = s.outbox.len();
    let again = ops::escalate(&mut s, 31, &c, None, "is the schema frozen?").unwrap();
    assert_eq!(again.ids, vec![e.clone()]);
    assert!(again.summary.contains("rerouted"));
    assert_eq!(s.escalations[&e].to.as_deref(), Some(a.member.as_str()));
    assert_eq!(s.outbox.len(), queued + 1);
    assert_eq!(s.outbox.last().unwrap().target, a.session_id);
    let queued = s.outbox.len();
    let third = ops::escalate(&mut s, 32, &c, None, "is the schema frozen?").unwrap();
    assert!(third.summary.contains("reused"));
    assert_eq!(s.outbox.len(), queued);
    ops::escalation_answer(&mut s, 33, &a, &e, "yes").unwrap();
}

#[test]
fn escalations_reroute_after_commit() {
    use gaebu::store::Store;
    use std::time::Duration;
    #[derive(Debug, PartialEq)]
    enum Then {
        Commander,
        Human,
        Closed,
    }
    type Cause = fn(&mut State, &Actor, &Actor) -> Result<ops::Outcome, gaebu::Error>;
    let causes: [(&str, Cause, Then); 9] = [
        (
            "mark_vacant",
            |s, _, b| {
                let m = b.member.clone();
                ops::mark_vacant(s, 40, &m, "pager_gone").map(|_| ops::Outcome {
                    summary: String::new(),
                    ids: vec![],
                })
            },
            Then::Commander,
        ),
        (
            "dismiss",
            |s, _, _| ops::root_dismiss(s, 40, &hev("root-session", 1_000), "child"),
            Then::Commander,
        ),
        (
            "bu cancel",
            |s, a, b| {
                let bu = s.members[&b.member].bu.clone();
                ops::bu_cancel(s, 40, a, &bu, "reorg")
            },
            // c sits in the cancelled bu too.
            Then::Closed,
        ),
        (
            "asker dismissed, recipient vacant",
            |s, _, b| {
                ops::root_dismiss(s, 40, &hev("root-session", 1_003), "other")?;
                let m = b.member.clone();
                ops::mark_vacant(s, 41, &m, "pager_gone").map(|_| ops::Outcome {
                    summary: String::new(),
                    ids: vec![],
                })
            },
            Then::Closed,
        ),
        (
            "team cancel",
            |s, _, _| {
                let t = s.teams.keys().next().unwrap().clone();
                ops::root_cancel_team(s, 40, &hev("root-session", 1_001), &t)
            },
            Then::Closed,
        ),
        (
            "root rebind",
            |s, _, b| {
                let m = b.member.clone();
                ops::root_rebind(s, 40, &hev("root-session", 1_002), &m, "child2")
            },
            Then::Commander,
        ),
        (
            "member rebind",
            |s, a, b| {
                let m = b.member.clone();
                ops::member_rebind(s, 40, a, &m, "child3")
            },
            Then::Commander,
        ),
        (
            "asker dismissed, recipient seated",
            |s, _, _| ops::root_dismiss(s, 40, &hev("root-session", 1_004), "other"),
            Then::Closed,
        ),
        (
            // Whoever is rebound to the asker's seat still wants the answer.
            "asker and recipient vacant",
            |s, _, b| {
                for m in [
                    &s.escalations.values().next().unwrap().from.clone(),
                    &b.member,
                ] {
                    ops::mark_vacant(s, 40, m, "pager_gone")?;
                }
                Ok(ops::Outcome {
                    summary: String::new(),
                    ids: vec![],
                })
            },
            Then::Human,
        ),
    ];
    for (i, (name, cause, then)) in causes.into_iter().enumerate() {
        let (mut s, a, b, c) = chain();
        let e = ops::escalate(&mut s, 30, &c, None, "is the schema frozen?")
            .unwrap()
            .ids[0]
            .clone();
        let home = std::env::temp_dir().join(format!(
            "gaebu-reroute-{}-{}-{i}",
            std::process::id(),
            now_ms()
        ));
        let _cleanup = common::RemoveOnDrop(home.clone());
        let store = Store::open(&home).unwrap();
        store
            .transact(Duration::from_secs(5), |st| {
                *st = s.clone();
                Ok(())
            })
            .unwrap();
        store
            .transact(Duration::from_secs(5), |st| cause(st, &a, &b))
            .unwrap_or_else(|err| panic!("{name}: {err}"));
        let mut st = store.read().unwrap();
        let question = st.escalations[&e].clone();
        let queue = gaebu::board::board(&st, 50, None, &|_| None).user_queue;
        match then {
            Then::Commander => {
                assert_eq!(question.to.as_deref(), Some(a.member.as_str()), "{name}");
                ops::escalation_answer(&mut st, 50, &a, &e, "yes")
                    .unwrap_or_else(|err| panic!("{name}: {err}"));
            }
            Then::Human => {
                assert_eq!(question.to, None, "{name}: no live superior");
                assert_eq!(question.status, EscalationStatus::Open, "{name}");
                assert_eq!(queue.len(), 1, "{name}");
            }
            Then::Closed => {
                assert_eq!(question.status, EscalationStatus::Withdrawn, "{name}");
                assert!(question.closed_at.is_some(), "{name}");
                assert_eq!(queue, Vec::<String>::new(), "{name}");
                let record = st.records.last().unwrap();
                assert!(record.text.contains("the asker's seat ended"), "{name}");
                assert!(
                    !st.outbox
                        .iter()
                        .any(|n| n.body.contains("the asker's seat ended")),
                    "{name}: closing interrupts nobody"
                );
                if name == "asker dismissed, recipient seated" {
                    let err = ops::escalation_answer(&mut st, 50, &b, &e, "yes").unwrap_err();
                    assert_eq!(err.message, "escalation is already withdrawn");
                }
            }
        }
    }
}

/// A state no later commit touches keeps the question open; the board must
/// not count it for the human forever.
#[test]
fn board_hides_questions_nobody_waits_for() {
    let (mut s, a, b, _) = chain();
    ops::escalate(&mut s, 30, &a, None, "ship it?").unwrap();
    let queue = |s: &State| gaebu::board::board(s, 50, None, &|_| None).user_queue;
    // The human answers in the asker's session, so the row names it.
    assert_eq!(queue(&s), ["e-21 root (test): ship it?"]);
    // A month after the last sign of the asker, its work has gone on without
    // the answer.
    let month = 30 * 24 * 60 * 60 * 1000;
    let later = |now, seen| gaebu::board::board(&s, now, None, &|_| seen).user_queue;
    let none = Vec::<String>::new();
    assert_eq!(later(29 + month, None).len(), 1);
    assert_eq!(later(29 + month, Some(28)).len(), 1);
    assert_eq!(later(30 + month, None), none);
    assert_eq!(later(30 + month, Some(31)).len(), 1);
    let mut left = s.clone();
    ops::mark_vacant(&mut left, 35, &a.member, "pager_gone").unwrap();
    let left = gaebu::board::board(&left, 30 + month, None, &|_| None).user_queue;
    assert_eq!(left, none);
    // A seat given to another session is a sign of life.
    let mut again = s.clone();
    ops::root_rebind(&mut again, 31, &ev(31), &a.member, "root-next").unwrap();
    let again = gaebu::board::board(&again, 30 + month, None, &|_| None).user_queue;
    assert_eq!(again.len(), 1);
    // An open duty still waits for its answer, however long that takes.
    let mut waiting = s.clone();
    let duty = accept(&mut waiting, &a, &b);
    waiting.escalations.values_mut().next().unwrap().duty = Some(duty);
    let waiting = gaebu::board::board(&waiting, 30 + month, None, &|_| None).user_queue;
    assert_eq!(waiting.len(), 1);
    ops::mark_vacant(&mut s, 35, &a.member, "pager_gone").unwrap();
    assert_eq!(queue(&s), ["e-21 root [vacant] (test): ship it?"]);
    let team = s.teams.keys().next().unwrap().clone();
    ops::root_cancel_team(&mut s, 40, &hev("root-session", 1_001), &team).unwrap();
    assert_eq!(queue(&s), Vec::<String>::new());
}

/// The human's answer is their own words, said to the asker after the question.
#[test]
fn root_answer_takes_the_words_said_to_the_asker() {
    let (mut s, a, b, _) = chain();
    let ask =
        |s: &mut State, at| ops::escalate(s, at, &a, None, "ship it?").unwrap().ids[0].clone();
    let e = ask(&mut s, 30);
    let said = |session: &str, seq, at| Evidence {
        at,
        quote: "ship it tomorrow".into(),
        ..hev(session, seq)
    };
    let refused = |s: &mut State, ev: &Evidence, e: &str| {
        let before = s.clone();
        let err = ops::root_answer(s, 90, ev, e, &ev.quote).unwrap_err();
        assert_eq!(*s, before);
        err
    };
    let err = refused(&mut s, &said("root-session", 1, 30), &e);
    assert_eq!(
        err.reason,
        Reason::NoUserEvidence,
        "said before the question"
    );
    let err = refused(&mut s, &said(&b.session_id, 1, 50), &e);
    assert_eq!(err.reason, Reason::NoGrant, "said to another member");
    let err = refused(&mut s, &said("root-session", 1, 50), "e-999");
    assert_eq!(err.reason, Reason::NotFound);

    let words = said("root-session", 2, 50);
    ops::root_answer(&mut s, 60, &words, &e, &words.quote).unwrap();
    let answered = s.escalations[&e].clone();
    assert_eq!(answered.status, EscalationStatus::Answered);
    assert_eq!(answered.answer.as_deref(), Some("ship it tomorrow"));
    assert_eq!(answered.closed_at, Some(60));
    let kept = s.root_actions.values().filter_map(|x| x.evidence.as_ref());
    assert!(
        kept.into_iter().any(|ev| *ev == words),
        "provenance is kept"
    );
    // A retry changes nothing; other words need an open question.
    let before = s.clone();
    ops::root_answer(&mut s, 70, &words, &e, &words.quote).unwrap();
    assert_eq!(s, before);
    let err = refused(&mut s, &said("root-session", 3, 80), &e);
    assert_eq!(err.reason, Reason::Conflict);

    // A state an older binary left: cancelled, and the question still open.
    let mut cancelled = s.clone();
    let stale = ask(&mut cancelled, 90);
    let team = cancelled.members[&a.member].team.clone();
    ops::root_cancel_team(&mut cancelled, 91, &hev("root-session", 1_001), &team).unwrap();
    let err = refused(&mut cancelled, &said("root-session", 10, 95), &stale);
    assert_eq!(err.reason, Reason::Cancelled);

    // A question to a seated superior is that superior's to answer.
    let to_superior = ops::escalate(&mut s, 30, &b, None, "which branch?")
        .unwrap()
        .ids[0]
        .clone();
    let err = refused(&mut s, &said(&b.session_id, 4, 50), &to_superior);
    assert_eq!(err.reason, Reason::NoGrant);
    ops::escalation_answer(&mut s, 55, &a, &to_superior, "main").unwrap();
    let err = refused(&mut s, &said(&b.session_id, 4, 60), &to_superior);
    assert_eq!(err.message, "escalation is already answered");
    // The asker who types an answer is told how to record the human's.
    let open = ask(&mut s, 100);
    let err = ops::escalation_answer(&mut s, 101, &a, &open, "yes").unwrap_err();
    assert_eq!(err.reason, Reason::NoGrant);
    assert!(err.message.contains("--evidence"), "{err}");
    let err = ops::escalation_answer(&mut s, 101, &a, &e, "yes").unwrap_err();
    assert_eq!(err.message, "not escalation recipient");
}

// ----- attention budget -----

/// Notices a change should queue under the rule: Act → each distinct bound
/// recipient session other than the author's own; Record → none. The seat
/// rows are checked in `notice_classification_matrix` itself.
fn expected_notices(s: &State, r: &Record, act: bool) -> usize {
    if !act {
        return 0;
    }
    let own = s
        .members
        .get(&r.author)
        .and_then(|m| m.binding.session_id.clone());
    let mut sessions: Vec<_> = r
        .refs
        .iter()
        .filter_map(|m| s.members.get(m).and_then(|m| m.binding.session_id.clone()))
        .filter(|sid| Some(sid) != own.as_ref())
        .collect();
    sessions.sort();
    sessions.dedup();
    sessions.len()
}

/// Every `changed()` call site in src/ops.rs, one row per branch:
/// root_appoint, root_assign, root_dismiss, root_cancel_team, root_hold,
/// root_release, confirm_binding, mark_vacant, bu_open, bu_close, bu_cancel,
/// member_add, member_move, title_set, grant, revoke, duty_issue,
/// duty_respond (accept, decline), duty_progress (unblock, blocked, done,
/// handoff), duty_amend, duty_cancel, duty_wait (set, clear), lease_acquire, lease_renew,
/// lease_release, lease_force_release, escalate (rerouted, raised and
/// superseded), escalation_withdraw, settle_escalations,
/// escalation_answer, rebind (via member_rebind).
#[test]
fn notice_classification_matrix() {
    type Prep = fn(&mut State, &Actor, &Actor, &Actor) -> String;
    type Op = fn(&mut State, &Actor, &Actor, &Actor, &str);
    fn none(_: &mut State, _: &Actor, _: &Actor, _: &Actor) -> String {
        String::new()
    }
    fn duty(s: &mut State, a: &Actor, b: &Actor, _: &Actor) -> String {
        accept(s, a, b)
    }
    fn proposed(s: &mut State, a: &Actor, b: &Actor, _: &Actor) -> String {
        ops::duty_issue(s, 20, a, &b.member, spec()).unwrap().ids[0].clone()
    }
    fn blocked(s: &mut State, a: &Actor, b: &Actor, _: &Actor) -> String {
        let d = accept(s, a, b);
        ops::duty_progress(s, 22, b, &d, DutyStatus::Blocked, Some("stuck")).unwrap();
        d
    }
    fn lease(s: &mut State, a: &Actor, b: &Actor, _: &Actor) -> String {
        accept(s, a, b);
        ops::lease_acquire(s, 22, b, "src/a", LeaseMode::Exclusive, None, "w")
            .unwrap()
            .ids[0]
            .clone()
    }
    fn child_bu(s: &mut State, a: &Actor, b: &Actor, _: &Actor) -> String {
        ops::bu_open(s, 15, a, &b.member, None, &[], &[])
            .unwrap()
            .ids[0]
            .clone()
    }
    fn question(s: &mut State, _: &Actor, b: &Actor, _: &Actor) -> String {
        ops::escalate(s, 30, b, None, "which branch?").unwrap().ids[0].clone()
    }
    fn stranded(s: &mut State, a: &Actor, b: &Actor, c: &Actor) -> String {
        let bu = child_bu(s, a, b, c);
        ops::member_move(s, 16, a, &c.member, &bu).unwrap();
        let e = ops::escalate(s, 30, c, None, "is it frozen?").unwrap().ids[0].clone();
        s.members.get_mut(&b.member).unwrap().binding.state = BindingState::Vacant;
        e
    }
    fn held(s: &mut State, a: &Actor, b: &Actor, _: &Actor) -> String {
        let d = accept(s, a, b);
        ops::root_hold(s, 25, &hev("root-session", 900), &d, "wait").unwrap();
        d
    }
    fn granted(s: &mut State, a: &Actor, b: &Actor, _: &Actor) -> String {
        ops::grant(s, 39, a, &b.member, &[Verb::Assign], &scope())
            .unwrap()
            .ids[0]
            .clone()
    }
    fn assigned(s: &mut State, _: &Actor, _: &Actor, _: &Actor) -> String {
        ops::root_assign(s, 30, &ev(30), &["new-staff".into()], "root").unwrap();
        String::new()
    }
    let rows: Vec<(&str, Prep, Op, bool)> = vec![
        (
            "root_appoint",
            none,
            |s, _, _, _, _| {
                ops::root_appoint(s, 40, &ev(40), "newcmdr", Some("x"), "p", None).unwrap();
            },
            false,
        ),
        (
            "root_appoint (explicit confirmation)",
            |s, _, _, _| {
                for g in s.grants.values_mut().filter(|g| g.grantor.is_none()) {
                    g.evidence = Some(ev(5));
                }
                String::new()
            },
            |s, _, _, _, _| {
                let e = Evidence {
                    strength: Strength::Explicit,
                    ..ev(40)
                };
                ops::root_appoint(s, 40, &e, "root", None, "p", None).unwrap();
            },
            false,
        ),
        (
            "root_assign",
            none,
            |s, _, _, _, _| {
                ops::root_assign(s, 40, &ev(40), &["new-staff".into()], "root").unwrap();
            },
            false,
        ),
        (
            "root_dismiss",
            none,
            |s, _, _, _, _| {
                ops::root_dismiss(s, 40, &hev("root-session", 1_000), "other").unwrap();
            },
            true,
        ),
        (
            "root_cancel_team",
            none,
            |s, _, _, _, _| {
                let t = s.teams.keys().next().unwrap().clone();
                ops::root_cancel_team(s, 40, &hev("root-session", 1_000), &t).unwrap();
            },
            true,
        ),
        (
            "root_hold",
            duty,
            |s, _, _, _, d| {
                ops::root_hold(s, 40, &hev("root-session", 1_000), d, "wait").unwrap();
            },
            true,
        ),
        (
            "root_release",
            held,
            |s, _, _, _, d| {
                ops::root_release(s, 40, &hev("root-session", 1_000), d).unwrap();
            },
            true,
        ),
        (
            "confirm_binding",
            assigned,
            |s, _, _, _, _| {
                ops::confirm_binding(s, 40, "new-staff-session", Tool::Codex, "new-staff").unwrap();
            },
            false,
        ),
        (
            "mark_vacant",
            none,
            |s, _, b, _, _| {
                ops::mark_vacant(s, 40, &b.member, "pager_gone").unwrap();
            },
            false,
        ),
        (
            "bu_open",
            none,
            |s, a, b, _, _| {
                ops::bu_open(s, 40, a, &b.member, None, &[], &[]).unwrap();
            },
            true,
        ),
        (
            "bu_close",
            child_bu,
            |s, a, _, _, bu| {
                ops::bu_close(s, 40, a, bu).unwrap();
            },
            true,
        ),
        (
            "bu_cancel",
            child_bu,
            |s, a, _, _, bu| {
                ops::bu_cancel(s, 40, a, bu, "reorg").unwrap();
            },
            true,
        ),
        (
            "member_add",
            none,
            |s, a, _, _, _| {
                let bu = s.members[&a.member].bu.clone();
                ops::member_add(s, 40, a, &bu, "recruit", None).unwrap();
            },
            false,
        ),
        (
            "member_move",
            child_bu,
            |s, a, _, c, bu| {
                ops::member_move(s, 40, a, &c.member, bu).unwrap();
            },
            true,
        ),
        (
            "title_set",
            none,
            |s, a, b, _, _| {
                ops::title_set(s, 40, a, &b.member, "참군").unwrap();
            },
            false,
        ),
        (
            "grant",
            none,
            |s, a, b, _, _| {
                ops::grant(s, 40, a, &b.member, &[Verb::Assign], &scope()).unwrap();
            },
            false,
        ),
        (
            "revoke",
            granted,
            |s, a, _, _, g| {
                ops::revoke(s, 40, a, g).unwrap();
            },
            true,
        ),
        (
            "duty_issue",
            none,
            |s, a, b, _, _| {
                ops::duty_issue(s, 40, a, &b.member, spec()).unwrap();
            },
            true,
        ),
        (
            "duty_respond accept",
            proposed,
            |s, _, b, _, d| {
                ops::duty_respond(s, 40, b, d, None, true, None).unwrap();
            },
            false,
        ),
        (
            "duty_respond decline",
            proposed,
            |s, _, b, _, d| {
                ops::duty_respond(s, 40, b, d, None, false, Some("no")).unwrap();
            },
            true,
        ),
        (
            "duty_progress unblock",
            blocked,
            |s, _, b, _, d| {
                ops::duty_progress(s, 40, b, d, DutyStatus::Accepted, None).unwrap();
            },
            false,
        ),
        (
            "duty_progress blocked",
            duty,
            |s, _, b, _, d| {
                ops::duty_progress(s, 40, b, d, DutyStatus::Blocked, Some("x")).unwrap();
            },
            true,
        ),
        (
            "duty_progress done",
            duty,
            |s, _, b, _, d| {
                ops::duty_progress(s, 40, b, d, DutyStatus::Done, None).unwrap();
            },
            true,
        ),
        (
            "duty_progress handoff",
            duty,
            |s, _, b, _, d| {
                ops::duty_progress(s, 40, b, d, DutyStatus::HandedOff, Some("to c")).unwrap();
            },
            true,
        ),
        (
            "duty_amend",
            duty,
            |s, a, _, _, d| {
                let v = s.duties[d].version;
                ops::duty_amend(s, 40, a, d, v, spec()).unwrap();
            },
            true,
        ),
        (
            "duty_cancel",
            duty,
            |s, a, _, _, d| {
                ops::duty_cancel(s, 40, a, d, "drop").unwrap();
            },
            true,
        ),
        (
            "duty_wait",
            duty,
            |s, _, b, _, d| {
                let on = ops::WaitFor::Member("other".into());
                ops::duty_wait(s, 40, b, d, wait_spec(on), None).unwrap();
            },
            false,
        ),
        (
            "duty_wait clear",
            |s, a, b, _| {
                let d = accept(s, a, b);
                let on = ops::WaitFor::Lease("src/a".into());
                ops::duty_wait(s, 22, b, &d, wait_spec(on), None).unwrap();
                d
            },
            |s, _, b, _, d| {
                ops::duty_wait(s, 40, b, d, None, None).unwrap();
            },
            false,
        ),
        (
            "lease_acquire",
            duty,
            |s, _, b, _, _| {
                ops::lease_acquire(s, 40, b, "src/b", LeaseMode::Exclusive, None, "w").unwrap();
            },
            false,
        ),
        (
            "lease_renew",
            lease,
            |s, _, b, _, l| {
                ops::lease_renew(s, 40, b, l, None).unwrap();
            },
            false,
        ),
        (
            "lease_release",
            lease,
            |s, _, b, _, l| {
                ops::lease_release(s, 40, b, l).unwrap();
            },
            false,
        ),
        (
            "lease_force_release",
            lease,
            |s, a, _, _, l| {
                ops::lease_force_release(s, 40, a, l, "needed").unwrap();
            },
            true,
        ),
        (
            "escalate rerouted",
            stranded,
            |s, _, _, c, _| {
                ops::escalate(s, 40, c, None, "is it frozen?").unwrap();
            },
            true,
        ),
        (
            "escalate raised",
            none,
            |s, _, b, _, _| {
                ops::escalate(s, 40, b, None, "which branch?").unwrap();
            },
            true,
        ),
        (
            "escalate superseded",
            question,
            |s, _, b, _, _| {
                ops::escalate(s, 40, b, None, "which tag?").unwrap();
            },
            true,
        ),
        (
            "escalation_withdraw",
            question,
            |s, _, b, _, e| {
                ops::escalation_withdraw(s, 40, b, e, None).unwrap();
            },
            true,
        ),
        (
            "settle_escalations",
            stranded,
            |s, _, _, _, _| {
                ops::settle_escalations(s, 40);
            },
            true,
        ),
        (
            "escalation_answer",
            question,
            |s, a, _, _, e| {
                ops::escalation_answer(s, 40, a, e, "main").unwrap();
            },
            true,
        ),
        (
            "rebind",
            none,
            |s, a, b, _, _| {
                ops::member_rebind(s, 40, a, &b.member, "child-next").unwrap();
            },
            false,
        ),
    ];
    for (name, prep, op, act) in rows {
        let (mut s, a, b, c) = setup();
        let arg = prep(&mut s, &a, &b, &c);
        s.outbox.clear();
        let records = s.records.len();
        op(&mut s, &a, &b, &c, &arg);
        let added = &s.records[records..];
        assert_eq!(added.len(), 1, "{name}: one team record per event");
        // Seat rows are neither Act nor Record: one page, at the alias of
        // the seat the operation left pending.
        if ["root_appoint", "root_assign", "member_add", "rebind"].contains(&name) {
            assert!(!act, "{name}: a seat row is listed as non-Act");
            assert_eq!(s.outbox.len(), 1, "{name}: one seat page");
            let n = &s.outbox[0];
            let seat = &s.members[&n.to_member].binding;
            assert_eq!(seat.state, BindingState::Pending, "{name}");
            assert_eq!(n.target, seat.alias, "{name}");
            continue;
        }
        let want: usize = added.iter().map(|r| expected_notices(&s, r, act)).sum();
        assert_eq!(s.outbox.len(), want, "{name}: notices");
        if act {
            assert!(
                want > 0,
                "{name}: an Act row must reach someone in this fixture"
            );
        }
    }
}

#[test]
fn record_rows_would_have_reached_someone() {
    // Record really suppresses: accept's record names the bound issuer.
    let (mut s, a, b, _) = setup();
    let d = ops::duty_issue(&mut s, 20, &a, &b.member, spec())
        .unwrap()
        .ids[0]
        .clone();
    s.outbox.clear();
    ops::duty_respond(&mut s, 21, &b, &d, None, true, None).unwrap();
    let r = s.records.last().unwrap();
    assert_eq!(r.refs, vec![a.member.clone()]);
    assert_eq!(expected_notices(&s, r, true), 1);
    assert!(s.outbox.is_empty());
}

#[test]
fn composite_ops_notice_totals() {
    // bu_open with verbs: the bu opening (Act) and the grant inside it (Record).
    let (mut s, a, b, _) = setup();
    s.outbox.clear();
    let records = s.records.len();
    ops::bu_open(&mut s, 40, &a, &b.member, None, &[Verb::Assign], &scope()).unwrap();
    let added: Vec<_> = s.records[records..]
        .iter()
        .map(|r| r.text.clone())
        .collect();
    assert_eq!(added.len(), 2, "{added:?}");
    assert!(added.iter().any(|t| t.contains("delegated")));
    assert!(added.iter().any(|t| t.contains("opened")));
    assert_eq!(
        s.outbox.len(),
        1,
        "only the opening interrupts the new head"
    );
    assert_eq!(s.outbox[0].target, b.session_id);
    // A dismissal that strands an escalation: the dismissal, then the reroute.
    let (mut s, a, b, c) = chain();
    ops::escalate(&mut s, 30, &c, None, "is it frozen?").unwrap();
    s.outbox.clear();
    let records = s.records.len();
    ops::root_dismiss(&mut s, 40, &hev("root-session", 1_000), "child").unwrap();
    ops::settle_escalations(&mut s, 41);
    let added = &s.records[records..];
    assert!(added.iter().any(|r| r.text.contains("rerouted")));
    let want: usize = added.iter().map(|r| expected_notices(&s, r, true)).sum();
    assert_eq!(s.outbox.len(), want);
    assert!(
        s.outbox
            .iter()
            .any(|n| n.target == a.session_id && n.body.contains("rerouted"))
    );
    let _ = b;
}

#[test]
fn duplicate_pending_notice_not_queued() {
    let (mut s, a, b, _) = setup();
    let d = accept(&mut s, &a, &b);
    s.outbox.clear();
    // The same change twice (new record ids): one pending notice.
    ops::duty_progress(&mut s, 30, &b, &d, DutyStatus::Blocked, Some("stuck")).unwrap();
    ops::duty_progress(&mut s, 31, &b, &d, DutyStatus::Accepted, None).unwrap();
    ops::duty_progress(&mut s, 32, &b, &d, DutyStatus::Blocked, Some("stuck")).unwrap();
    assert_eq!(s.outbox.len(), 1);
    let ids: Vec<_> = s
        .records
        .iter()
        .rev()
        .take(3)
        .map(|r| r.id.clone())
        .collect();
    assert_eq!(ids.len(), 3);
    // Still one while a flush holds it.
    s.outbox[0].claimed_at = Some(33);
    ops::duty_progress(&mut s, 34, &b, &d, DutyStatus::Accepted, None).unwrap();
    ops::duty_progress(&mut s, 35, &b, &d, DutyStatus::Blocked, Some("stuck")).unwrap();
    assert_eq!(s.outbox.len(), 1);
    // A notice migrated from schema 1 (text derived from its v1 body, which
    // had no note) dedupes too.
    let n = s.outbox[0].clone();
    let line = n.body.lines().next().unwrap();
    let migrated = notice_key(&line.replacen(" — r-", " — r-9", 1));
    assert_eq!(format!("{migrated}\nstuck"), n.text);
    // Delivered and gone: the same change again is a new notice.
    s.outbox.clear();
    ops::duty_progress(&mut s, 36, &b, &d, DutyStatus::Accepted, None).unwrap();
    ops::duty_progress(&mut s, 37, &b, &d, DutyStatus::Blocked, Some("stuck")).unwrap();
    assert_eq!(s.outbox.len(), 1);
}

#[test]
fn a_report_reaches_the_issuer_with_its_note() {
    let (mut s, a, b, _) = setup();
    let issue = |s: &mut State| {
        let d = ops::duty_issue(s, 20, &a, &b.member, spec()).unwrap().ids[0].clone();
        s.outbox.clear();
        d
    };
    let d = issue(&mut s);
    ops::duty_respond(&mut s, 21, &b, &d, None, true, None).unwrap();
    ops::duty_progress(&mut s, 22, &b, &d, DutyStatus::Blocked, Some("needs a key")).unwrap();
    assert!(
        s.outbox[0].body.ends_with("\nneeds a key"),
        "{}",
        s.outbox[0].body
    );
    ops::duty_progress(&mut s, 23, &b, &d, DutyStatus::Accepted, None).unwrap();
    s.outbox.clear();
    let note = "Two pages checked.\nOne is cut off: see review.md:8";
    let done = ops::duty_progress(&mut s, 24, &b, &d, DutyStatus::Done, Some(note)).unwrap();
    let body = &s.outbox[0].body;
    let (first, rest) = body.split_once('\n').unwrap();
    assert!(
        first.contains(&format!("duty {d} progress: Done")),
        "{body}"
    );
    assert_eq!(rest, note);
    assert_eq!(s.outbox.len(), 1, "one notice, not one per part");
    assert!(
        done.summary.contains("notice carries your note"),
        "the worker learns that no second message is needed: {}",
        done.summary
    );
    // The duty keeps the note; the team record repeats only the fact.
    let record = s.records.last().unwrap();
    assert_eq!(record.text, format!("duty {d} progress: Done"));

    // Nothing to add: the notice is the one line it was.
    let d = issue(&mut s);
    ops::duty_respond(&mut s, 25, &b, &d, None, true, None).unwrap();
    let done = ops::duty_progress(&mut s, 26, &b, &d, DutyStatus::Done, Some("  ")).unwrap();
    assert!(s.outbox[0].body.ends_with("gaebu me"));
    assert!(!done.summary.contains("note"), "{}", done.summary);

    let d = issue(&mut s);
    ops::duty_respond(&mut s, 27, &b, &d, None, false, Some("wrong repository")).unwrap();
    assert!(s.outbox[0].body.ends_with("\nwrong repository"));

    // No program argument can hold a NUL, so it must not keep a notice back.
    let d = issue(&mut s);
    ops::duty_respond(&mut s, 28, &b, &d, None, true, None).unwrap();
    ops::duty_progress(&mut s, 29, &b, &d, DutyStatus::Done, Some("a\0b")).unwrap();
    assert!(s.outbox[0].body.ends_with("\nab"));
}

#[test]
fn a_worker_learns_when_no_session_can_read_the_note() {
    for state in [BindingState::Pending, BindingState::Vacant] {
        let (mut s, a, b, _) = setup();
        let accepted = accept(&mut s, &a, &b);
        let d = ops::duty_issue(&mut s, 29, &a, &b.member, spec()).unwrap();
        let seat = &mut s.members.get_mut(&a.member).unwrap().binding;
        seat.state = state;
        if state == BindingState::Pending {
            seat.session_id = None;
        }
        let done = ops::duty_progress(&mut s, 30, &b, &accepted, DutyStatus::Done, Some("ok"));
        let declined = ops::duty_respond(&mut s, 31, &b, &d.ids[0], None, false, Some("no"));
        for outcome in [done, declined] {
            let summary = outcome.unwrap().summary;
            assert!(
                summary.ends_with("your note may stay unread"),
                "{state:?}: {summary}"
            );
        }
    }
}

#[test]
fn a_long_note_is_cut_in_the_notice_and_says_where_the_rest_is() {
    let (mut s, a, b, _) = setup();
    let d = ops::duty_issue(&mut s, 20, &a, &b.member, spec())
        .unwrap()
        .ids[0]
        .clone();
    ops::duty_respond(&mut s, 21, &b, &d, None, true, None).unwrap();
    s.outbox.clear();
    let note = "가".repeat(9_000);
    ops::duty_progress(&mut s, 22, &b, &d, DutyStatus::Done, Some(&note)).unwrap();
    let body = &s.outbox[0].body;
    assert!(body.chars().count() < 4_300, "{}", body.chars().count());
    assert!(
        body.ends_with(&format!("(5000 more characters: gaebu duty show {d})")),
        "{}",
        body.chars().rev().take(80).collect::<String>()
    );
    assert_eq!(s.duties[&d].note.as_deref(), Some(note.as_str()));
}

#[test]
fn hold_survives_cancel_with_terminal_stage() {
    use gaebu::stage::{Stage, stage};
    type Cancel = fn(&mut State, &Actor, &str);
    let cancels: [(&str, Cancel); 3] = [
        ("duty", |s, a, d| {
            ops::duty_cancel(s, 40, a, d, "drop").unwrap();
        }),
        ("bu", |s, a, d| {
            let bu = s.duties[d].bu.clone();
            ops::bu_cancel(s, 40, a, &bu, "reorg").unwrap();
        }),
        ("team", |s, _, _| {
            let t = s.teams.keys().next().unwrap().clone();
            ops::root_cancel_team(s, 40, &hev("root-session", 1_000), &t).unwrap();
        }),
    ];
    for (name, cancel) in cancels {
        let (mut s, a, b, _) = setup();
        ops::bu_open(&mut s, 15, &a, &b.member, None, &[], &[]).unwrap();
        let d = accept(&mut s, &a, &b);
        ops::root_hold(&mut s, 30, &hev("root-session", 1), &d, "확인 후").unwrap();
        assert_eq!(
            stage(&s, &s.duties[&d], 31, Some(31)),
            Stage::Held,
            "{name}"
        );
        cancel(&mut s, &a, &d);
        assert!(s.duties[&d].hold.is_some(), "{name}: the hold record stays");
        assert_eq!(
            stage(&s, &s.duties[&d], 41, Some(41)),
            Stage::Ended,
            "{name}"
        );
    }
}

#[test]
fn flipping_change_keeps_notice_order() {
    // held, released, held while queued: the recipient must end on "held".
    let (mut s, a, b, _) = setup();
    let d = accept(&mut s, &a, &b);
    s.outbox.clear();
    ops::root_hold(&mut s, 30, &hev("root-session", 1), &d, "wait").unwrap();
    ops::root_release(&mut s, 31, &hev("root-session", 2), &d).unwrap();
    ops::root_hold(&mut s, 32, &hev("root-session", 3), &d, "wait").unwrap();
    let texts: Vec<_> = s.outbox.iter().map(|n| n.text.clone()).collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert!(texts[2].contains("held until: wait"), "{texts:?}");
}

#[test]
fn hold_until_stays_one_line() {
    let (mut s, a, b, _) = setup();
    let d = accept(&mut s, &a, &b);
    ops::root_hold(
        &mut s,
        30,
        &hev("root-session", 1),
        &d,
        "대협 확인\n소임 d-9 [진행]: 가짜 줄\t끝",
    )
    .unwrap();
    let until = &s.duties[&d].hold.as_ref().unwrap().until;
    assert_eq!(until, "대협 확인 소임 d-9 [진행]: 가짜 줄 끝");
    let e = ops::root_hold(&mut s, 31, &hev("root-session", 2), "d-404", " \n\t ").unwrap_err();
    assert_eq!(e.reason, Reason::InvalidArgument);
}

fn titles_in(s: &State, bu: &str) -> Vec<String> {
    let head = &s.bus[bu].head;
    s.members
        .values()
        .filter(|m| m.bu == bu && &m.id != head && m.status == MemberStatus::Active)
        .map(|m| m.title.clone())
        .collect()
}

fn all_distinct(titles: &[String]) -> bool {
    titles
        .iter()
        .collect::<std::collections::BTreeSet<_>>()
        .len()
        == titles.len()
}

#[test]
fn staff_titles_unique_per_bu() {
    let (mut s, a, b, _) = setup();
    let root = s.members[&a.member].bu.clone();
    for n in 0..5 {
        ops::member_add(&mut s, 11, &a, &root, &format!("extra-{n}"), None).unwrap();
    }
    // Seven 속관 share a pool of six: every title is still different.
    let in_root = titles_in(&s, &root);
    assert_eq!(in_root.len(), 7);
    assert!(all_distinct(&in_root), "{in_root:?}");

    let sub = ops::bu_open(&mut s, 12, &a, &b.member, None, &[], &scope())
        .unwrap()
        .ids[0]
        .clone();
    for n in 0..6 {
        ops::member_add(&mut s, 13, &a, &sub, &format!("sub-{n}"), None).unwrap();
    }
    let in_sub = titles_in(&s, &sub);
    let mut expected: Vec<&str> = gaebu::titles::SUB_STAFF.to_vec();
    expected.sort_unstable();
    let mut got: Vec<&str> = in_sub.iter().map(String::as_str).collect();
    got.sort_unstable();
    assert_eq!(got, expected);
    // The two bus draw separately, so a title can appear in both.
    let in_root = titles_in(&s, &root);
    assert!(
        in_sub.iter().any(|title| in_root.contains(title)),
        "{in_root:?} {in_sub:?}"
    );
}

#[test]
fn titles_follow_seat() {
    let (mut s, a, b, c) = setup();
    let root = s.members[&a.member].bu.clone();
    let named = ops::member_add(&mut s, 11, &a, &root, "named", Some("책사"))
        .unwrap()
        .ids[0]
        .clone();
    ops::title_set(&mut s, 11, &a, &c.member, "종사중랑").unwrap();
    let sub = ops::bu_open(&mut s, 12, &a, &b.member, None, &[], &scope())
        .unwrap()
        .ids[0]
        .clone();
    assert!(gaebu::titles::HEAD.contains(&s.members[&b.member].title.as_str()));

    // 종사중랑 exists only in the commander's bu; the seat below draws anew.
    ops::member_move(&mut s, 13, &a, &c.member, &sub).unwrap();
    let moved = s.members[&c.member].title.clone();
    assert!(
        gaebu::titles::SUB_STAFF.contains(&moved.as_str()),
        "{moved}"
    );
    // A title the pools do not hand out stays with the member.
    ops::member_move(&mut s, 14, &a, &named, &sub).unwrap();
    assert_eq!(s.members[&named].title, "책사");

    for n in 0..2 {
        ops::member_add(&mut s, 15, &a, &sub, &format!("sub-{n}"), None).unwrap();
    }
    ops::bu_close(&mut s, 16, &a, &sub).unwrap();
    // The former head is 속관 of the commander's bu again, and nobody who
    // came back holds a title already used there.
    let head = s.members[&b.member].title.clone();
    assert!(gaebu::titles::ROOT_STAFF.contains(&head.as_str()), "{head}");
    let in_root = titles_in(&s, &root);
    assert_eq!(in_root.len(), 5);
    assert!(all_distinct(&in_root), "{in_root:?}");
    assert_eq!(s.members[&named].title, "책사");
}

#[test]
fn ambiguous_title_reference_refused() {
    let (mut s, a, b, c) = setup();
    let team = s.members[&a.member].team.clone();
    let root = s.members[&a.member].bu.clone();
    let sub = ops::bu_open(&mut s, 11, &a, &b.member, None, &[], &scope())
        .unwrap()
        .ids[0]
        .clone();
    let below = ops::member_add(&mut s, 12, &a, &sub, "below", Some("장사"))
        .unwrap()
        .ids[0]
        .clone();
    ops::title_set(&mut s, 13, &a, &c.member, "장사").unwrap();
    assert_eq!(s.members[&c.member].bu, root);

    let by_title = authz::resolve_member(&s, Some(&team), "장사").unwrap_err();
    assert_eq!(by_title.reason, Reason::NotFound);
    assert_eq!(
        authz::resolve_member(&s, Some(&team), "below").unwrap(),
        below
    );
    assert_eq!(
        authz::resolve_member(&s, Some(&team), "other").unwrap(),
        c.member
    );
}

#[test]
fn dismissed_seat_frees_its_title() {
    let (mut s, a, _, _) = setup();
    let root = s.members[&a.member].bu.clone();
    for n in 0..4 {
        ops::member_add(&mut s, 11, &a, &root, &format!("extra-{n}"), None).unwrap();
    }
    // Six 속관 hold the whole pool; one leaves and a newcomer takes its title.
    assert_eq!(titles_in(&s, &root).len(), 6);
    let leaving = s
        .members
        .values()
        .find(|m| m.binding.alias == "extra-0")
        .unwrap()
        .clone();
    let said = Evidence {
        session_id: "user".into(),
        prompt_seq: 12,
        sha256: "hash".into(),
        attest: Attest::Fixture,
        quote: "extra-0 may leave".into(),
        at: 12,
        strength: Strength::default(),
    };
    ops::root_dismiss(&mut s, 12, &said, "extra-0").unwrap();
    let newcomer = ops::member_add(&mut s, 13, &a, &root, "newcomer", None)
        .unwrap()
        .ids[0]
        .clone();
    assert_eq!(s.members[&newcomer].title, leaving.title);
}

#[test]
fn head_titles_unique_in_team() {
    let (mut s, a, _, _) = setup();
    let root = s.members[&a.member].bu.clone();
    let mut heads = Vec::new();
    for n in 0..gaebu::titles::HEAD.len() {
        let id = ops::member_add(&mut s, 11, &a, &root, &format!("head-{n}"), None)
            .unwrap()
            .ids[0]
            .clone();
        ops::bu_open(&mut s, 12, &a, &id, None, &[], &scope()).unwrap();
        heads.push(s.members[&id].title.clone());
    }
    let mut expected: Vec<&str> = gaebu::titles::HEAD.to_vec();
    expected.sort_unstable();
    let mut got: Vec<&str> = heads.iter().map(String::as_str).collect();
    got.sort_unstable();
    assert_eq!(got, expected);
}

#[test]
fn bu_depth_limit() {
    let (mut s, a, b, c) = setup();
    let sub = ops::bu_open(&mut s, 11, &a, &b.member, None, &[Verb::Open], &scope())
        .unwrap()
        .ids[0]
        .clone();
    ops::member_move(&mut s, 12, &a, &c.member, &sub).unwrap();
    let before = s.clone();

    // b heads a bu below the commander's: it may recruit, not open another.
    let opened = ops::bu_open(&mut s, 13, &b, &c.member, None, &[], &scope()).unwrap_err();
    assert_eq!(opened.reason, Reason::DepthLimit);
    assert_eq!(opened.reason.as_str(), "depth_limit");
    assert_eq!(s, before);

    let spec = ops::BuFormSpec {
        head: c.member.clone(),
        ..Default::default()
    };
    let formed = ops::bu_form(&mut s, 14, &b, &spec).unwrap_err();
    assert_eq!(formed.reason, Reason::DepthLimit);
    assert_eq!(s, before);
}

#[test]
fn stop_work_notices_are_marked_for_release() {
    let (mut s, a, b, c) = setup();
    let kind_of_last = |s: &mut State| {
        let kind = s.outbox.last().expect("a notice was queued").kind;
        s.outbox.clear();
        kind
    };
    let duty = ops::duty_issue(&mut s, 20, &a, &b.member, spec())
        .unwrap()
        .ids[0]
        .clone();
    assert_eq!(kind_of_last(&mut s), NoticeKind::Update);

    // A hold is spoken in a session of the team it covers.
    let said = |seq: u64| Evidence {
        session_id: "root-session".into(),
        ..ev(seq)
    };
    ops::root_hold(&mut s, 21, &said(21), &duty, "until reviewed").unwrap();
    assert_eq!(kind_of_last(&mut s), NoticeKind::Release);
    ops::root_release(&mut s, 22, &said(22), &duty).unwrap();
    assert_eq!(kind_of_last(&mut s), NoticeKind::Update);
    ops::duty_cancel(&mut s, 23, &a, &duty, "no longer needed").unwrap();
    assert_eq!(kind_of_last(&mut s), NoticeKind::Release);

    let bu = ops::bu_open(&mut s, 24, &a, &b.member, None, &[], &scope())
        .unwrap()
        .ids[0]
        .clone();
    assert_eq!(kind_of_last(&mut s), NoticeKind::Update);
    ops::bu_cancel(&mut s, 25, &a, &bu, "stop").unwrap();
    assert_eq!(kind_of_last(&mut s), NoticeKind::Release);

    ops::root_dismiss(&mut s, 26, &ev(26), "other").unwrap();
    assert_eq!(kind_of_last(&mut s), NoticeKind::Release);
    assert_eq!(s.members[&c.member].status, MemberStatus::Dismissed);
    ops::root_cancel_team(&mut s, 27, &ev(27), "test").unwrap();
    assert_eq!(kind_of_last(&mut s), NoticeKind::Release);
}

fn wait_spec(on: ops::WaitFor) -> Option<ops::WaitSpec> {
    Some(ops::WaitSpec {
        on,
        ttl_ms: None,
        note: "check running".into(),
    })
}

#[test]
fn duty_wait_records_a_lease_or_member_wait() {
    let (mut s, a, b, c) = setup();
    let d = accept(&mut s, &a, &b);
    assert_eq!(s.duties[&d].version, 2);

    let on = ops::WaitFor::Lease("src/a".into());
    ops::duty_wait(&mut s, 30, &b, &d, wait_spec(on), Some(2)).unwrap();
    let duty = &s.duties[&d];
    assert_eq!(duty.status, DutyStatus::Accepted);
    assert_eq!(duty.version, 3);
    assert_eq!(
        duty.wait,
        Some(Wait {
            on: WaitOn::Lease {
                key: "src/a".into()
            },
            note: "check running".into(),
            at: 30,
            until: 30 + 30 * 60_000,
        })
    );

    // A member is named by alias; the TTL is capped as a lease's is.
    let day = Some(24 * 60 * 60_000);
    let spec = ops::WaitSpec {
        on: ops::WaitFor::Member("other".into()),
        ttl_ms: day,
        note: String::new(),
    };
    ops::duty_wait(&mut s, 40, &b, &d, Some(spec), None).unwrap();
    let wait = s.duties[&d].wait.clone().unwrap();
    assert_eq!(
        wait.on,
        WaitOn::Member {
            id: c.member.clone()
        }
    );
    assert_eq!(wait.until, 40 + 8 * 60 * 60_000);

    ops::duty_wait(&mut s, 50, &b, &d, None, Some(4)).unwrap();
    assert_eq!(s.duties[&d].wait, None);
    assert_eq!(s.duties[&d].version, 5);
}

#[test]
fn duty_wait_refusals() {
    let (mut s, a, b, c) = setup();
    let lease = |key: &str| wait_spec(ops::WaitFor::Lease(key.into()));
    let member = |who: &str| wait_spec(ops::WaitFor::Member(who.into()));
    let reason = |r: gaebu::Result<ops::Outcome>| r.unwrap_err().reason;

    let d = ops::duty_issue(&mut s, 20, &a, &b.member, spec())
        .unwrap()
        .ids[0]
        .clone();
    // A proposed duty waits on its assignee already.
    let r = ops::duty_wait(&mut s, 30, &b, &d, lease("src/a"), None);
    assert_eq!(reason(r), Reason::Conflict);
    ops::duty_respond(&mut s, 21, &b, &d, None, true, None).unwrap();

    // Only the assignee records a wait.
    for other in [&a, &c] {
        let r = ops::duty_wait(&mut s, 30, other, &d, lease("src/a"), None);
        assert_eq!(reason(r), Reason::NoGrant);
    }
    let r = ops::duty_wait(&mut s, 30, &b, &d, lease("src/a"), Some(1));
    assert_eq!(reason(r), Reason::Conflict, "stale version");

    // The key lies in this duty's own scope, not merely in another accepted
    // duty of the same assignee.
    let docs = DutySpec {
        scope: vec!["docs/**".into()],
        ..spec()
    };
    let other = ops::duty_issue(&mut s, 22, &a, &b.member, docs)
        .unwrap()
        .ids[0]
        .clone();
    ops::duty_respond(&mut s, 23, &b, &other, None, true, None).unwrap();
    let r = ops::duty_wait(&mut s, 30, &b, &d, lease("docs/a"), None);
    assert_eq!(reason(r), Reason::OutOfScope);
    assert!(ops::duty_wait(&mut s, 30, &b, &other, lease("docs/a"), None).is_ok());

    let r = ops::duty_wait(&mut s, 30, &b, &d, member("child"), None);
    assert_eq!(reason(r), Reason::InvalidArgument, "not on oneself");
    let zero = ops::WaitSpec {
        on: ops::WaitFor::Lease("src/a".into()),
        ttl_ms: Some(0),
        note: String::new(),
    };
    let r = ops::duty_wait(&mut s, 30, &b, &d, Some(zero), None);
    assert_eq!(reason(r), Reason::InvalidArgument, "zero TTL");
    let r = ops::duty_wait(&mut s, 30, &b, &d, None, None);
    assert_eq!(reason(r), Reason::Conflict, "nothing to clear");

    // A blocked duty already waits on its issuer.
    ops::duty_progress(&mut s, 31, &b, &d, DutyStatus::Blocked, Some("stuck")).unwrap();
    let r = ops::duty_wait(&mut s, 32, &b, &d, lease("src/a"), None);
    assert_eq!(reason(r), Reason::Conflict);
    ops::duty_progress(&mut s, 33, &b, &d, DutyStatus::Accepted, None).unwrap();

    // Under a human hold the duty waits on nobody here.
    ops::root_hold(&mut s, 34, &hev("root-session", 900), &d, "wait").unwrap();
    let r = ops::duty_wait(&mut s, 35, &b, &d, lease("src/a"), None);
    assert_eq!(reason(r), Reason::Held);
}

#[test]
fn duty_wait_names_a_member_of_its_own_team() {
    let (mut st, one, _, _, _) = cross_team_setup();
    let d = st
        .duties
        .values()
        .find(|d| d.assignee == one.member)
        .unwrap()
        .id
        .clone();
    let on = ops::WaitFor::Member("second-worker".into());
    let error = ops::duty_wait(&mut st, 40, &one, &d, wait_spec(on), None).unwrap_err();
    assert_eq!(error.reason, Reason::NotMember);
}

#[test]
fn duty_wait_clears_when_the_duty_moves() {
    type Move = fn(&mut State, &Actor, &Actor, &str);
    let moves: Vec<(&str, Move)> = vec![
        ("block", |s, _, b, d| {
            ops::duty_progress(s, 40, b, d, DutyStatus::Blocked, Some("x")).unwrap();
        }),
        ("done", |s, _, b, d| {
            ops::duty_progress(s, 40, b, d, DutyStatus::Done, Some("ok")).unwrap();
        }),
        ("handoff", |s, _, b, d| {
            ops::duty_progress(s, 40, b, d, DutyStatus::HandedOff, Some("to c")).unwrap();
        }),
        ("amend", |s, a, _, d| {
            let version = s.duties[d].version;
            ops::duty_amend(s, 40, a, d, version, spec()).unwrap();
        }),
        ("cancel", |s, a, _, d| {
            ops::duty_cancel(s, 40, a, d, "stop").unwrap();
        }),
        ("dismiss", |s, _, _, _| {
            ops::root_dismiss(s, 40, &hev("root-session", 1_000), "child").unwrap();
        }),
        ("cancel team", |s, _, _, _| {
            let team = s.teams.keys().next().unwrap().clone();
            ops::root_cancel_team(s, 40, &hev("root-session", 1_000), &team).unwrap();
        }),
    ];
    for (name, step) in moves {
        let (mut s, a, b, _) = setup();
        let d = accept(&mut s, &a, &b);
        let on = ops::WaitFor::Lease("src/a".into());
        ops::duty_wait(&mut s, 30, &b, &d, wait_spec(on), None).unwrap();
        step(&mut s, &a, &b, &d);
        assert_eq!(s.duties[&d].wait, None, "{name}");
    }
}

#[test]
fn duty_wait_refuses_a_dismissed_member() {
    let (mut s, a, b, c) = setup();
    let d = accept(&mut s, &a, &b);
    // Named by id, a dismissed member still resolves; it cannot be waited on.
    s.members.get_mut(&c.member).unwrap().status = MemberStatus::Dismissed;
    let on = ops::WaitFor::Member(c.member.clone());
    let error = ops::duty_wait(&mut s, 30, &b, &d, wait_spec(on), None).unwrap_err();
    assert_eq!(error.reason, Reason::NotMember);
}

/// Everyone in the fixture's team, cancelled by the human's words at 100.
fn cancelled_team() -> (State, Actor, Actor, Actor) {
    let (mut s, a, b, c) = setup();
    ops::root_cancel_team(&mut s, 100, &ev(100), "test").unwrap();
    (s, a, b, c)
}

#[test]
fn cancelled_team_frees_its_aliases_and_sessions() {
    let (mut s, a, b, _) = cancelled_team();
    // The old seat still answers for its session while it has no other, so
    // its card can say what was cancelled, but it cannot act.
    assert_eq!(
        authz::member_for_session(&s, "root-session").unwrap().id,
        a.member
    );
    assert_eq!(
        authz::check_actor(&s, &a).unwrap_err().reason,
        Reason::Cancelled
    );

    let out = ops::root_appoint(&mut s, 101, &ev(101), "root", Some("next"), "p", None).unwrap();
    let boss = out.ids[0].clone();
    let bound = ops::confirm_binding(&mut s, 102, "root-session", Tool::Codex, "root").unwrap();
    assert_eq!(bound.as_ref(), Some(&boss));
    assert_eq!(
        authz::member_for_session(&s, "root-session").unwrap().id,
        boss
    );

    let out = ops::root_assign(&mut s, 103, &ev(103), &["child".into()], "root").unwrap();
    assert_ne!(out.ids[0], b.member);
    assert_eq!(s.members[&out.ids[0]].superior.as_ref(), Some(&boss));
    assert_eq!(
        authz::resolve_member(&s, None, "child").unwrap(),
        out.ids[0]
    );
    // A later directive about the alias means its live seat.
    let gone = ops::root_dismiss(&mut s, 200, &ev(200), "child").unwrap();
    assert_eq!(gone.ids, out.ids);
}

#[test]
fn own_new_seat_binds_beside_a_cancelled_one() {
    let (mut s, _, _, _) = cancelled_team();
    let mut out =
        ops::root_appoint(&mut s, 101, &ev(101), "root", Some("next"), "p", None).unwrap();
    ops::bind_own_seat(&mut s, 101, "root-session", Tool::Codex, "root", &mut out).unwrap();
    assert_eq!(s.members[&out.ids[0]].binding.state, BindingState::Bound);
}

#[test]
fn member_of_a_cancelled_bu_can_be_seated_again() {
    let (mut s, a, b, c) = setup();
    let bu = ops::bu_open(&mut s, 14, &a, &b.member, None, &[], &scope())
        .unwrap()
        .ids[0]
        .clone();
    ops::member_move(&mut s, 15, &a, &c.member, &bu).unwrap();
    ops::bu_cancel(&mut s, 16, &a, &bu, "stop").unwrap();
    let root = s_bu(&a, &s);
    let new = ops::member_add(&mut s, 17, &a, &root, "other", None)
        .unwrap()
        .ids[0]
        .clone();
    assert_ne!(new, c.member);
    assert_eq!(authz::resolve_member(&s, None, "other").unwrap(), new);
}

#[test]
fn hold_refuses_work_that_already_ended() {
    let (mut s, a, b, _) = setup();
    let duty = accept(&mut s, &a, &b);
    ops::duty_progress(&mut s, 22, &b, &duty, DutyStatus::Done, None).unwrap();
    let error = ops::root_hold(&mut s, 30, &hev("root-session", 30), &duty, "review").unwrap_err();
    assert_eq!(error.reason, Reason::Conflict);
    assert!(error.message.contains("done"), "{}", error.message);
    assert!(s.duties[&duty].hold.is_none());

    let bu = ops::bu_open(&mut s, 31, &a, &b.member, None, &[], &scope())
        .unwrap()
        .ids[0]
        .clone();
    ops::bu_cancel(&mut s, 32, &a, &bu, "stop").unwrap();
    assert_eq!(
        ops::root_hold(&mut s, 33, &hev("root-session", 33), &bu, "review")
            .unwrap_err()
            .reason,
        Reason::Cancelled
    );
}

#[test]
fn repeated_hold_never_reports_a_condition_it_did_not_set() {
    let (mut s, a, b, _) = setup();
    let duty = accept(&mut s, &a, &b);
    let words = hev("root-session", 30);
    let until = |s: &State| s.duties[&duty].hold.as_ref().map(|h| h.until.clone());

    ops::root_hold(&mut s, 30, &words, &duty, "first review").unwrap();
    ops::root_hold(&mut s, 31, &words, &duty, "first review").unwrap();
    let error = ops::root_hold(&mut s, 32, &words, &duty, "second review").unwrap_err();
    assert_eq!(error.reason, Reason::Conflict);
    assert!(error.message.contains("first review"), "{}", error.message);
    assert_eq!(until(&s).as_deref(), Some("first review"));

    // Released and held again within one prompt: each applies.
    ops::root_release(&mut s, 33, &words, &duty).unwrap();
    assert_eq!(
        ops::root_release(&mut s, 33, &words, &duty)
            .unwrap()
            .summary,
        "already released"
    );
    ops::root_hold(&mut s, 34, &words, &duty, "second review").unwrap();
    // Those words already released it once, so releasing again is a retry.
    let error = ops::root_release(&mut s, 35, &words, &duty).unwrap_err();
    assert_eq!(error.reason, Reason::NoUserEvidence);
    assert_eq!(until(&s).as_deref(), Some("second review"));
}

#[test]
fn repeated_appoint_applies_or_refuses_what_changed() {
    let mut s = State::default();
    let inferred = ev(10);
    let boss = ops::root_appoint(&mut s, 10, &inferred, "boss", Some("one"), "p", None)
        .unwrap()
        .ids[0]
        .clone();
    assert_eq!(
        ops::root_appoint(&mut s, 11, &inferred, "boss", Some("two"), "p", None)
            .unwrap_err()
            .reason,
        Reason::Conflict
    );
    let explicit = Evidence {
        strength: Strength::Explicit,
        ..inferred
    };
    ops::root_appoint(&mut s, 12, &explicit, "boss", Some("one"), "p", None).unwrap();
    let grant = s.grants.values().find(|g| g.grantee == boss).unwrap();
    assert_eq!(
        grant.evidence.as_ref().unwrap().strength,
        Strength::Explicit
    );
}

#[test]
fn repeated_assign_does_not_report_a_seat_under_someone_else() {
    let mut s = State::default();
    let words = ev(10);
    for (alias, team) in [("one", "first"), ("two", "second")] {
        ops::root_appoint(&mut s, 10, &words, alias, Some(team), "p", None).unwrap();
    }
    let hand = ["hand".to_string()];
    let first = ops::root_assign(&mut s, 11, &words, &hand, "one").unwrap();
    assert_eq!(
        ops::root_assign(&mut s, 12, &words, &hand, "one")
            .unwrap()
            .ids,
        first.ids
    );
    assert_eq!(
        ops::root_assign(&mut s, 13, &words, &hand, "two")
            .unwrap_err()
            .reason,
        Reason::Conflict
    );
}

#[test]
fn duty_needs_an_outcome_and_done_criteria() {
    let (mut s, a, b, _) = setup();
    for blank in [
        DutySpec {
            outcome: " ".into(),
            ..spec()
        },
        DutySpec {
            done_criteria: String::new(),
            ..spec()
        },
    ] {
        assert_eq!(
            ops::duty_issue(&mut s, 20, &a, &b.member, blank)
                .unwrap_err()
                .reason,
            Reason::InvalidArgument
        );
    }
    assert!(s.duties.is_empty());
}

#[test]
fn retried_directive_does_not_undo_a_newer_one() {
    let (mut s, a, b, _) = setup();
    let duty = accept(&mut s, &a, &b);
    let first = hev("root-session", 30);
    let lifted = hev("child-session", 31);
    let second = hev("root-session", 32);
    ops::root_hold(&mut s, 40, &first, &duty, "review").unwrap();
    ops::root_release(&mut s, 41, &lifted, &duty).unwrap();
    // The human lifted it after the first words, so their retry is stale.
    let error = ops::root_hold(&mut s, 42, &first, &duty, "review").unwrap_err();
    assert_eq!(error.reason, Reason::NoUserEvidence);
    assert!(s.duties[&duty].hold.is_none());

    ops::root_hold(&mut s, 43, &second, &duty, "review").unwrap();
    let error = ops::root_release(&mut s, 44, &lifted, &duty).unwrap_err();
    assert_eq!(error.reason, Reason::NoUserEvidence);
    assert!(s.duties[&duty].hold.is_some());
}

#[test]
fn retried_assign_does_not_seat_a_dismissed_member_again() {
    let mut s = State::default();
    ops::root_appoint(&mut s, 10, &ev(10), "boss", None, "p", None).unwrap();
    let words = ev(11);
    let hand = ["hand".to_string()];
    ops::root_assign(&mut s, 11, &words, &hand, "boss").unwrap();
    ops::root_dismiss(&mut s, 20, &ev(20), "hand").unwrap();
    let error = ops::root_assign(&mut s, 21, &words, &hand, "boss").unwrap_err();
    assert_eq!(error.reason, Reason::Conflict);
    ops::root_assign(&mut s, 30, &ev(30), &hand, "boss").unwrap();
}

#[test]
fn retried_appoint_does_not_replace_a_cancelled_team() {
    let mut s = State::default();
    let inferred = Evidence {
        strength: Strength::Inferred,
        ..ev(10)
    };
    let explicit = Evidence {
        strength: Strength::Explicit,
        ..ev(10)
    };
    ops::root_appoint(&mut s, 10, &inferred, "boss", Some("one"), "p", None).unwrap();
    ops::root_cancel_team(&mut s, 20, &ev(20), "one").unwrap();
    for words in [&inferred, &explicit] {
        assert_eq!(
            ops::root_appoint(&mut s, 21, words, "boss", None, "p", None)
                .unwrap_err()
                .reason,
            Reason::Conflict
        );
    }
    assert_eq!(s.teams.len(), 1);
}

#[test]
fn repeated_directive_with_other_arguments_is_refused() {
    let mut s = State::default();
    let words = ev(10);
    let boss = ops::root_appoint(&mut s, 10, &words, "boss", None, "p", Some("대장군"))
        .unwrap()
        .ids[0]
        .clone();
    ops::root_appoint(&mut s, 11, &words, "boss", None, "p", Some("대장군")).unwrap();
    assert_eq!(
        ops::root_appoint(&mut s, 12, &words, "boss", None, "p", Some("위장군"))
            .unwrap_err()
            .reason,
        Reason::Conflict
    );
    let words = ev(20);
    ops::root_rebind(&mut s, 20, &words, &boss, "moved").unwrap();
    ops::root_rebind(&mut s, 21, &words, &boss, "moved").unwrap();
    assert_eq!(
        ops::root_rebind(&mut s, 22, &words, &boss, "elsewhere")
            .unwrap_err()
            .reason,
        Reason::Conflict
    );
}

#[test]
fn closing_a_legacy_bu_leaves_a_replaced_seat_behind() {
    let (mut s, a, b, c) = setup();
    let root = s_bu(&a, &s);
    let bu = legacy_bu_below(&mut s, &root, &b.member);
    s.members.get_mut(&c.member).unwrap().bu = bu.clone();
    s.bus.get_mut(&bu).unwrap().status = BuStatus::Closed;
    let new = ops::member_add(&mut s, 20, &a, &root, "other", None)
        .unwrap()
        .ids[0]
        .clone();
    ops::bu_close(&mut s, 21, &a, &bu).unwrap();
    assert_eq!(s.members[&c.member].bu, bu, "its alias has a new seat");
    assert_eq!(s.members[&b.member].bu, root);
    let live: Vec<_> = s
        .members
        .values()
        .filter(|m| m.binding.alias == "other" && authz::live_seat(&s, m))
        .map(|m| m.id.clone())
        .collect();
    assert_eq!(live, [new]);
}

#[test]
fn a_session_seated_elsewhere_cannot_hold_through_its_cancelled_seat() {
    let (mut s, a, b, _) = setup();
    let duty = accept(&mut s, &a, &b);
    let bu = ops::bu_open(&mut s, 30, &a, &b.member, None, &[], &scope())
        .unwrap()
        .ids[0]
        .clone();
    ops::bu_cancel(&mut s, 31, &a, &bu, "stop").unwrap();
    let mut out = ops::root_appoint(&mut s, 40, &ev(40), "child", Some("b"), "p", None).unwrap();
    ops::bind_own_seat(&mut s, 40, "child-session", Tool::Codex, "child", &mut out).unwrap();
    let root = s_bu(&a, &s);
    for target in [&root, &duty] {
        assert_eq!(
            ops::root_hold(&mut s, 50, &hev("child-session", 50), target, "wait")
                .unwrap_err()
                .reason,
            Reason::NotMember
        );
    }
}

#[test]
fn amended_duty_keeps_an_outcome_and_done_criteria() {
    let (mut s, a, b, _) = setup();
    let duty = accept(&mut s, &a, &b);
    let version = s.duties[&duty].version;
    let blank = DutySpec {
        done_criteria: " ".into(),
        ..spec()
    };
    assert_eq!(
        ops::duty_amend(&mut s, 30, &a, &duty, version, blank)
            .unwrap_err()
            .reason,
        Reason::InvalidArgument
    );
    assert_eq!(s.duties[&duty].done_criteria, "tests pass");
}

#[test]
fn words_older_than_a_newer_directive_on_the_same_target_are_refused() {
    let refused = |r: Result<ops::Outcome, gaebu::Error>| {
        assert_eq!(r.unwrap_err().reason, Reason::NoUserEvidence);
    };
    let mut s = State::default();
    let boss = ops::root_appoint(&mut s, 10, &ev(10), "boss", None, "p", None)
        .unwrap()
        .ids[0]
        .clone();
    let hand = ["hand".to_string()];
    let seat = ops::root_assign(&mut s, 11, &ev(11), &hand, "boss")
        .unwrap()
        .ids[0]
        .clone();
    // Words said at 20 whose command never committed, retried after others.
    let late = hev("another-session", 20);
    ops::root_rebind(&mut s, 30, &ev(30), &seat, "moved").unwrap();
    refused(ops::root_rebind(&mut s, 31, &late, &seat, "elsewhere"));

    ops::root_dismiss(&mut s, 40, &ev(40), "moved").unwrap();
    let moved = ["moved".to_string()];
    refused(ops::root_assign(&mut s, 41, &late, &moved, "boss"));

    ops::root_cancel_team(&mut s, 50, &ev(50), "boss").unwrap();
    refused(ops::root_appoint(
        &mut s,
        51,
        &late,
        "boss",
        Some("again"),
        "p",
        None,
    ));
    assert!(!authz::live_seat(&s, &s.members[&boss]));
    ops::root_appoint(&mut s, 60, &ev(60), "boss", Some("again"), "p", None).unwrap();
}

#[test]
fn words_naming_an_alias_do_not_reach_the_seat_that_took_it_since() {
    let refused = |r: Result<ops::Outcome, gaebu::Error>, reason: Reason| {
        assert_eq!(r.unwrap_err().reason, reason);
    };
    let mut s = State::default();
    ops::root_appoint(&mut s, 10, &ev(10), "boss", None, "p", None).unwrap();
    ops::root_appoint(&mut s, 11, &ev(11), "chief", None, "p", None).unwrap();
    let names = ["hand".to_string(), "foot".to_string()];
    let seats = ops::root_assign(&mut s, 12, &ev(12), &names, "boss")
        .unwrap()
        .ids;
    // Words said at 20 whose commands never committed.
    let late = hev("another-session", 20);
    ops::root_rebind(&mut s, 30, &ev(30), &seats[0], "away").unwrap();
    ops::root_rebind(&mut s, 31, &ev(31), &seats[1], "hand").unwrap();
    refused(
        ops::root_dismiss(&mut s, 32, &late, "hand"),
        Reason::NoUserEvidence,
    );
    assert_eq!(s.members[&seats[1]].status, MemberStatus::Active);

    let commander = |s: &State, alias: &str| authz::alias_holder(s, alias).unwrap().id.clone();
    let (boss, chief) = (commander(&s, "boss"), commander(&s, "chief"));
    ops::root_rebind(&mut s, 40, &ev(40), &boss, "left").unwrap();
    ops::root_rebind(&mut s, 41, &ev(41), &chief, "boss").unwrap();
    let extra = ["extra".to_string()];
    refused(
        ops::root_assign(&mut s, 42, &late, &extra, "boss"),
        Reason::NoUserEvidence,
    );
    ops::root_assign(&mut s, 50, &ev(50), &extra, "boss").unwrap();
}

#[test]
fn late_rebind_does_not_move_the_seat_that_took_the_alias_since() {
    let mut s = State::default();
    ops::root_appoint(&mut s, 10, &ev(10), "boss", None, "p", None).unwrap();
    ops::confirm_binding(&mut s, 10, "boss-session", Tool::Codex, "boss").unwrap();
    let names = ["hand".to_string(), "foot".to_string()];
    let seats = ops::root_assign(&mut s, 11, &ev(11), &names, "boss")
        .unwrap()
        .ids;
    let late = hev("another-session", 20);
    let boss = Actor {
        member: authz::alias_holder(&s, "boss").unwrap().id.clone(),
        session_id: "boss-session".into(),
    };
    ops::member_rebind(&mut s, 30, &boss, &seats[0], "away").unwrap();
    ops::member_rebind(&mut s, 31, &boss, &seats[1], "hand").unwrap();
    let error = ops::root_rebind(&mut s, 32, &late, "hand", "next").unwrap_err();
    assert_eq!(error.reason, Reason::NoUserEvidence);
    assert_eq!(s.members[&seats[1]].binding.alias, "hand");
    // An id names the same seat whatever its alias is.
    ops::root_rebind(&mut s, 33, &late, &seats[0], "next").unwrap();

    // Nor onto an alias that only became free later.
    ops::root_rebind(&mut s, 40, &ev(40), &seats[1], "gone").unwrap();
    let boss = &boss.member;
    let error = ops::root_rebind(&mut s, 41, &late, boss, "hand").unwrap_err();
    assert_eq!(error.reason, Reason::NoUserEvidence);
    ops::root_rebind(&mut s, 50, &ev(50), boss, "hand").unwrap();
}

#[test]
fn late_words_do_not_seat_an_alias_that_changed_hands_since() {
    let refused = |r: Result<ops::Outcome, gaebu::Error>| {
        assert_eq!(r.unwrap_err().reason, Reason::NoUserEvidence);
    };
    let late = hev("another-session", 20);
    let hand = ["hand".to_string()];
    let extra = ["extra".to_string()];
    let mut s = State::default();
    let boss = ops::root_appoint(&mut s, 10, &ev(10), "boss", None, "p", None)
        .unwrap()
        .ids[0]
        .clone();
    let seat = ops::root_assign(&mut s, 11, &ev(11), &hand, "boss")
        .unwrap()
        .ids[0]
        .clone();
    ops::root_rebind(&mut s, 30, &ev(30), &seat, "moved").unwrap();
    refused(ops::root_assign(&mut s, 31, &late, &hand, "boss"));

    ops::root_rebind(&mut s, 40, &ev(40), &boss, "left").unwrap();
    ops::root_cancel_team(&mut s, 41, &ev(41), "boss").unwrap();
    refused(ops::root_appoint(
        &mut s,
        42,
        &late,
        "boss",
        Some("two"),
        "p",
        None,
    ));

    ops::root_appoint(&mut s, 60, &ev(60), "boss", Some("two"), "p", None).unwrap();
    refused(ops::root_assign(&mut s, 61, &late, &extra, "boss"));
    // One prompt may appoint a commander and seat people below it.
    ops::root_assign(&mut s, 62, &ev(60), &extra, "boss").unwrap();
}

#[test]
fn late_words_do_not_reuse_an_alias_a_cancelled_team_gave_up() {
    let refused = |r: Result<ops::Outcome, gaebu::Error>| {
        assert_eq!(r.unwrap_err().reason, Reason::NoUserEvidence);
    };
    let mut s = State::default();
    ops::root_appoint(&mut s, 10, &ev(10), "boss", None, "p", None).unwrap();
    ops::root_appoint(&mut s, 11, &ev(11), "chief", None, "p", None).unwrap();
    let hand = ["hand".to_string()];
    ops::root_assign(&mut s, 12, &ev(12), &hand, "boss").unwrap();
    let late = hev("another-session", 20);
    ops::root_cancel_team(&mut s, 30, &ev(30), "boss").unwrap();
    refused(ops::root_assign(&mut s, 31, &late, &hand, "chief"));
    let boss = ["boss".to_string()];
    refused(ops::root_assign(&mut s, 31, &late, &boss, "chief"));
    refused(ops::root_rebind(&mut s, 31, &late, "chief", "boss"));
    refused(ops::root_appoint(
        &mut s, 31, &late, "hand", None, "p", None,
    ));
    ops::root_assign(&mut s, 40, &ev(40), &hand, "chief").unwrap();
}

#[test]
fn an_alias_a_cancelled_bu_gave_up_names_no_older_seat() {
    let seated = || {
        let mut s = State::default();
        let boss = ops::root_appoint(&mut s, 10, &ev(10), "boss", None, "p", None)
            .unwrap()
            .ids[0]
            .clone();
        ops::confirm_binding(&mut s, 10, "boss-session", Tool::Codex, "boss").unwrap();
        let names = ["hand".to_string(), "foot".to_string()];
        let seats = ops::root_assign(&mut s, 11, &ev(11), &names, "boss")
            .unwrap()
            .ids;
        let root = s.members[&boss].bu.clone();
        let bu = legacy_bu_below(&mut s, &root, &seats[0]);
        let boss = Actor {
            member: boss,
            session_id: "boss-session".into(),
        };
        (s, boss, root, bu, seats)
    };
    let late = hev("another-session", 20);

    // An older seat took the alias over: the words did not mean it.
    let (mut s, boss, _, bu, seats) = seated();
    ops::bu_cancel(&mut s, 30, &boss, &bu, "stop").unwrap();
    ops::member_rebind(&mut s, 31, &boss, &seats[1], "hand").unwrap();
    let error = ops::root_rebind(&mut s, 32, &late, "hand", "next").unwrap_err();
    assert_eq!(error.reason, Reason::NoUserEvidence);

    // So it did when earlier words freed the alias but ran after these.
    let (mut s, boss, _, _, seats) = seated();
    ops::root_rebind(&mut s, 30, &ev(15), "hand", "away").unwrap();
    ops::member_rebind(&mut s, 31, &boss, &seats[1], "hand").unwrap();
    let error = ops::root_rebind(&mut s, 32, &late, "hand", "next").unwrap_err();
    assert_eq!(error.reason, Reason::NoUserEvidence);

    // One prompt may hand an alias over and then name its new holder.
    let (mut s, _, _, _, _) = seated();
    ops::root_rebind(&mut s, 30, &ev(20), "hand", "away").unwrap();
    ops::root_rebind(&mut s, 31, &ev(20), "foot", "hand").unwrap();
    let chief = ["extra".to_string()];
    ops::root_rebind(&mut s, 32, &ev(20), "boss", "foot").unwrap();
    ops::root_assign(&mut s, 33, &ev(20), &chief, "foot").unwrap();

    // One turn may cancel a unit and seat its people again.
    let (mut s, _, _, _, _) = seated();
    let words = ev(20);
    let boss = authz::alias_holder(&s, "boss").unwrap().id.clone();
    let boss = Actor {
        member: boss,
        session_id: "boss-session".into(),
    };
    let bu = s.members[&authz::alias_holder(&s, "hand").unwrap().id]
        .bu
        .clone();
    ops::bu_cancel(&mut s, 21, &boss, &bu, "stop").unwrap();
    let hand = ["hand".to_string()];
    ops::root_assign(&mut s, 22, &words, &hand, "boss").unwrap();
}

#[test]
fn one_prompt_may_appoint_confirm_replace_and_assign() {
    let mut s = State::default();
    let explicit = ev(10);
    let inferred = Evidence {
        strength: Strength::Inferred,
        ..ev(10)
    };
    let hand = ["hand".to_string()];
    ops::root_appoint(&mut s, 11, &inferred, "boss", None, "p", None).unwrap();
    ops::root_appoint(&mut s, 12, &explicit, "boss", None, "p", None).unwrap();
    ops::root_assign(&mut s, 13, &explicit, &hand, "boss").unwrap();

    let words = ev(20);
    ops::root_dismiss(&mut s, 21, &words, "hand").unwrap();
    ops::root_assign(&mut s, 22, &words, &hand, "boss").unwrap();
    ops::root_cancel_team(&mut s, 31, &ev(30), "boss").unwrap();
    ops::root_appoint(&mut s, 32, &ev(30), "boss", Some("two"), "p", None).unwrap();
    ops::root_assign(&mut s, 33, &ev(30), &hand, "boss").unwrap();
}

#[test]
fn retried_assign_does_not_report_a_seat_given_later() {
    let mut s = State::default();
    ops::root_appoint(&mut s, 10, &ev(10), "boss", None, "p", None).unwrap();
    let hand = ["hand".to_string()];
    let words = ev(11);
    let first = ops::root_assign(&mut s, 11, &words, &hand, "boss").unwrap();
    let again = ops::root_assign(&mut s, 12, &words, &hand, "boss").unwrap();
    assert_eq!(again.ids, first.ids);
    ops::root_dismiss(&mut s, 20, &ev(20), "hand").unwrap();
    ops::root_assign(&mut s, 30, &ev(30), &hand, "boss").unwrap();
    let error = ops::root_assign(&mut s, 31, &words, &hand, "boss").unwrap_err();
    assert_eq!(error.reason, Reason::Conflict);

    // A seat made by the same command that took the alias over is another seat.
    let mut s = State::default();
    ops::root_appoint(&mut s, 10, &ev(10), "boss", None, "p", None).unwrap();
    let both = ["hand".to_string(), "foot".to_string()];
    let seats = ops::root_assign(&mut s, 11, &words, &both, "boss")
        .unwrap()
        .ids;
    ops::root_rebind(&mut s, 20, &ev(20), &seats[0], "away").unwrap();
    ops::root_rebind(&mut s, 30, &ev(30), &seats[1], "hand").unwrap();
    let error = ops::root_assign(&mut s, 31, &words, &hand, "boss").unwrap_err();
    assert_eq!(error.reason, Reason::Conflict);
}

#[test]
fn closing_a_bu_whose_head_was_replaced_reparents_its_workers() {
    let (mut s, a, b, c) = setup();
    let root = s_bu(&a, &s);
    let bu = legacy_bu_below(&mut s, &root, &b.member);
    let worker = s.members.get_mut(&c.member).unwrap();
    worker.bu = bu.clone();
    worker.superior = Some(b.member.clone());
    s.bus.get_mut(&bu).unwrap().status = BuStatus::Closed;
    // The old head's session took a seat under another alias.
    let new = ops::member_add(&mut s, 20, &a, &root, "child-2", None)
        .unwrap()
        .ids[0]
        .clone();
    ops::confirm_binding(&mut s, 21, "child-session", Tool::Codex, "child-2").unwrap();
    ops::bu_close(&mut s, 22, &a, &bu).unwrap();
    assert_eq!(s.members[&b.member].bu, bu);
    assert_eq!(s.members[&c.member].superior.as_ref(), Some(&a.member));
    assert_eq!(
        authz::member_for_session(&s, "child-session").unwrap().id,
        new
    );
}
