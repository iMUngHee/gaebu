//! The steps every state change goes through, whoever asks for it: observe who
//! is still there, commit, then deliver the notices.

use crate::error::{Error, Result};
use crate::identity::{self, Caller};
use crate::model::{Actor, Evidence, Ms, State, now_ms};
use crate::ops::{self, Outcome};
use crate::pager::Pager;
use crate::store::{self, Store};
use crate::{compact, evidence, outbox, schedule};

/// Observe vacancies first, so a gone session's seat and leases are freed, and
/// refuse the change when they could not be observed.
pub fn change<T>(
    store: &Store,
    pager: &dyn Pager,
    change: impl FnOnce() -> Result<T>,
) -> Result<T> {
    identity::refresh_bindings(store, pager)
        .map_err(|e| Error::new(e.reason, format!("binding refresh failed: {}", e.message)))?;
    let done = change()?;
    outbox::flush(store, pager);
    Ok(done)
}

/// A member acting from the caller's seat.
pub fn member(
    store: &Store,
    pager: &dyn Pager,
    caller: &Caller,
    op: impl FnOnce(&mut State, Ms, &Actor) -> Result<Outcome>,
) -> Result<Outcome> {
    change(store, pager, || {
        schedule::transaction(store, caller, |st, actor| op(st, now_ms(), actor))
    })
}

/// A root directive: `quote` must come from the session's current turn. The
/// caller may hold no seat yet, so bindings are not observed first.
pub fn root(
    store: &Store,
    pager: &dyn Pager,
    caller: &Caller,
    quote: &str,
    explicit: bool,
    op: impl FnOnce(&mut State, Ms, &Evidence) -> Result<Outcome>,
) -> Result<Outcome> {
    let now = now_ms();
    let words = evidence::Directive::read(store, &caller.session_id, quote, explicit)?;
    let done = store.transact(store::CLI_DEADLINE, |st| {
        let ev = words.confirm(st)?;
        let mut done = op(st, now, &ev)?;
        if let (Some(alias), Some(tool)) = (&caller.alias, caller.tool) {
            ops::bind_own_seat(st, now, &caller.session_id, tool, alias, &mut done)?;
        }
        Ok(done)
    })?;
    compact::auto(store, "", None);
    outbox::flush(store, pager);
    Ok(done)
}
