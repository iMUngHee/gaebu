//! User-prompt evidence.
//!
//! The hook classifies each UserPromptSubmit prompt as a user prompt or an
//! excluded one (pager pokes, cross-session wrappers, notifications). Root
//! directives must quote the caller session's current-turn user prompt, and a
//! few of them may quote what the human answered on Discord instead (`Away`).
//! The engine checks the quote exists there; it never judges what it means.

use crate::discord;
use crate::error::{Error, Reason, Result, refuse};
use crate::model::{Attest, Evidence, Ms, State, Strength, now_ms};
use crate::ops::{DutySpec, ShownHold};
use crate::pager::Pager;
use crate::store::{ComposerRecord, EventKind, GLOBAL_MARKERS, SessionEvent, Store};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptClass {
    User,
    /// Excluded, with the rule that matched. It may be the human quoting a
    /// notice and adding "stop".
    Excluded(&'static str),
    /// Excluded, and one notice as its sender writes it, from its first word to
    /// its last.
    Notice(&'static str),
}

/// The single place the exclusion rules live.
pub fn classify(prompt: &str) -> PromptClass {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return PromptClass::Excluded("empty");
    }
    if let Some(sender) = notice(prompt) {
        return PromptClass::Notice(sender);
    }
    if prompt.contains("[pager-poke]") || prompt.starts_with("pager: new mail for ") {
        return PromptClass::Excluded("pager");
    }
    for marker in [
        "Another Claude session sent a message",
        "<agent-message",
        "<cross-session-message",
        "<teammate-message",
        "[SYSTEM NOTIFICATION",
        "<side-sessions-event",
        "<task-notification",
    ] {
        if prompt.contains(marker) {
            return PromptClass::Excluded(marker);
        }
    }
    PromptClass::User
}

/// Who wrote `prompt`, if it has exactly the form of a notice that carries
/// nothing the human said. Anything short of that form is not a notice: the
/// words before it are then refused, which costs the human a repetition, while a
/// mistake the other way would act on words they may have taken back.
fn notice(prompt: &str) -> Option<&'static str> {
    if let Some(poke) = prompt.strip_prefix("pager: new mail for ") {
        // The hint of this pager, or of 0.8.0 and older.
        let names = poke
            .strip_suffix(". [pager-poke] If mail is missing, run msg_list.")
            .or_else(|| {
                poke.strip_suffix(
                    ". [pager-poke] If it is not shown with this turn, run msg_list (or \
                     `pager ls`, which shows it without marking it read).",
                )
            })?;
        let (alias, sender) = names.split_once(" from ")?;
        // Other senders may relay the human, as a Discord bridge does.
        let session = sender
            .strip_suffix(" (claude session)")
            .or_else(|| sender.strip_suffix(" (codex session)"));
        return (is_name(alias)
            && (session.is_some_and(is_name) || sender == "automation:gaebu-stalled"))
            .then_some("pager");
    }
    if let Some(report) = prompt.strip_prefix("<task-notification>") {
        return (is_body(report, "task-notification") && is_task_end(report))
            .then_some("<task-notification");
    }
    let (from, message) = prompt
        .strip_prefix("<agent-message from=\"")?
        .split_once("\">\n")?;
    (is_name(from) && is_body(message, "agent-message")).then_some("<agent-message")
}

fn is_name(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || "-_.@".contains(c))
}

/// Whether a background task's report says that the task ran to its end. The
/// human may have stopped a killed one, and an event may relay what they wrote.
fn is_task_end(report: &str) -> bool {
    !report.contains("<event")
        && report
            .strip_prefix("\n<task-id>")
            .and_then(|report| report.split_once("<summary>"))
            .is_some_and(|(head, _)| {
                ["completed", "failed"]
                    .iter()
                    .any(|end| head.contains(&format!("\n<status>{end}</status>\n")))
            })
}

/// `text` closes `tag` at its end, and neither opens nor closes it before.
fn is_body(text: &str, tag: &str) -> bool {
    text.strip_suffix(&format!("</{tag}>")).is_some_and(|body| {
        !body.contains(&format!("<{tag}")) && !body.contains(&format!("</{tag}"))
    })
}

/// Whether the hook alone lets `event` stand for the human's words. An older
/// binary may have recorded as the human's a prompt the rules exclude.
fn is_users(event: &SessionEvent) -> bool {
    event.kind == EventKind::UserPrompt
        && event
            .text
            .as_deref()
            .is_none_or(|text| classify(text) == PromptClass::User)
}

