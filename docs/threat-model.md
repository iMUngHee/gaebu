# Threat model and operational boundaries

Gaebu v0 assumes cooperative agent processes running under one local OS user.
It preserves organization and checks coordination rules despite context resets
and separate sessions. It is not a security boundary between those processes.

## Accidents the engine checks

- Peer mail, queued pager pokes and recognized host notification wrappers being
  mistaken for the human's current root instruction.
- Root quotes reused after the human's later prompt, an interruption or an
  observed Stop.
- Delegation outside valid verbs or declared scope.
- Actions by pending, replaced or mismatched session bindings.
- Conflicting leases and state transitions after cancellation.

Agent interpretation remains necessary: a quote occurring in the current prompt
does not establish that the human intended the particular operation or target.
The engine checks provenance and boundaries, not natural-language meaning.

## Root evidence window

UserPromptSubmit events determine prompt sequence. Only the latest user or
excluded prompt can supply evidence, and an observed Stop closes the window.
A quote must occur in that prompt after whitespace normalization and contain at
least six Unicode scalar values, unless it is the whole prompt. A fragment that
short could be cut from a sentence that says something else; a whole prompt
cannot, and a stop is often that short ("잠깐 멈춰"). The exception covers every
root directive, so a short reply such as "네" can back an appointment the agent
proposed; the six-scalar floor never judged meaning either, and `strength`
records how directly the words named the action. Duty sources follow the same
rule against a recorded user prompt. Prompt hashing trims outer whitespace
and converts CRLF to LF. Prompt text is bounded, so a quote outside the retained
prefix cannot be checked, and a short quote of a prompt longer than the prefix
is never the whole prompt.

Notices are passed over while the turn that holds the words is still running: a
pager poke, a background task's report or a peer's message says nothing the
human said, so it neither supplies evidence nor withdraws it. That takes both:

- The prompt has exactly the form its sender writes, from the first word to the
  last: a poke that names a Claude or Codex session or `gaebu stalled` as the
  sender, a `<task-notification>` that a background task completed or failed, or
  an `<agent-message from="...">`. Anything else withdraws the words before it:
  words around a notice, a sender label with spaces, an attribute the host does
  not write. So does whatever may carry the human's own later word: a poke from
  any other sender, such as a Discord bridge or an automation, a monitor's
  event, and the report of a stopped task.
- It carries the same turn id as the words (`prompt_id` from Claude Code,
  `turn_id` from Codex). A host sends no Stop when the human interrupts, but
  whatever comes next has another id, so a notice that wakes the session does
  not bring the stopped instruction back. Without an id the notice closes the
  window. Observed in Claude Code 2.1.358 and Codex 0.180.0.

Anything the human types into the turn replaces the words before it; the engine
does not judge whether the two agree. Two cases remain that it cannot tell from
a notice: words typed inside the body of a pasted report or message, and a name
changed in a pasted poke. The Claude mod's composer record tells them apart;
Codex has none.

The human's later word can also reach the session without withdrawing the
earlier ones, so the agent must read waiting mail before it acts on them:

- pager before 0.14.1 names only the session in a poke for mail the human sends
  with `pager send --human` from inside an agent's session. Later versions end
  the sender with `(human session)`, which withdraws the words.
- A notice does not show what the mail says, and a peer's mail, a peer's message
  or a background agent's result may report what the human said.
- Codex runs a queued poke as a turn of its own once the running turn has ended
  (observed in 0.180.0). Until then nothing tells the running turn that mail
  has come, from Discord or anyone else.

The human's reply to a question (`gaebu answer --evidence`) must quote the whole
prompt, because other members read the quote as what the human said. The engine
does not judge whether the prompt is about that question. Nor does it know when
a question moved to the human's queue: words said after it was raised count,
even if its superior left only later in the same turn.

The most recent 50 user-prompt texts per session, each at most 4 KB, are retained
under `~/.gaebu/sessions/`. These records can contain private instructions and
project information; treat that directory as local session data.

