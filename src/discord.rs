//! What the human answered on Discord, read from the mail that pager's `discord`
//! peer brought to one session.
//!
//! meolli writes the line that names the human as the writer or the one who
//! pressed, and quotes every line a person typed, so nobody can type that line.
//! A program on this computer that can write to pager can still forge a mail.

use crate::error::Result;
use crate::model::{Ms, now_ms};
use crate::pager::Pager;
use serde::Deserialize;
use serde_json::Value;

/// How long an answer stands for what the human wants now.
const FRESH_MS: Ms = 24 * 60 * 60 * 1000;

/// One mail with what the human wrote or pressed.
#[derive(Debug)]
pub struct Answer {
    pub mail: u64,
    /// When the human pressed, or when their message arrived.
    pub at: Ms,
    pub what: What,
}

#[derive(Debug)]
pub enum What {
    /// They typed it to this session.
    Message(String),
    /// They typed it to another session in the same room.
    Overheard,
    /// The choice and the text that the button carries. meolli does not tell who
    /// filled the card in.
    Press {
        choice: Option<String>,
        text: Option<String>,
        approval: Option<Approval>,
    },
}

/// What the human answered under a card that shows a command and what it changes.
#[derive(Debug)]
pub struct Approval {
    pub is_yes: bool,
    pub command: String,
    pub target: String,
}

impl Answer {
    /// What this session may quote from it.
    pub fn texts(&self) -> impl Iterator<Item = &str> {
        let (first, second) = match &self.what {
            What::Message(text) => (Some(text), None),
            What::Overheard => (None, None),
            What::Press { choice, text, .. } => (choice.as_ref(), text.as_ref()),
        };
        first.into_iter().chain(second).map(String::as_str)
    }

    pub fn approval(&self) -> Option<&Approval> {
        match &self.what {
            What::Press { approval, .. } => approval.as_ref(),
            _ => None,
        }
    }

    /// Whether it holds a sentence, which may take back an earlier yes.
    pub fn has_words(&self) -> bool {
        !matches!(self.what, What::Press { text: None, .. })
    }
}

/// The fields of `pager export` that tell whose words a mail holds.
#[derive(Deserialize)]
struct Row {
    id: u64,
    created_at: String,
    origin: String,
    src_peer: Option<String>,
    recipient_session: Option<String>,
    body: String,
}

/// The human's answers of the last day to this session, newest first, or None
/// when no Discord is connected to pager.
pub fn answers(pager: &dyn Pager, session: &str) -> Result<Option<Vec<Answer>>> {
    let export = pager.export()?;
    let now = now_ms();
    let mut is_connected = false;
    let mut answers = Vec::new();
    for line in export.lines().filter(|line| line.contains("discord")) {
        // One mail this version cannot read says nothing about the others.
        let Ok(row) = serde_json::from_str::<Row>(line) else {
            continue;
        };
        if row.origin != "human" || row.src_peer.as_deref() != Some("discord") {
            continue;
        }
        is_connected = true;
        if row.recipient_session.as_deref() != Some(session) {
            continue;
        }
        let Some((what, pressed_at)) = read(&row.body) else {
            continue;
        };
        // Mail can come late, and what counts is when the human pressed. Discord
        // told that time, so its clock may be ahead of this computer's.
        let at = utc_ms(&row.created_at).map(|at| pressed_at.map_or(at, |press| press.min(at)));
        if let Some(at) = at.filter(|at| *at <= now && at.saturating_add(FRESH_MS) > now) {
            answers.push(Answer {
                mail: row.id,
                at,
                what,
            });
        }
    }
    answers.sort_by_key(|answer| std::cmp::Reverse((answer.at, answer.mail)));
    Ok(is_connected.then_some(answers))
}

/// Reads a mail's body and the time of a press, when its second line names the
/// human.
fn read(body: &str) -> Option<(What, Option<Ms>)> {
    let mut lines = body.split('\n');
    let kind = lines.next()?;
    let who = lines.next()?;
    if !["meolli user: your user ", "meolli room: your user "]
        .iter()
        .any(|mark| who.starts_with(mark))
    {
        return None;
    }
    if kind.starts_with("meolli copy: ") {
        return Some((What::Overheard, None));
    }
    if kind.starts_with("meolli message ") || kind.starts_with("meolli text ") {
        let typed: Vec<_> = lines.filter_map(|line| line.strip_prefix("> ")).collect();
        return Some((What::Message(typed.join("\n")), None));
    }
    if !kind.starts_with("meolli action ") {
        return None;
    }
    let event = lines.skip_while(|line| *line != "<a2ui-event>").nth(1)?;
    let event: Value = serde_json::from_str(event).ok()?;
    let action = &event["action"];
    let value = |name: &str| {
        let text = action["context"][name].as_str()?;
        (!text.trim().is_empty()).then(|| text.to_owned())
    };
    let approval = value("command")
        .zip(value("target"))
        .map(|(command, target)| Approval {
            is_yes: action["name"] == "approve",
            command,
            target,
        });
    let press = What::Press {
        choice: value("choice"),
        text: value("text"),
        approval,
    };
    Some((press, action["timestamp"].as_str().and_then(utc_ms)))
}

/// Milliseconds since 1970 of a UTC time as pager writes it, such as
/// `2026-12-31T07:33:16.399Z`.
fn utc_ms(text: &str) -> Option<Ms> {
    let (date, time) = text.strip_suffix('Z')?.split_once('T')?;
    let (time, fraction) = time.split_once('.').unwrap_or((time, "0"));
    let [year, month, day] = numbers(date, '-')?;
    let [hour, minute, second] = numbers(time, ':')?;
    let is_date =
        (1970..=9999).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day);
    if !is_date || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // A year that starts in March has its leap day at the end.
    let (year, month) = if month < 3 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let days = 365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 1;
    let seconds = (days - 719_468) * 86_400 + hour * 3_600 + minute * 60 + second;
    let ms: Ms = format!("{fraction:0<3}").get(..3)?.parse().ok()?;
    Some(seconds * 1_000 + ms)
}

fn numbers(text: &str, separator: char) -> Option<[Ms; 3]> {
    let parts: Option<Vec<Ms>> = text
        .split(separator)
        .map(|part| part.parse().ok())
        .collect();
    parts?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::utc_ms;

    #[test]
    fn times_are_read_across_leap_days_and_years() {
        for (text, ms) in [
            ("1970-01-01T00:00:00Z", 0),
            ("2000-02-29T12:00:00.5Z", 951_825_600_500),
            ("2024-03-01T00:00:00.001Z", 1_709_251_200_001),
            ("2026-12-31T07:33:16.399123Z", 1_798_702_396_399),
        ] {
            assert_eq!(utc_ms(text), Some(ms), "{text}");
        }
        for text in [
            "",
            "2026-12-31",
            "2026-13-01T00:00:00Z",
            "2026-12-31T07:33:16+09:00",
        ] {
            assert_eq!(utc_ms(text), None, "{text}");
        }
    }
}