/// Trim and CRLF→LF before hashing.
pub fn normalize(prompt: &str) -> String {
    prompt.replace("\r\n", "\n").trim().to_string()
}

pub fn sha256_hex(text: &str) -> String {
    lower_hex(&Sha256::digest(text.as_bytes()))
}

pub(crate) fn lower_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut result = String::with_capacity(2 * bytes.len());
    for &byte in bytes {
        result.push(char::from(DIGITS[usize::from(byte >> 4)]));
        result.push(char::from(DIGITS[usize::from(byte & 15)]));
    }
    result
}

/// Treat a heartbeat from one hour before through ten seconds after the prompt
/// as active, including both boundaries. Hook and mod callbacks can arrive in
/// either order. Evidence checks read the logs again at the root operation's
/// current `now`, so an already-arrived late heartbeat prevents hook fallback.
pub fn mod_active_at(events: &[SessionEvent], at: Ms) -> bool {
    events.iter().any(|event| {
        event.kind == EventKind::ModHeartbeat
            && event.at >= at.saturating_sub(3_600_000)
            && event.at <= at.saturating_add(10_000)
    })
}

/// A fragment of a prompt must be at least this long to count as the person's
/// words. A quote of the whole prompt may be shorter: "잠깐 멈춰" is everything
/// the person said, so there is no larger sentence it could be cut from.
const MIN_FRAGMENT_SCALARS: usize = 6;

/// `quote` occurs in `text`, the whitespace-collapsed text of prompt `e`. A
/// shorter quote counts only as all of the prompt, and only when the log kept
/// all of it: the log keeps a 4 KB prefix, and the whole of a prefix is not the
/// whole of the prompt its digest covers.
fn long_enough(quote: &str, text: &str, e: &SessionEvent) -> bool {
    quote.chars().count() >= MIN_FRAGMENT_SCALARS || whole_prompt(quote, text, e)
}

fn whole_prompt(quote: &str, text: &str, e: &SessionEvent) -> bool {
    quote == text
        && e.text
            .as_deref()
            .zip(e.sha256.as_deref())
            .is_some_and(|(t, h)| sha256_hex(&normalize(t)) == h)
}

/// The prompt `ev` quotes, as the human wrote it. Words cut from a longer prompt
/// are refused: a fragment can back a directive the agent names itself, but it
/// cannot stand as what the human said.
pub fn quoted_prompt(store: &Store, ev: &Evidence) -> Result<String> {
    if ev.mail().is_some() {
        // `Away::Answer` took only the whole of a mail.
        return Ok(ev.quote.clone());
    }
    let events = store.session(&ev.session_id).events()?;
    let prompt = events.iter().find(|e| e.seq == ev.prompt_seq);
    if let Some(e) = prompt
        && let Some(text) = &e.text
        && whole_prompt(
            &ev.quote,
            &text.split_whitespace().collect::<Vec<_>>().join(" "),
            e,
        )
    {
        return Ok(normalize(text));
    }
    refuse(
        Reason::NoUserEvidence,
        "an answer must quote the human's whole prompt; if it is too long to keep, ask for a \
         short reply",
    )
}