`~/.gaebu/capture.on` enables developer capture of raw hook stdin from every
session into `~/.gaebu/capture/`. Gaebu skips capture when `background_tasks`
is nonempty because even a monitor may include a private command. The Stop
log retains only whether a non-monitor task was present. Other captured
inputs may include private prompts and host metadata. Remove `capture.on`
after collecting the needed fixtures and redact personal content and session
identifiers before publishing them.

For a mod-active Claude prompt, a matching composer record is required. Heartbeat
activity is evaluated at prompt time and expires after one hour. Hook-only
prompts still invalidate an older prompt even when they cannot supply evidence,
except notices of the same turn.
Without an active mod, a prompt passing the exclusion filter can supply evidence.

Composer and hook records may arrive in either order. Matching uses the same
session's digest, consumes records once in prompt sequence order and is bounded
by Stop events rather than a fixed ten-second timeout. A record on the exact
millisecond of a Stop is conservatively excluded from the next turn. Composer
provenance overrides a string exclusion, allowing a human to discuss those
marker strings. Records are meaningful only within the caller's session log;
the event structure does not independently identify its session.

A session counts as mod-active for a prompt when a mod heartbeat falls within
one hour before the prompt or up to ten seconds after it. The ten seconds absorb
the mod's heartbeat arriving just after the shell hook records the prompt, since
the order of the two is not guaranteed. Disabling the mod mid-session can leave
hook-only evidence unavailable until the last heartbeat expires, for at most one
hour. An observed Stop closes evidence
even if another Stop hook keeps the host turn going. These are conservative
failures. A peer delivery that does not trigger UserPromptSubmit may not close
the evidence window; that residual risk is accepted for cooperative processes.

## Words from Discord

When the current turn holds no words that fit, `hold`, `release` and `answer`,
and the Schedule's own `hold` and `release`, look at what the human answered on
Discord. meolli brings those answers as mail of pager's `discord` peer, and
`pager export` lists them without marking anything as read. A mail counts when
all of this is true:

- pager stored it as the human's, from `discord`, for the caller's own session.
- meolli's second line says that the user wrote it or pressed it. A person's
  own lines are quoted with `> `, so nobody can type that line, and other
  people's mail does not have it.
- It is less than a day old, counted for a button from when it was pressed.

What it may back depends on what a mistake would cost:

- A stop takes a quote of a message, or of the `choice` or `text` that a pressed
  button carries, by the rule for a prompt. A later prompt does not withdraw it.
- An answer takes the whole of such a text, until the human's next prompt at the
  terminal.
- A release takes only a yes to a card that shows this release and the id, name
  and release condition of this hold, letter for letter, such as the card of
  `meolli approve`. A later no to that card ends the yes, and so does the next
  thing the human writes in this session's terminal or in a Discord mail that
  reaches it: a message, one to another session in its room, or the `text` of
  another card. A choice on another card does not.

Every other root directive stays at the terminal. A mail is used like a prompt:
it never undoes a later directive, and one that released a target does not
release it again. The team record of an answer, or of the hold or release of a
duty or bu, names the mail.

Not covered:

- Whoever controls the human's Discord account, or a process here that can write
  to pager or run meolli, can give these words. The forgery section below applies.
- A button carries what the card holds: the label an agent wrote, or a field that
  another person allowed on Discord filled in. The press says that the human sent
  it, not that they typed it. An agent that needs their own words asks for a
  message.
- A prompt that the hook takes for a notice, such as the human's own words around
  a pasted poke. It ends a yes or an answer only where the mod's composer record
  shows that they typed it, because the poke that brings the yes looks the same.
- An answer or a stop that a later message on Discord takes back, because people
  answer several questions in a row there. The agent must read waiting mail
  before it acts.
- A message counts from when it arrived. One that was late may seem to answer a
  question raised after it was written.

## Deliberate local forgery is outside the model

