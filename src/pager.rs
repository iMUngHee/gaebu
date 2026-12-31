//! pager adapter. gaebu never reads pager's database; it only runs the
//! `pager` CLI (`whoami`, `who`, `version`, `send`). A trait so tests use a fake.

use crate::error::{Error, Reason, Result};
use crate::model::{Binding, NoticeKind};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhoAmI {
    pub session_id: String,
    /// The `(via ...)` source: `host` (Claude), `native` (Codex), or other.
    pub via: String,
    pub alias: Option<String>,
    pub tool: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostStatus {
    #[serde(rename = "available")]
    Live,
    Gone,
    #[serde(other)]
    Unknown,
}

/// Pager before 0.10 reports only aliases. An alias can change hands, so use
/// the bound session whenever the roster identifies it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hosts {
    Sessions(BTreeMap<String, (HostStatus, Option<String>)>),
    Aliases(BTreeMap<String, HostStatus>),
    Uniform(HostStatus),
}

impl Hosts {
    pub fn from_json(text: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Roster {
            sessions: Vec<Row>,
        }
        #[derive(Deserialize)]
        struct Row {
            session: String,
            presence: HostStatus,
            name: Option<String>,
        }
        let roster: Roster = serde_json::from_str(text).map_err(|e| {
            Error::new(
                Reason::PagerUnavailable,
                format!("invalid pager roster: {e}"),
            )
        })?;
        Ok(Self::Sessions(
            roster
                .sessions
                .into_iter()
                .map(|row| (row.session, (row.presence, row.name)))
                .collect(),
        ))
    }

    pub fn from_rows(rows: Vec<(String, HostStatus)>) -> Self {
        Self::Aliases(rows.into_iter().collect())
    }

    pub fn all(status: HostStatus) -> Self {
        Self::Uniform(status)
    }

    /// An alias-only roster cannot confirm that the seat still belongs to this session.
    pub fn confirms_alias(&self, session: &str, alias: &str) -> bool {
        matches!(self, Self::Sessions(rows)
            if rows.get(session).and_then(|(_, name)| name.as_deref()) == Some(alias))
    }

    pub fn status(&self, binding: &Binding) -> HostStatus {
        match self {
            Self::Sessions(rows) => binding
                .session_id
                .as_ref()
                .and_then(|id| rows.get(id))
                .map(|(status, _)| status),
            Self::Aliases(rows) => rows.get(&binding.alias),
            Self::Uniform(status) => Some(status),
        }
        .copied()
        .unwrap_or(HostStatus::Unknown)
    }
}

/// One `pager send`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message<'a> {
    /// A session id or an alias.
    pub target: &'a str,
    pub body: &'a str,
    /// Stable for one message, so pager returns the original instead of
    /// storing a retry by the same sender as new mail.
    pub event: &'a str,
    pub kind: NoticeKind,
    /// Set when no session is sending: a timer. pager shows the sender as
    /// `automation:<name>` and scopes the event to the name and task.
    pub automation: Option<Automation<'a>>,
}

/// pager's sessionless sender (`--automation <name> --task <task>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Automation<'a> {
    pub name: &'a str,
    pub task: &'a str,
}

pub trait Pager {
    /// `pager whoami [--session <id>]`.
    fn whoami(&self, session: Option<&str>) -> Result<WhoAmI>;
    /// `pager who --all`, read once for every alias.
    fn hosts(&self) -> Result<Hosts>;
    /// `pager export`: every stored mail, one JSON object a line. Unlike a
    /// listing, it marks nothing as read. A pager that keeps no mail has none.
    fn export(&self) -> Result<String> {
        Ok(String::new())
    }
    /// `pager send --event <event> --kind <kind> <target> <body>`.
    fn send(&self, message: &Message<'_>) -> Result<()>;
}

/// Runs the real `pager` binary with a per-call timeout.
pub struct CliPager {
    pub timeout: std::time::Duration,
    /// The executable to run; `pager` on `PATH` outside tests.
    pub program: std::path::PathBuf,
}

impl Pager for CliPager {
    fn whoami(&self, session: Option<&str>) -> Result<WhoAmI> {
        let mut args = vec!["whoami"];
        if let Some(id) = session {
            args.extend(["--session", id]);
        }
        parse_whoami(&self.output(&args)?)
    }

    fn hosts(&self) -> Result<Hosts> {
        // Without `--all` pager hides a session that has been gone for long,
        // which would read as unknown and keep its seat bound.
        match self.output(&["who", "--all", "--json"]) {
            Ok(text) => Hosts::from_json(&text),
            Err(error) => {
                // A failed lookup on a modern pager must not turn an alias
                // into evidence that the bound session ended.
                let version = self.output(&["version"])?;
                let minor = version
                    .strip_prefix("pager 0.")
                    .and_then(|v| v.split_once('.'))
                    .and_then(|(n, _)| n.parse::<u32>().ok());
                if matches!(minor, Some(0..=9)) {
                    Ok(Hosts::from_rows(parse_who(
                        &self.output(&["who", "--all"])?,
                    )))
                } else {
                    Err(error)
                }
            }
        }
    }