/// Find the caller's current-turn user prompt and check that `quote`
/// (whitespace-normalized) is a substring of it, at least 6 Unicode scalars
/// long unless it is the whole prompt.
/// Rules: it is the latest user-or-excluded prompt event, not counting the
/// notices its own turn received after it; no Stop after it; and in
/// mod-active sessions it must be upgraded by a matching composer record
/// (same sha256, before the next Stop). Refuses `no_user_evidence`.
pub fn current_turn_evidence(
    session_id: &str,
    events: &[SessionEvent],
    composers: &[ComposerRecord],
    quote: &str,
    now: Ms,
) -> Result<Evidence> {
    let quote = quote.split_whitespace().collect::<Vec<_>>().join(" ");
    if quote.is_empty() {
        return refuse(Reason::NoUserEvidence, "quote is empty");
    }
    // The caller must load these logs through Store::session(caller.session_id).
    // SessionEvent intentionally carries no cross-session identity of its own.
    let mut ordered: Vec<_> = events.iter().collect();
    ordered.sort_by_key(|event| event.seq);
    let Some(latest) = ordered.iter().rfind(|event| {
        matches!(
            event.kind,
            EventKind::UserPrompt | EventKind::ExcludedPrompt | EventKind::Stop
        )
    }) else {
        return refuse(Reason::NoUserEvidence, "no current prompt");
    };
    if latest.kind == EventKind::Stop || latest.at > now {
        return refuse(Reason::NoUserEvidence, "prompt window is closed");
    }
    let mut records: Vec<_> = composers.iter().filter(|rec| rec.at <= now).collect();
    records.sort_by_key(|rec| rec.at);
    let mut consumed = vec![false; records.len()];
    // The open turn's prompts, each with whether a composer record attests it.
    let mut prompts: Vec<(&SessionEvent, bool)> = Vec::new();
    // Only the open turn can authorize anything: the latest event above is
    // not Stop, so there is no next Stop in this window. Pair its prompts in
    // sequence order and consume each composer once. Closed turns cannot
    // consume a record that belongs to this window.
    let previous_stop = ordered.iter().rev().find(|e| e.kind == EventKind::Stop);
    for prompt in &ordered {
        if previous_stop.is_some_and(|stop| prompt.seq <= stop.seq) {
            continue;
        }
        if !matches!(
            prompt.kind,
            EventKind::UserPrompt | EventKind::ExcludedPrompt
        ) {
            continue;
        }
        let matched = records.iter().enumerate().find(|(i, rec)| {
            !consumed[*i]
                && prompt.sha256.as_ref() == Some(&rec.sha256)
                && previous_stop.is_none_or(|stop| rec.at > stop.at)
        });
        if let Some((i, _)) = matched {
            consumed[i] = true;
        }
        prompts.push((prompt, matched.is_some()));
    }
    // A notice that joined the running turn says nothing the human said, so
    // their words still stand. One that names no turn, or another turn, may
    // have come after an interruption: hosts send no Stop for it.
    let turn = latest.turn.as_deref();
    let Some((latest, attested)) = prompts.into_iter().rev().find(|(prompt, attested)| {
        *attested || !prompt.notice || turn.is_none() || prompt.turn.as_deref() != turn
    }) else {
        return refuse(
            Reason::NoUserEvidence,
            "the human said nothing in this turn; ask them to restate the instruction",
        );
    };
    if latest.turn.as_deref() != turn {
        return refuse(
            Reason::NoUserEvidence,
            "a notice from outside the human's turn followed their words; ask them to restate the \
             instruction",
        );
    }
    // The clock may have stepped back between the words and the notice.
    if latest.at > now {
        return refuse(Reason::NoUserEvidence, "prompt window is closed");
    }
    if !attested && (!is_users(latest) || mod_active_at(events, latest.at)) {
        return refuse(
            Reason::NoUserEvidence,
            "current prompt has no eligible user provenance",
        );
    }
    let Some(text) = latest.text.as_deref() else {
        return refuse(Reason::NoUserEvidence, "prompt text is unavailable");
    };
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if !text.contains(&quote) {
        return refuse(Reason::NoUserEvidence, "quote is not in the current prompt");
    }
    if !long_enough(&quote, &text, latest) {
        return refuse(
            Reason::NoUserEvidence,
            "a quote under 6 Unicode scalars must be the whole prompt",
        );
    }
    let Some(hash) = latest.sha256.as_ref() else {
        return refuse(Reason::NoUserEvidence, "prompt digest is unavailable");
    };
    Ok(Evidence {
        session_id: session_id.into(),
        prompt_seq: latest.seq,
        sha256: hash.clone(),
        attest: if attested {
            Attest::Composer
        } else {
            Attest::HookFiltered
        },
        quote,
        at: latest.at,
        strength: Strength::Inferred,
    })
}

/// What the human said on Discord that may back a directive when nothing in the
/// session's current turn does, because they are away from the terminal.
pub enum Away {
    /// What they wrote or chose: a stop must not wait for a card.
    Stop,
    /// The same, quoted in full.
    Answer,
    /// Only their yes to a card that shows this command and this hold letter for
    /// letter, because lifting the wrong hold starts work again.
    Card {
        command: String,
        hold: Option<ShownHold>,
    },
}

/// Words found on Discord.
struct Found {
    mail: u64,
    at: Ms,
    text: String,
}