Project Schedules have the same cooperative-process boundary. The registered
canonical file and runtime state are separate stores with Schedule-before-State
locking. A committed dispatch manifest plus token makes runtime materialization
recoverable and idempotent; it is not a two-file atomic commit. Live execution
rechecks the manifest, current authority and human stops. Unknown runtime origin,
corrupt current state and previous-generation recovery data cannot prove a token
absent. Explicit abandonment leaves a tombstone that rejects delayed replay.

Use CLI/MCP writers for active Schedule changes. Direct edits bypass the file
lock, revision checks, authority and human-evidence path. Separate computers
editing independent copies are not coordinated by local OS locks. A copied
Schedule's member and unit references carry their runtime/team origin and remain
unresolved until explicitly assigned locally; matching numeric IDs alone grant
nothing. Existing free-form documents without the recognized schema are refused
without overwrite.

A process with the same user's filesystem and execution access can forge hook
stdin, write or alter Gaebu files, invoke the composer-record CLI itself, inject
host messaging socket content, or use terminal send-keys to imitate typed input.
The CLI and MCP do not prevent those actions. A digest detects matching text; it
does not establish who typed it. Host metadata and composer provenance support
accident prevention under the cooperative assumption.

The deployed `Bash(gaebu*)` permission also lets an agent invoke the composer
recording command directly. Deliberately doing so is local forgery outside this
threat model; the permission is not proof of a human composer event.

Filtering recognizes a finite set of observed or explicitly documented wrapper
markers. New delivery formats can be classified as user prompts until captured
and covered by a narrow rule. A bare `From ` prefix is not an exclusion because
it also occurs in ordinary user prose. A new delivery path or changed host
wording can bypass those heuristics.
Synthetic wrapper tests prove the implemented string rules only. Real host
capture and replay, when performed, must be reported separately with host version
and event type; synthetic fixtures must never be labeled as actual captures.

## Identity and pending appointments

An alias designation initially creates a pending member. The target's hook must
confirm its representative Pager alias against its own session id before the
member can act. The engine uses Pager's public interface rather than its DB.

Pager cannot publicly resolve another alias to a session id at designation time.
If an alias moves before the first confirmation, the new session may take that
pending binding. The designation is therefore not a session pin at appointment
time. Report confirmation separately, including its session id and timestamp.
After binding, a session mismatch is stale and requires explicit rebind.

Lack of recent hook sightings means quiet, not proven death. Unknown Pager
liveness is not proof that a session is vacant. Pending members cannot exercise
authority, accept duties or acquire leases. A confirmed binding still does not
make untrusted message contents safe.

## Scope, storage and quality boundaries

Scope uses project-relative paths, directory prefixes or explicit resources;
arbitrary glob containment is refused. `**` covers paths and `res:**` resources.
Comparisons lowercase names on every OS, so case-sensitive filesystems can have
broader scope matches than their native path identity. Teams spanning multiple
repository roots are outside v0.

State mutation uses an OS file lock and durable replacement; reads can use the
previous generation with a warning after corruption. Writes refuse corrupt
current state. A state written by a newer schema is refused as unsupported,
with no fallback and no repair over it. The schema-2 migration keeps the
schema-1 original in `state.v1.json` and writes the previous generation as v2
first, so a gaebu 0.1 binary fails closed rather than reading a stale v1 state.
The schema-5 migration preserves schema-1/2/3/4 originals and publishes both
runtime generations as schema 5, so older binaries cannot discard archive
boundaries. Per-session logs use their own locks. Those mechanisms coordinate
cooperative writers and do not prevent a same-user process bypassing the engine.

Runtime archives are committed byte prefixes, protected by `state.lock` for
append, truncation and archived duty lookup. Hot duty reads use the caller's
snapshot and its team authorization without the global lock. Before append,
missing/short committed prefixes and missing boundary newlines fail closed; typed parsing is deferred
to lookup. Lookup validates the whole committed duty prefix and rejects
malformed entries, while ignoring uncommitted suffixes. This detects accidental
truncation and malformed JSON, not malicious edits to otherwise valid JSON.
Hot foreign-team duties retain `no_grant`; archived contracts are searched
only in the caller team's file and foreign IDs return `not_found`.