    fn export(&self) -> Result<String> {
        self.output_up_to(&["export"], 1 << 30)
    }

    fn send(&self, message: &Message<'_>) -> Result<()> {
        self.output(&send_args(message)).map(|_| ())
    }
}

/// The arguments after `pager`. Flags precede `--` so a target or body that
/// starts with a dash is still read as text.
pub fn send_args<'a>(message: &Message<'a>) -> Vec<&'a str> {
    let mut args = vec![
        "send",
        "--event",
        message.event,
        "--kind",
        message.kind.as_str(),
    ];
    if let Some(automation) = message.automation {
        args.extend(["--automation", automation.name, "--task", automation.task]);
    }
    args.extend(["--", message.target, message.body]);
    args
}

impl CliPager {
    fn output(&self, args: &[&str]) -> Result<String> {
        self.output_up_to(args, 1 << 20)
    }

    fn output_up_to(&self, args: &[&str], limit: u64) -> Result<String> {
        let started = Instant::now();
        let fail = |message: String| Error::new(Reason::PagerUnavailable, message);
        let mut child = Command::new(&self.program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| fail(e.to_string()))?;
        let pipe = child
            .stdout
            .take()
            .ok_or_else(|| fail("missing stdout".into()))?;
        // Drain concurrently: a full pipe must not prevent timeout enforcement.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = pipe.take(limit).read_to_end(&mut bytes).map(|_| bytes);
            let _ = tx.send(result);
        });
        // Wake on pipe closure instead of rounding every call up to a poll.
        // Closing stdout alone does not establish that the process exited.
        let output = rx.recv_timeout(self.timeout.saturating_sub(started.elapsed()));
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        return Err(fail(format!("pager exited {status}")));
                    }
                    let bytes = output
                        .map_err(|_| fail("pager output timeout".into()))?
                        .map_err(|e| fail(e.to_string()))?;
                    return String::from_utf8(bytes).map_err(|e| fail(e.to_string()));
                }
                Ok(None) if started.elapsed() < self.timeout => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                outcome => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(fail(match outcome {
                        Err(e) => e.to_string(),
                        _ => "pager timeout".into(),
                    }));
                }
            }
        }
    }
}

/// Parse `pager whoami` output. Tolerates padding; `session: unattributed`
/// is an error (`unresolved_caller`).
pub fn parse_whoami(text: &str) -> Result<WhoAmI> {
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.trim().strip_prefix(name).map(str::trim))
    };
    let session = field("session:").unwrap_or("");
    let (id, source) = session.split_once(" (via ").ok_or_else(|| {
        Error::new(
            Reason::UnresolvedCaller,
            "pager did not resolve a session source",
        )
    })?;
    let via = source.strip_suffix(')').unwrap_or("").trim();
    let id = id.trim();
    if id.is_empty()
        || id == "unattributed"
        || id.chars().any(char::is_whitespace)
        || via.is_empty()
    {
        return Err(Error::new(
            Reason::UnresolvedCaller,
            "invalid pager session identity",
        ));
    }
    Ok(WhoAmI {
        session_id: id.into(),
        via: via.into(),
        alias: field("name:").filter(|s| !s.is_empty()).map(str::to_owned),
        tool: field("host:")
            .and_then(|s| s.split_whitespace().next())
            .map(str::to_owned),
    })
}

/// Parse `pager who` output into (alias, host status) rows.
///
/// The HOST cell is read by its position under the header. A row has other
/// cells that hold the same words (THREAD is `unknown` for every Claude
/// session), and ROOT may contain spaces. pager aligns columns by character
/// count, so positions are counted in characters, not bytes.
///
/// HOST is the process a session's last hook ran in. Claude has one for each
/// session, so `gone` proves the session ended. One Codex process runs many
/// threads and may be replaced before a thread's next hook, so there it proves
/// nothing.
pub fn parse_who(text: &str) -> Vec<(String, HostStatus)> {
    let mut lines = text.lines().skip_while(|line| !line.starts_with("NAME"));
    let Some(header) = lines.next() else {
        return Vec::new();
    };
    let column = |name: &str| header.find(name).map(|at| header[..at].chars().count());
    let (Some(tool), Some(root), Some(host), Some(last)) = (
        column("TOOL"),
        column("ROOT"),
        column("HOST"),
        column("LAST"),
    ) else {
        return Vec::new();
    };
    // Rows follow the header without a gap; the first line that has no HOST
    // cell ends the table (pager may print a note after it).
    lines
        .map_while(|line| {
            let name = line.split_whitespace().next()?;
            let cell = |from: usize, to: usize| -> String {
                let text: String = line
                    .chars()
                    .skip(from)
                    .take(to.saturating_sub(from))
                    .collect();
                text.trim().to_owned()
            };
            let status = match cell(host, last).as_str() {
                "live" => HostStatus::Live,
                "gone" if cell(tool, root) == "codex" => HostStatus::Unknown,
                "gone" => HostStatus::Gone,
                "unknown" => HostStatus::Unknown,
                _ => return None,
            };
            Some((name.to_owned(), status))
        })
        .collect()
}