impl Away {
    /// The newest mail that says `quote`.
    fn find(&self, answers: Vec<discord::Answer>, quote: &str) -> Option<Found> {
        let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        if let Self::Card { command, hold } = self {
            let hold = hold.as_ref()?;
            let is_this = |answer: &discord::Answer| {
                answer
                    .approval()
                    .is_some_and(|card| card.command == *command && card.target == hold.label)
            };
            let answer = answers
                .into_iter()
                .take_while(|answer| !answer.has_words() && answer.at >= hold.since)
                .find(is_this)?;
            let is_yes = answer.approval().is_some_and(|card| card.is_yes);
            return (is_yes && quote == one_line(command)).then(|| Found {
                mail: answer.mail,
                at: answer.at,
                text: command.clone(),
            });
        }
        let is_whole = matches!(self, Self::Answer) || quote.chars().count() < MIN_FRAGMENT_SCALARS;
        answers.iter().find_map(|answer| {
            let text = answer.texts().find(|text| {
                let text = one_line(text);
                text == quote || !is_whole && text.contains(quote)
            })?;
            Some(Found {
                mail: answer.mail,
                at: answer.at,
                text: text.to_owned(),
            })
        })
    }

    /// What to do after a refusal, for a human who is on Discord.
    fn advice(&self) -> String {
        match self {
            Self::Stop => {
                "nor did the human write it to this session on Discord in the last day".into()
            }
            Self::Answer => "nor is it the whole of what the human wrote to this session on \
                             Discord in the last day"
                .into(),
            Self::Card { hold: None, .. } => "and your team has no hold there to lift".into(),
            Self::Card {
                command,
                hold: Some(hold),
            } => {
                let word = |text: &str| format!("'{}'", text.replace('\'', "'\\''"));
                format!(
                    "on Discord the human lifts it with a card: echo {command} | meolli approve \
                     user@discord --target {} --note '<what starts again, in their language>'. \
                     After their yes, run {command} --evidence {}. A yes ends with the next thing \
                     they write to this session",
                    word(&hold.label),
                    word(command),
                )
            }
        }
    }
}

/// The human's words behind a root directive. They are checked twice: once to
/// fail fast, and again under the lock the directive commits with, so a Stop,
/// a later prompt that ends their turn or a missed prompt recorded meanwhile
/// still wins.
pub struct Directive<'a> {
    store: &'a Store,
    session_id: &'a str,
    quote: &'a str,
    strength: Strength,
    first: Evidence,
    /// Whether the human's next prompt withdraws words from Discord.
    can_lapse: bool,
}

impl<'a> Directive<'a> {
    pub fn read(
        store: &'a Store,
        session_id: &'a str,
        quote: &'a str,
        explicit: bool,
    ) -> Result<Self> {
        let strength = if explicit {
            Strength::Explicit
        } else {
            Strength::Inferred
        };
        let first = current_words(store, session_id, quote, strength)?;
        Ok(Self {
            store,
            session_id,
            quote,
            strength,
            first,
            can_lapse: false,
        })
    }

    /// The same, and where the current turn holds no such words, what the human
    /// said on Discord as far as `away` lets it count. None is the terminal only.
    pub fn read_away(
        store: &'a Store,
        pager: &dyn Pager,
        session_id: &'a str,
        quote: &'a str,
        explicit: bool,
        away: Option<&Away>,
    ) -> Result<Self> {
        let (refusal, away) = match (Self::read(store, session_id, quote, explicit), away) {
            (Err(refusal), Some(away)) if refusal.reason == Reason::NoUserEvidence => {
                (refusal, away)
            }
            (read, _) => return read,
        };
        let and = |more: &str| {
            let message = format!("{}; {more}", refusal.message);
            Err(Error::new(Reason::NoUserEvidence, message))
        };
        let answers = match discord::answers(pager, session_id) {
            Ok(Some(answers)) => answers,
            Ok(None) => return Err(refusal),
            Err(error) => {
                return and(&format!("Discord could not be read ({})", error.message));
            }
        };
        let line = quote.split_whitespace().collect::<Vec<_>>().join(" ");
        let found = (!line.is_empty())
            .then(|| away.find(answers, &line))
            .flatten();
        let Some(Found { mail, at, text }) = found else {
            return and(&away.advice());
        };
        // A stop outlives a later prompt: losing one is worse than keeping one.
        let can_lapse = !matches!(away, Away::Stop);
        if can_lapse && has_prompt_after(store, session_id, at)? {
            let earlier = "what they said on Discord came before their last prompt here";
            return match away {
                Away::Card { .. } => and(&format!("{earlier}; {}", away.advice())),
                _ => and(earlier),
            };
        }
        let strength = if explicit {
            Strength::Explicit
        } else {
            Strength::Inferred
        };
        Ok(Self {
            store,
            session_id,
            quote,
            strength,
            first: Evidence {
                session_id: session_id.into(),
                prompt_seq: Evidence::by_mail(mail),
                sha256: sha256_hex(&normalize(&text)),
                attest: Attest::HookFiltered,
                quote: match away {
                    Away::Answer => normalize(&text),
                    _ => line,
                },
                at,
                strength,
            },
            can_lapse,
        })
    }