Archive file sync precedes sync of its team directory, archive
directory and home directory, then runtime state publication. Every successful
state rename also syncs its parent, including the previous generation and
Schedule saves. Session-log replacements retain file sync and rename without
parent-directory sync, keeping this extra I/O outside prompt hooks. A sync error
after rename may report failure after the state became visible; it does not
promise rollback. Both visible generations remain
safe because archive data was synced first. A network share on Windows may
refuse to sync a directory; there only file sync and rename hold. Process tests
exercise publication failure, retries and lock races; they do not prove physical
power-loss ordering, which requires code inspection or platform fault testing.

Leases also compare overlapping scopes across Active teams with the same
non-empty project label. This is label equality, not canonical repository
identity: different labels for one repository do not coordinate, and reusing
a label for unrelated repositories can cause conflicts. Empty labels remain
team-local. Leases are advisory reservations, not filesystem edit guards.
Duty completion records the recipient's assertion; review and runtime verification establish
quality. Automated tests and seeded fixture teams do not prove a real human's
appointment workflow, host delivery, or context restoration. Report each tested
evidence class separately and mark unperformed runtime checks as UNVERIFIED.

## Residual races and delivery

A root directive re-checks its evidence under the state lock, but the hook
records prompts and Stop events under a per-session lock. A prompt or Stop that
lands between that re-check and the commit can still lose the race; the window
is the length of one in-memory operation. Notices are delivered at least once:
a notice leaves the outbox only after pager accepted it, so a crash between
sending and bookkeeping can deliver it twice but never drops it silently.


## Holds, sources and strength

A hold, like every root directive, rests on a quote of the caller session's
current user prompt, or of the human's [words from Discord](#words-from-discord).
Any session bound in the target's team may set or lift a hold on any duty or bu
of that team: the model has one human, and where they spoke does not change who
they are. A peer that can forge prompts can forge a hold too (see the forgery
section above).

A hold on a duty does not follow its brief: a superior that cancels a held duty
and issues the same brief again starts an unheld duty. Only the rules ask
agents not to do that. To stop a line of work whatever duties carry it, hold
the bu.

A duty's `source` is matched against the user prompts the hook recorded in the
issuer's own session. The log keeps the last 50 user prompts and up to 4 KB of
each, so an older or later-cut quote is refused. A source records which words
a duty answers; it grants no authority.

`strength` is the calling agent's own judgement of how directly the user's
words named the action and target. Gaebu records it and shows inferred root
authority as 가절월(추론); it does not verify the judgement or refuse inferred
directives.

Notices are an attention budget, not a delivery guarantee for every change:
Record changes reach a member on its next card, not through pager. Dedupe
compares text only while a notice is still queued.

### Archive expiry and missing files

The default 64 MiB limit applies separately to each Schedule and team/stream and
automatically deletes old segments irreversibly. Set `GAEBU_ARCHIVE_LIMIT_MIB`
or back up history before upgrading when deletion is unacceptable. The newest
segment is retained even when oversized, and failed unlink/sync defers expiry.
Missing oldest prefixes, including a wholly absent archive, are interpreted as
expired history; accidental loss there is not distinguishable from expiry.
Missing files behind retained older files remain corruption. Bookkeeping may
outlive expired files after a failed publication or repair. Directory syncs order
deletions; without them, as on some network shares on Windows, power loss may leave
a detected hole. Explicit maintenance removes files outside current bookkeeping;
this also discards unpublished generations left by failed writes or repair.

Expiry never proves completion. Retained Schedule tombstones keep their guard
meaning, while expired detail and tombstone-less dependencies are refused.
Runtime expired duty lookup is indistinguishable from an unknown duty ID. Older
binaries must not be mixed with schema 3 Schedule/schema 5 state writers.
