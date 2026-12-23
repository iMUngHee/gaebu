//! Delivery of the notices operations leave in the state.

use crate::model::{NOTICE_CLAIM_MS, Record, RecordKind, now_ms};
use crate::pager::{Message, Pager};
use crate::store::{self, Store};

/// Notices sent per call, so a backlog never stalls a command for long.
const MAX_NOTICES_PER_FLUSH: usize = 10;
/// Attempts before a notice is dropped into the team record.
const MAX_NOTICE_ATTEMPTS: u32 = 10;

/// Deliver pending notices through pager and drop the delivered ones.
/// Failures stay queued for the next call.
pub fn flush(store: &Store, pager: &dyn Pager) {
    // Claim a batch under the lock (so concurrent CLI/MCP calls do not send
    // the same notice), send outside the lock, then drop what was delivered.
    // A notice leaves the outbox only after pager accepted it: a crash after
    // the claim leaves a stale claim that the next flush retries, so delivery
    // is at least once rather than at most once.
    let now = now_ms();
    let Ok((runtime, batch)) = store.transact(store::CLI_DEADLINE, |st| {
        let mut batch = Vec::new();
        for n in st.outbox.iter_mut() {
            if batch.len() >= MAX_NOTICES_PER_FLUSH {
                break;
            }
            let stale = n
                .claimed_at
                .is_none_or(|t| now.saturating_sub(t) >= NOTICE_CLAIM_MS);
            if stale {
                n.claimed_at = Some(now);
                batch.push(n.clone());
            }
        }
        Ok((st.runtime_id.clone(), batch))
    }) else {
        return;
    };
    if batch.is_empty() {
        return;
    }
    let mut delivered = Vec::new();
    let mut failed = Vec::new();
    for n in &batch {
        // The kind is part of the id: pager refuses an event resent with a
        // different kind, which is what a notice becomes once an older
        // binary has rewritten the state without its kind.
        let event = format!("gaebu-{runtime}-{}-{}", n.id, n.kind.as_str());
        let message = Message {
            target: &n.target,
            body: &n.body,
            event: &event,
            kind: n.kind,
            automation: None,
        };
        match pager.send(&message) {
            Ok(()) => delivered.push(n.id.clone()),
            Err(e) => {
                eprintln!("gaebu: notice {} not delivered: {e}", n.id);
                failed.push(n.id.clone());
            }
        }
    }
    let result = store.transact(store::CLI_DEADLINE, |st| {
        let now = now_ms();
        st.outbox.retain(|n| !delivered.contains(&n.id));
        let mut given_up = Vec::new();
        for n in st.outbox.iter_mut() {
            if failed.contains(&n.id) {
                n.claimed_at = None;
                n.attempts += 1;
                if n.attempts >= MAX_NOTICE_ATTEMPTS {
                    given_up.push(n.clone());
                }
            }
        }
        st.outbox.retain(|n| !given_up.iter().any(|g| g.id == n.id));
        for n in given_up {
            // Give up, but leave a trace in the team record.
            if let Some(team) = st.members.get(&n.to_member).map(|m| m.team.clone()) {
                let id = st.mint("r");
                st.records.push(Record {
                    id,
                    team,
                    kind: RecordKind::Note,
                    author: n.to_member.clone(),
                    refs: vec![n.id.clone()],
                    text: format!(
                        "undelivered notice after {} attempts: {}",
                        n.attempts, n.body
                    ),
                    at: now,
                });
            }
        }
        Ok(())
    });
    if let Err(e) = result {
        // Delivered notices may be sent again by a later flush (their claim
        // goes stale); failed ones stay claimed until then. Nothing is lost.
        eprintln!("gaebu: outbox bookkeeping deferred: {e}");
    }
}