    /// The evidence to record, checked again against the locked `st`.
    pub fn confirm(&self, st: &State) -> Result<Evidence> {
        if self.first.mail().is_some() {
            if self.can_lapse && has_prompt_after(self.store, self.session_id, self.first.at)? {
                return refuse(
                    Reason::NoUserEvidence,
                    "the human wrote at the terminal while this waited; act on that",
                );
            }
            crate::ops::require_root_evidence(st, &self.first)?;
            return Ok(self.first.clone());
        }
        let evidence = current_words(self.store, self.session_id, self.quote, self.strength)?;
        if evidence.sha256 != self.first.sha256 || evidence.prompt_seq != self.first.prompt_seq {
            return refuse(
                Reason::NoUserEvidence,
                "the current prompt changed while waiting; restate the instruction",
            );
        }
        // Words older than the newest purged cancellation may predate a hold
        // that purge erased.
        crate::ops::require_root_evidence(st, &evidence)?;
        Ok(evidence)
    }
}

/// Whether the hook lost a prompt after `at`, in this session or in one it could
/// not name.
fn has_unrecorded_after(store: &Store, session_id: &str, at: Ms) -> Result<bool> {
    Ok(store.session(session_id).unrecorded_after(at)?
        || store.session(GLOBAL_MARKERS).unrecorded_after(at)?)
}

/// Whether the human wrote at the terminal after `at`, as far as the logs know.
/// The mod's record also names words that the hook took for a notice.
fn has_prompt_after(store: &Store, session_id: &str, at: Ms) -> Result<bool> {
    let log = store.session(session_id);
    Ok(log.events()?.iter().any(|e| is_users(e) && e.at > at)
        || log.composers()?.iter().any(|record| record.at > at)
        || has_unrecorded_after(store, session_id, at)?)
}

fn current_words(
    store: &Store,
    session_id: &str,
    quote: &str,
    strength: Strength,
) -> Result<Evidence> {
    let log = store.session(session_id);
    let mut evidence = current_turn_evidence(
        session_id,
        &log.events()?,
        &log.composers()?,
        quote,
        now_ms(),
    )?;
    // A prompt the hook could not record (in this session, or in a hook that
    // could not even tell which session it was) may have arrived after the
    // quoted one; then the quoted prompt is not the current turn.
    if has_unrecorded_after(store, session_id, evidence.at)? {
        return refuse(
            Reason::NoUserEvidence,
            "a later prompt could not be recorded; restate the instruction",
        );
    }
    evidence.strength = strength;
    Ok(evidence)
}

/// Find `quote` in a user prompt the hook recorded in this session, in any
/// recent turn (the log keeps the last 50), under the same length rule as
/// root evidence. Excluded prompts never count.
/// This is provenance for a duty, not authority: it records which of the
/// user's words a duty answers.
pub fn recorded_source(
    session_id: &str,
    events: &[SessionEvent],
    quote: &str,
) -> Result<crate::model::Source> {
    let quote = quote.split_whitespace().collect::<Vec<_>>().join(" ");
    if quote.is_empty() {
        return refuse(Reason::NoUserEvidence, "source quote is empty");
    }
    let hit = events
        .iter()
        .filter(|e| is_users(e))
        .filter(|e| {
            e.text.as_deref().is_some_and(|t| {
                let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
                t.contains(&quote) && long_enough(&quote, &t, e)
            })
        })
        .max_by_key(|e| e.seq);
    let Some(e) = hit else {
        return refuse(
            Reason::NoUserEvidence,
            if quote.chars().count() < MIN_FRAGMENT_SCALARS {
                "a source quote under 6 Unicode scalars must be a whole recorded user prompt"
            } else {
                "source quote is not in a user prompt recorded in this session"
            },
        );
    };
    let Some(sha256) = e.sha256.clone() else {
        return refuse(Reason::NoUserEvidence, "prompt digest is unavailable");
    };
    Ok(crate::model::Source {
        session_id: session_id.into(),
        prompt_seq: e.seq,
        sha256,
        quote,
        at: e.at,
    })
}

/// Resolve a duty's source quote against the caller's own session log.
pub fn attach_source(store: &Store, session_id: &str, spec: &mut DutySpec) -> Result<()> {
    if let Some(quote) = &spec.source_quote {
        let events = store.session(session_id).events()?;
        spec.source = Some(recorded_source(session_id, &events, quote)?);
    }
    Ok(())
}
