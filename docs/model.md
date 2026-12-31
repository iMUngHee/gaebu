# Gaebu data model

This is the contract for what Gaebu stores and prints. The Rust types in
`src/model.rs`, `src/schedule.rs`, `src/stage.rs`, `src/card.rs` and
`src/board.rs` are its source of truth; this page explains them. The JSON in `~/.gaebu/state.json` is exactly their serde form, with
`schema_version: 6`. Schema 1–5 files migrate on first write (see
[Schema 6 migration](#schema-6-migration)).

## Vocabulary

Six names come from the Three Kingdoms period. They are a motif adapted for
software, not a historical reconstruction.

| Term | Meaning in Gaebu |
| --- | --- |
| 가절월 (gajeolwol) | Command authority. The member holding a team's root grant has it. |
| 개부권 (gaebu-gwon) | The `open` verb: open a bu below you and recruit into it. |
| 부 (bu) | A unit. Every member belongs to exactly one bu. |
| 속관 (sokgwan) | A member of a bu, written "<bu name> 속관 <title> <alias>". |
| 소임 (soim) | A duty: an outcome-level commitment. |
| 팀기록 (team record) | Decisions, handoffs and changes worth keeping. |

Everything else keeps its technical name: member, binding, grant, lease,
escalation, cancel, vacant, hold.

Display titles are cosmetic. Authority comes only from grants.

| Seat | Titles |
| --- | --- |
| Commander | 대장군 · 표기장군 · 거기장군 · 위장군 |
| Head of a bu below the commander's | 정동 · 정서 · 정남 · 정북 · 진동 · 진서 · 진남 · 진북 · 전 · 후 · 좌 · 우장군 |
| 속관 of the commander's bu | 장사 · 사마 · 종사중랑 · 주부 · 기실독 · 참군 |
| 속관 of a bu below it | 장사 · 사마 · 주부 · 공조사 · 문하독 · 녹사 |
| Separate Schedule manager | 황문시랑 |

A seat draws its title from its pool by a fixed hash of the team and member
ids, so the same seat draws the same title wherever it is computed. Heads do
not repeat within a team and 속관 do not repeat within a bu; the same staff
title can appear in two bus. A full pool hands out a numbered title (`녹사2`).
When a member moves to another bu or returns from a closed one, a title from
these pools is drawn again for the new seat; any other title, including one a
person set and one from an earlier release (승상, 연, ...), stays. The check
looks at the title text alone. A title can address a member only while it is
unique among the team's active members.

## Entities

- **Runtime origin**: a stable `runtime_id`, initialized on the first committed write, qualifies local organization references and prevents another machine's numeric IDs from matching accidentally. Empty fresh reads remain empty.
- **Schedule registration**: `State.schedules[team]` records a canonical absolute project artifact path, its immutable Schedule ID, optional manager member, optional `offer` target team ID and a `predecessors` set of inherited team IDs. The commander schedules when no manager is named or the named seat is pending. The manager member ID and the seat's binding determine the handoff, without a second stored directive. Registration is local authority; the file cannot create grants. Adoption transfers the registration and accumulates predecessors, excluding its new owner. See [Schedule operations](schedules.md).
- **Team**: one commander and everyone under them. `project` is a label that
  scopes are relative to. `root_bu` is the commander's own bu (named after
  the commander's title, 대장군부 for example). `status` is `active` or `cancelled`.
- **Bu**: `parent` (none for the root bu), `head` (a member), `name` (the
  head's title + 부 by default), `status`: `open`, `closed` or `cancelled`, and
  an optional `hold` over every duty in it and in the bus below it. Bus go
  two deep: only the commander's bu can have one opened below it, and a
  deeper `bu open` or `bu form` is refused with `depth_limit`. A state that
  already holds deeper bus keeps them, and they can be closed or cancelled.
- **Member**: a seat. It has a stable id, `bu`, `superior` (none only for the
  commander), `title`, `status` (`active` or `dismissed`) and a binding.
- **Binding**: which session currently speaks for the member.
  - `pending`: designated by pager alias, not yet confirmed.
  - `bound`: the target session's own hook confirmed that pager reports the
    same alias for it. A root directive (`appoint`, `assign`, `rebind`) run
    by the session it names binds that seat in the same transaction, since
    no later hook would be woken to confirm it. The directive is refused
    with `conflict` when that session already holds another live seat: one
    that is not dismissed and whose bu and team are not cancelled or closed.
  - `vacant`: the session was observed gone, the alias moved, or the seat was
    rebound. With pager 0.10 or later, Gaebu checks `presence` by session id.
    A live row with the same session and name confirms the alias in that
    lookup. A missing or different name on a live row still requires
    `pager whoami --session` to establish a move. Unknown presence leaves the
    binding intact. The older text roster identifies seats by alias and
    reports the host, so live rows there need the same confirmation.
    Only a Claude session is observed gone: many Codex sessions share
    one process, so its end proves nothing about one of them. A Codex seat
    whose session is over stays bound until it is rebound or dismissed.
  - "quiet" is not stored. A card shows it when a bound session has gone
    unseen by the hook for 2 hours or more.
- **Grant**: `grantor` (none for the root grant from the user), `grantee`,
  `verbs` ⊆ {assign, amend, cancel, reassign, open, arbitrate}, `scope`
  patterns, `status`, and `evidence` for root grants. Validity is computed at
  use time: the grant is active, its grantor is not dismissed, the grantor's
  own authority is valid, and the team is active.
- **Evidence**: the user's words behind a root directive: `session_id`,
  `prompt_seq`, `sha256`, `attest` (`composer`, `hook_filtered`, `fixture`),
  `quote`, `at`, and `strength`. Words from Discord have 2^52 plus the number
  of the pager mail as `prompt_seq`, and `hook_filtered`. `strength` is
  `explicit` when the words name both the action and its target, `inferred`
  when the agent interpreted either ("가절월 줄게", "개부해라"). It is recorded
  and shown, never enforced.
  When the user later confirms an inferred appointment in explicit words,
  `appoint <alias> --explicit` replaces the root grant's evidence and keeps
  the inferred quote in the team record; inferred words never replace
  explicit ones.
  The root grant keeps the appointment's evidence; every other root directive
  keeps its own in its `root_actions` entry.
  A command retried late never undoes what the user said since. Words are
  refused with `no_user_evidence` when they are older than the hold they would
  lift, or than a later release, rebind, dismissal or team cancellation of the
  same target, and when they already released a target that is held again.
  Words that name an alias mean whoever held it when they were said. They are
  refused when a later directive took the alias from its seat. They are also
  refused when a commander, or an earlier directive that ran late, freed the
  alias after them and it then went to another existing seat. Each time an
  alias leaves its seat is kept in `root_actions` under a `freed` key; a
  commander's own decision has no evidence there. A dismissal is refused
  whenever its alias went to the seat after the words.
  Repeating a directive whose seat has since ended or moved, or with other
  arguments, is refused with `conflict`. The release of a Schedule item is kept
  under the Schedule's id and the item's, as `<schedule>/<item>`.
- **Duty**: `intent`, `outcome`, `scope`, `decision_rights`, `escalate_on`,
  `done_criteria`, optional `plan_ref` and `exec_root`, `status` (`proposed`,
  `accepted`, `declined`, `blocked`, `done`, `cancelled`, `handed_off`), a
  `version` for optimistic concurrency, an optional `hold`, and an optional
  `source`: the user's words the duty answers (`session_id`, `prompt_seq`,
  `sha256`, `quote`, `at`), matched against a prompt the hook recorded in the
  issuer's own session. Amending without a source keeps the one recorded. A linked duty also has an optional `schedule_ref` containing Schedule/item identity, dispatch token and immutable manifest hash; manifest-changing amendment is refused.
  An accepted duty may carry an optional `wait` its assignee recorded with
  `gaebu duty wait`: `on` (`{"kind":"lease","key":…}` or
  `{"kind":"member","id":…}`), `note`, `at` and `until`. Stall detection
  leaves the duty alone while the wait holds; see
  [waiting on purpose](stalled.md#waiting-on-purpose). Any status change,
  amendment, cancellation or Schedule handoff clears it.
- **Hold**: a human stop on a duty or a bu: `evidence` (the user's words that
  set it), `until` (the release condition, 1-120 characters on one line;
  whitespace and control characters collapse) and `at`. Only
  root directives (`gaebu hold`, `gaebu release`) set or lift one. Holds are
  independent: a duty is held while its own hold or any hold on its bu or the
  bus above it remains. While held, its assignee cannot accept, finish, block,
  unblock or hand it off, nor take or renew a lease that only it covers
  (refused `held`); declining, escalating, recording and releasing leases stay
  open. A superior may still amend or cancel it; neither lifts the hold.
  Leases already held stay until they expire, are released or arbitrated.
- **Lease**: a `key` (a scope pattern or `res:<name>`), `mode` (`exclusive` or
  `shared`), a holder member and session, and `expires_at`. A lease resolves
  conflicts. It confers no decision rights.
  Exclusive overlaps conflict within a team and across Active teams sharing
  the same non-empty `project` label. Empty or different project labels keep
  separate namespaces. Shared/shared overlaps remain allowed. Conflict errors
  name the holder's team and lease.
- **Escalation**: `from`, `to` (none means the user's queue), an optional
  `duty`, a `question`, an `answer`, a `status` (`open`, `answered`,
  `withdrawn`, `superseded`) and `superseded_by`. An asker has at most one open
  escalation per duty (or per "no duty"): raising the same question again
  (whitespace aside) returns it unchanged, a different question supersedes it.
  Only the asker withdraws one. After every committed change, an open
  escalation whose asker was dismissed or sits in a cancelled team or a
  cancelled or closed bu becomes `withdrawn`, and the record says that the
  asker's seat ended. One whose recipient can no longer answer (vacant,
  pending, dismissed, in a cancelled bu) moves to the asker's nearest live
  superior, or to the user's queue when there is none or the asker's own seat
  is vacant or pending.
  The human's reply is recorded by the asker with `gaebu answer <id>
  --evidence "<words>"`: the human's whole current prompt in the asker's
  session, or their whole answer to it on Discord, said after the question. That
  text becomes the `answer`, and its evidence is kept with the root directives.
  They confer no grant and lift no hold. An `answered` escalation with no `to` is always the human's.
  An answer stays in the state while its duty is open.
  `closed_at` records answer, withdrawal or supersession time. Legacy closed
  entries without it use `answered_at`, then `created_at`, for retention.
- **Record**: `kind` (`decision`, `handoff`, `change`, `note`), `author`,
  `refs`, `text`.
- **Outbox**: notices waiting to be delivered with `pager send`, where the
  target is the recipient's session id, or its pager alias while the seat is
  pending. `body` is what is sent, with any note below its line; `text` is the
  body without its record id, the dedupe key. `kind` is the pager kind: `release` for a cancellation, a
  dismissal and a hold, which pager delivers even to a recipient whose wakes
  are paused, and `update` for everything else. Each notice is sent with the
  event id `gaebu-<runtime id>-<notice id>-<kind>`, so the same session
  sending it again does not create new mail. See [Notices](#notices).

## Scope patterns

| Pattern | Matches |
| --- | --- |
| `**` | every path |
| `a/b/c` | exactly that path |
| `a/b/**` | that directory and everything below it |
| `res:<name>` | one resource, e.g. `res:gpu` |
| `res:**` | every resource |

Paths are project-relative, use `/`, and are compared lowercased. Anything else
is `invalid_scope`, including empty segments, `.`, `..`, `\`, `:`, a leading
`/`, and any other wildcard. The root grant's scope is `["**", "res:**"]`.

`a/b` names one path, so a duty scoped `src` does not cover `src/a.rs`: write
`src/**`. `**` covers paths only, so a resource lease needs `res:<name>` or
`res:**` in an accepted duty's scope. Delegating `assign`, `amend`, `cancel`
or `arbitrate` over no scope is refused `invalid_argument`, since every later
use would be refused; `open` and `reassign` also work unscoped. A duty may
have no scope, but its assignee then takes no lease. When the member lacks
the requested verb, `no_grant` names it and any requested patterns. An `out_of_scope`
refusal names the requested patterns and what the grant or the accepted
duties allow.

## Notices

Every change is a team record. Only a change its recipient must act on
interrupts them with a pager notice (Act); the rest wait for the next card
(Record).

| Act (pager notice) | Record (team record and card only) |
| --- | --- |
| duty issued, amended, cancelled (to the assignee) | duty accepted, unblocked, wait recorded or cleared |
| duty declined, blocked, done, handed off (to the issuer) | grant delegated |
| hold set or lifted (to the assignees it covers) | bu closed, title changed |
| escalation raised, superseded, rerouted, withdrawn (to the recipient) | binding confirmed |
| escalation answered (to the asker) | a seat awaiting confirmation (to its superior) |
| lease force-released (to the holder) | member vacant |
| bu or team cancelled, member dismissed, grant revoked, member moved | lease acquired, renewed, released |
| bu opened (to the new head) | escalation closed because the asker's seat ended, or answered by the human |
| seat designated or rebound: appointment, assignment, member added, seat rebound (to the new seat's alias) | |

A notice goes to the recipient's bound session. A pending seat has none, so
the one notice it gets, that it was designated or rebound, is sent to its
pager alias: the page gives that session a prompt, and its hook confirms the
binding. Pager accepting the page is not the confirmation; a hook that cannot
finish its check leaves the seat pending until the session's next prompt, and
a page pager refuses ten times ends as an "undelivered notice" record. A page
still queued when the seat is confirmed or rebound again is dropped. A vacant
seat gets no notice.

A decline, a block, a handoff and a completion carry the assignee's note under
the notice's line, up to 4,000 characters; a longer one ends with the
`gaebu duty show` command that prints it whole. The team record keeps only the
line. One notice therefore reports the result, and a second message about it
only wakes the issuer again.

No notice goes to the actor's own session, or when the newest notice still
queued for that target has the same `text` (also while a flush holds it), so
a change that flips back and forth still arrives in order. Once delivered,
the same change raised again is a new notice.

## Stage

Each open duty has one stage: the first row that matches. The card, `gaebu
board` and MCP `me`/`board` all compute it with `card::duty_view`.

| # | Stage | Label | Condition |
| --- | --- | --- | --- |
| 1 | `ended` | 종료 | done, declined, cancelled, handed off, or its bu is cancelled |
| 2 | `held` | 보류 | a hold covers it |
| 3 | `awaiting_answer` | 답변 대기 | its assignee has an open escalation on it |
| 4 | `awaiting_acceptance` | 수락 대기 | proposed |
| 5 | `blocked` | 막힘 | blocked |
| 6 | `vacant` | 자리 빔 | accepted, but the assignee's seat is vacant, pending or quiet |
| 7 | `working` | 진행 | accepted |

Views list held duties first and drop ended ones. The roster pane orders
duties by stage (held, awaiting answer, awaiting acceptance, blocked, vacant,
working).

## Refusal reasons

`leased_by`, `stale_binding`, `pending`, `cancelled`, `out_of_scope`,
`not_member`, `no_grant`, `invalid_scope`, `no_user_evidence`,
`unresolved_caller`, `not_found`, `invalid_argument`, `conflict`, `busy`,
`store_write_failed`, `store_corrupt`, `store_unsupported`, `held`,
`pager_unavailable`, `depth_limit`.

`store_unsupported` means the state was written by a newer schema; nothing
falls back from it. `held` names the effective release condition and how many
more holds remain.

With `--json`, a refusal prints `{"ok": false, "reason": "...", "message": "..."}`
and exits 1.

## Card JSON

`gaebu me --json` prints the following Card fields; `schedule` is omitted for unregistered teams:

| Field | Type | Meaning |
| --- | --- | --- |
| `rev` | number | store revision the card was built from |
| `member` | string | member id |
| `alias` | string | pager alias of the binding |
| `title` | string | display title |
| `team` | string | team name |
| `bu` | string | bu name |
| `binding` | string | `pending`, `bound`, `quiet` or `vacant` |
| `chain` | string[] | 대협 → commander → ... → me; the commander reads "가절월(추론)을 받은 …" when the root grant's evidence is inferred |
| `superior` | string or null | superior's display name |
| `duties` | object[] | open duties, held first: `id`, `status`, `stage`, `stage_label`, `outcome`, `scope`, `done_criteria`, `decision_rights`, `hold` (release condition, `(+N)` more), `source` (quote), full intent/escalation/plan/execution-root/version/note/issuer/assignee and original-unit fields |
| `stuck` | string[] | duties I issued that are blocked or held, blocked first and then the longest unchanged, as `<id> <assignee's alias> [<막힘 or 보류>] <reason or release condition>`; the reason is cut at 60 characters; a block stays listed while a question about it is open; the text form names three and counts the rest |
| `peers` | string[] | same-bu members, the bu head, direct subordinates, holders of leases overlapping my duties |
| `leases` | string[] | my live leases as `<id> <key> <mode>` |
| `escalations` | string[] | open escalations I raised or must answer |
| `answer` | string or null | the newest answer about a duty I hold open, or one from the last 24 hours to my own question about no duty |
| `cancels` | string[] | cancelled team, bu or duties that affect me |
| `norms` | string[] | one or two behaviour reminders (see `docs/protocol.md`) |
| `schedule` | object, optional | canonical Schedule observation, qualified viewer identity, role, management counts and next judgment; errors are explicit |
| `hash` | string | sha256 of the card's semantic content, including its Schedule observation when registered |

The text form (`gaebu me --card`, also what hooks inject) is at most 12 lines.
Cancels, open escalations, up to three `보류: 소임 <id> — <until>` lines and the
`내 발령 중 멈춤: …` line for `stuck` survive truncation; more holds collapse
into `보류 +N`. A cut card points to `gaebu me --json` for the rest.

The hooks remember the hash after a successful full write. A prompt with
the same hash leaves stdout empty, even when the store revision changed.
Prompt recording and binding confirmation still run. Session start and
post-compaction events restore the full card. A recent Claude compose stamp
leaves delivery to the mod and clears suppression for the next fallback.

## Board JSON

`gaebu board --json` prints `{rev, token, teams: [...], user_queue: [...]}`.
Each team lists its bus (with any `hold`), and each bu lists its members with
display name, binding (`quiet` included), open duties as duty views in stage
order, and live leases as `<id> <key>`. MCP `board` returns the same view for the caller's
team. Units are parent-first with `parent` and `depth`, so clients do not flatten the hierarchy. `user_queue` holds the open questions put to the human as `<id> <asker's alias> (<team>): <question>`, with `[vacant]` or `[pending]` after the alias of a seat that has no session to reply in, and without those whose asker's seat ended or whose asker's session gave no sign for 30 days while no open duty waits for the answer. Registered teams include their derived `schedule` view. `duty show` and MCP `duty_get` read complete contracts, including ended duties, within the requesting member's team. Their `questions` list the open and answered escalations about the duty: `id`, `question`, `answer`, `answered_by` (`대협`, or the seat's title and member id) and `answered_at`. An ended duty may show none, since its answers leave with the archive.

`token` is a hash of the view itself without `rev`, so it changes when a stage
changes with time alone (a seat falling quiet) and stays when a commit changes
nothing the board shows. `--since
<token>` prints `{"rev": N, "token": "...", "unchanged": true}` when the board
still has that token.

A reader that follows the board adds `--wait <seconds>`: the command answers as
soon as the token changes, or `unchanged` at the limit. It looks at the state
and Schedule files four times a second and rebuilds the view only after one
changed, or every 30 seconds for a stage that time alone changes. On a copy of
a real store with 123 items a commit was answered within 0.3 seconds, and a
minute without a change took 0.08 seconds of processor time. Repeat the command
to keep following; nothing stays behind when the reader ends.

With `--json`, `--finished-since <unix ms>` adds `finished` to each team's `schedule`: the
items signed off since then, oldest first, as `id`, `title`, `at` and the
`workers` that did them. The open `items` never include them. An archive that
cannot be read gives `finished_error` instead and leaves the open work. Repeat
the same value with `--since`, because the list is part of the token.

## Files

```text
~/.gaebu/state.json            whole state, replaced atomically under state.lock
~/.gaebu/state.prev.json       previous generation
~/.gaebu/state.v1.json         the schema-1 original, kept once by the migration
~/.gaebu/state.v2.json         the schema-2 original, kept once by the migration
~/.gaebu/state.v3.json         the schema-3 original, kept once by the migration
~/.gaebu/state.v4.json         the schema-4 original, kept once by the migration
~/.gaebu/state.v5.json         the schema-5 original, kept once by the migration
~/.gaebu/archive/<team>/duties.jsonl      retired full duty contracts
~/.gaebu/archive/<team>/escalations.jsonl retired closed questions
~/.gaebu/archive/<team>/records.jsonl     retired team records
~/.gaebu/archive/<team>/<stream>.<n>.jsonl subsequent segments (n >= 2)
<project>/schedule.md          canonical operational work and review evidence
<project>/schedule.md.lock     sidecar OS lock, never deleted
~/.gaebu/state.lock            OS lock, never deleted
~/.gaebu/sessions/<id>/events.jsonl    hook events: prompts with their turn ids, excluded prompts, Stop (optional background_work flag), mod heartbeats
~/.gaebu/sessions/<id>/composer.jsonl  composer-attested prompt hashes (Claude mod)
~/.gaebu/sessions/<id>/sighting.json   last seen, last injected card hash, mod and compose heartbeats
~/.gaebu/capture.on                    dev switch: save hook stdin under capture/ unless background tasks are present
```

`GAEBU_HOME` overrides `~/.gaebu`.

## Runtime history

Normal compaction and healing remove unlisted runtime segments while skipping
protected legacy Schedule paths; pending purge removal deletes only listed segments.

`State.archives[team]` contains a `duties`, `escalations` and `records` stream,
each shaped as `{"next":3,"segments":[{"n":2,"bytes":5120,"lo":310,"hi":480}]}`.
Segment 1 uses `<stream>.jsonl`; subsequent segments use `<stream>.<n>.jsonl`.
`next` increases monotonically even when every retained segment expires. Only
duties carry numeric ID suffix bounds, which may overlap and need not follow
retirement order. Adopted legacy segments have no bounds and remain unbounded
when appended to. Runtime compaction
keeps terminal duties for at least 24 hours after `updated_at`, closed
escalations for 24 hours after closure, and records for one hour. Duties
covered by any human hold or referenced by an open escalation remain hot.
Teams and their live organization remain hot until the cancelled-team purge
rule below applies; the allocator and runtime identity are preserved.

A linked duty of an Active team retires only when the caller holds that
team's Schedule observation with matching registration/document/reference ID
and an item ID below `next_item` that is absent from the live item set, including
pruned retired items. This gate does not read the Schedule archive. Other Active
teams' linked duties remain hot. If recovery restores a hot duty after its
tombstone was pruned, the duty guard verifies the committed Schedule archive
and returns the same complete/cancelled refusal as the tombstone.
Terminal linked duties can also retire when their team is cancelled or no longer
has a registration for that Schedule, including after handoff. Retention, holds
and open escalations still apply to that exception.

Automatic compaction runs after a member operation has committed, in a
separate transaction, when at least 64 eligible entities exist across the
collections and teams. A failure prints a warning without failing the member
operation. Explicit compaction also maintains all three streams of the caller's
team without new rows, normalizes expired prefixes, trims unpublished tails,
enforces the limit, and removes unlisted segment files. It reports I/O errors;
a failed expiry unlink or sync is reported as deferred enforcement.
Root directives also run the automatic check after their commit. A purgeable team
or pending purge-file removal triggers that check regardless of the 64-row
threshold. Hooks do not trigger compaction. No path takes a Schedule lock inside
`state.lock`.

Explicit compaction checks the actor on entry for archive maintenance, while
eligibility is rechecked under `state.lock`. A session without an active seat,
including a seat in a cancelled team, runs only rule-based purge and pending
file removal; it does not maintain team archives.

Each team's stream has its own size limit, 64 MiB by default, configured with
`GAEBU_ARCHIVE_LIMIT_MIB` (integer >= 1). Before appending, the last segment must
exist, be long enough and end at a committed newline. Its unpublished tail is
trimmed and synced on every pass, including rollover and idle maintenance.
If that segment already contains at least one eighth of the limit, a new segment
starts at `next`. Appends sync files and directory links before publishing
boundaries and removing hot entries in one state commit; old rows are not reparsed.
The writer deletes oldest segments while their total exceeds the limit or their
count exceeds 16, keeping the newest even if oversized. Every unlink is followed
by a directory sync before its metadata is removed. History deletion is irreversible.

A missing oldest prefix, including the whole list, means expired history. A missing
middle or last segment while older files remain is `store_corrupt`. Writers sync
the directory before normalizing missing prefixes. Failed publication leaves hot
entries authoritative, possibly deleted oldest files and unlisted new files.
The next write tolerates expired prefixes, truncates unpublished tails and reuses
an unpublished number; explicit maintenance removes unlisted files even after repair.
Published segment numbers are never reused within surviving generations.

Results retain the `duties`, `escalations`, `records` archived row counts and add
`expired.<stream> = {segments, bytes}`, `retained_bytes.<stream>`, `limit_bytes`,
and `over_limit = [{team, stream, bytes, limit_bytes}]`. Byte totals aggregate
maintained streams across affected teams; the limit applies to each team's stream.
`expiry_deferred.<stream>` appears only for failed unlink/sync work. A sole oversized
segment remains visible in `over_limit` until a successor append permits its expiry.

`duty show` and MCP `duty_get` return hot contracts directly from the caller's
snapshot with its team authorization check, without acquiring `state.lock`.
Only a hot miss acquires that lock, rereads the current state and caller's team,
and chooses a hot contract restored by repair or searches retained duty segments
newest first. Bounds excluding an ID skip parsing that segment. Every visited
segment is parsed completely and checked against the caller's team. The last
matching row within the newest matching segment wins. Short, malformed or
unterminated committed data is `store_corrupt`; unpublished suffix bytes are ignored.
The adopting team's members may also read predecessor contracts linked to their
registered Schedule ID, from hot state or predecessor archives. Predecessor
archive fallback rechecks authorization under the state lock; a read or validation
failure returns `not_found` with `predecessor archive unavailable`.
Expired or unknown duties return `not_found` with
"duty not found in hot state or retained team archive". A foreign hot duty retains
the existing `no_grant` refusal; foreign archived duties return `not_found`.
Mutating archived duties or escalations retains the archive guidance refusal.
Archive fallback holds the same lock as repair, append and expiry, so stale snapshots
cannot select obsolete boundaries. Hot reads retain observation-time authorization.

The limit bounds retained archive I/O, except a sole oversized segment, deferred
expiry and unpublished files left by failed publication. A full lookup still parses
candidate segments under the state lock; synchronous I/O cannot be interrupted by
the CLI's five-second lock/publication budget. The 10,000-entry
`runtime_compact::archive_large_cost` test reports observed host costs, not a portable
latency bound.

Explicit `gaebu compact --heal` (MCP `compact {"heal": true}`) repairs a
missing-segment hole by permanently deleting every matching older file before the
newest missing listed segment, including unlisted files. It requires the caller
team's commander, rechecked inside the state transaction before any pre-check or
unlink. All three caller-team streams are checked before the first deletion;
invalid metadata, another open error, or a damaged last retained boundary aborts
without deleting anything. Automatic compaction and plain `compact` never heal.

`healed.<stream>` reports listed `segments` and committed `bytes` actually unlinked,
plus `unlisted_files` and their actual `unlisted_bytes`. Successfully normalized
bookkeeping counts each removed entry once: `healed` plus `expired` equals the
entries dropped from the stream. Already-missing segments count as `expired`.
`expired` totals every team the pass maintained while `healed` covers only the
caller's team, so the equality holds per team. A pass also archives other teams'
eligible rows; when another team's archive is damaged that stream is skipped, its
rows stay hot, and the result names it under `skipped` instead of failing.
A partial heal reports actual removals with `heal_deferred.<stream>` and the
observed `hole_remaining.<stream>`, skips that stream's normal pass, preserves its
bookkeeping and eligible hot rows, and archives other streams normally. A failed
observation conservatively reports a remaining hole and defers the pass. A sync
failure after the last unlink may report `hole_remaining: false` while still
skipping the pass. Retry `--heal`, or use plain `compact` once only a prefix is missing.
Errors after deletions include each affected archive's removal count and identify
any incomplete heal, even if a later stream or state publication failed. Removing
unlisted lower files also keeps previous-generation repair consistent with expiry.

Schedule documents use a separate schema 3 segmented head: chain base, expired
rows, monotonic next segment number, allocator maxima, and per-segment byte/row
commitments and item bounds. Tombstones remain only for live dependencies or hot
linked duties and do not pin segments. Missing oldest prefixes mean expired
history; holes remain corruption. Item lookup verifies candidate segments while
full reads verify retained history and duplicate identities. Expired dependencies
without tombstones are refused; retained complete tombstones still satisfy them.
Schema 2 adopts its sidecar as segment 1 in place. Schema 1 rewrites verified
legacy rows before schema 3 publication, with expiry deferred to a later write.
See [Schedule storage](schedules.md) for limits, recovery and move requirements.

Explicit Schedule `--heal` verifies the surviving suffix before deleting older
listed and unlisted segment files below a hole. It normalizes the removed prefix
through the existing schema 3 expiry rules. Listed committed rows/bytes and actual
unlisted file bytes are reported separately; a partial heal publishes no document
change and retires no waiting items. A retained complete tombstone still satisfies
its dependants after its detail is healed away. Automatic sweeps never heal. See
[hole recovery](schedules.md#healing-an-archive-hole) for authorization and reports.

## Cancelled-team purge

A cancelled team expires 30 days after `cancelled_at`. Teams that have not expired
are keepers; every predecessor listed by a keeper's Schedule registration is
protected. Compaction purges expired, unprotected teams in one state transaction,
including their bus, members, grants, duties, leases, escalations, records, root
action keys, registration and notices addressed to removed members. Predecessors
are cumulative, so protection is transitive; expired cycles alone do not protect
each other. Missing team IDs are pruned from remaining predecessor sets.

Purge excludes these teams from archive batches and moves their committed
`TeamArchives` bookkeeping to `State.purge_pending[team]`. After publication,
removal unlinks only listed runtime segments, syncs the team directory, removes
it non-recursively if empty, and syncs `archive/` before dropping the pending entry.
Unlink or sync failures retain that entry and appear in
`purge_deferred: [{team, reason}]`; the next compaction retries it. Successful
state purges appear in `purged: [{team, name}]`. Publication failure before purge
commits deletes no files.

`State.home_schedules` freezes canonical registered paths under the runtime home
at migration. All runtime archive mutations protect these legacy Schedule paths:
deletion skips them, and append, truncate or creation conflicts before changing
them. New `init`, `attach`, `move` and path adoption refuse destinations inside
the canonical runtime home before creating files. Purge never removes unlisted
files, including Schedule documents, sidecars, other programs' files and failed
publication leftovers. Normal explicit maintenance and heal still remove their
usual unlisted runtime segments while respecting `home_schedules`.

Purge raises `root_evidence_floor` to the greatest cancellation time it removes.
Every root directive, and the evidence given to `schedule adopt`, must be strictly newer than that floor; old
appointments cannot replay after their idempotency keys disappear. A refused
old instruction must be restated by the human.

Session logs are retained to preserve evidence sequences, locks and fail-closed
markers. Project Schedule files remain and can be continued with evidence-backed
path adoption. `state.prev.json` may retain purged rows until a later commit, and
versioned migration backups are never rewritten. Repair may restore an expired
team whose files have gone; the next pass purges it again. If adoption protects
it in that window, unavailable predecessor history returns `not_found`.

## Schema 6 migration

The first write or repair of schema 1/2/3/4/5 backs up the exact original bytes to
`state.v1.json`, `state.v2.json`, `state.v3.json`, `state.v4.json` or `state.v5.json`
without replacing a previous backup. Migration publishes schema 6 to
`state.prev.json` and then `state.json` before running the requested operation.
A crash repeats the migration safely; older binaries cannot fall back to an
older generation and ignore Schedule guards.

Schema 1 still receives evidence strength, notice deduplication and escalation
normalization. Legacy schemas gain default Schedule/archive fields and a stable
runtime origin if absent. Older closed escalations default `closed_at` to null.
The requesting operation runs only after migration commits. Older binaries
refuse schema 6 rather than dropping handoff and purge protections on their next
write.
Schema 4's nonzero stream length becomes segment 1 with that committed byte count
and `next: 2`, without lookup bounds; zero becomes an empty list with `next: 1`.
Archive files are adopted in place without rewriting, renaming or copying.

Registrations default `offer` to null and `predecessors` to an empty set.
`root_evidence_floor` defaults to 0 and `purge_pending` to an empty map.
`home_schedules` contains every legacy registration under the canonical runtime
home, including relative and symlinked home spellings; that set is never pruned.
Schedule documents retain schema 3.

The schema probe precedes full decoding. Future schemas return
`store_unsupported` and never fall back or get overwritten by repair. Install the
new binary and restart resident MCP processes before coordinated work resumes.

Diagnostic `Store::read` retains its previous-generation recovery behavior.
Current-state absence proofs use `read_current` and never use recovery data.
CLI/MCP/hook views use `read_view`: a genuinely fresh store is empty, while a
corrupt or missing current generation in an existing runtime is unavailable, so
the UI can retain a visibly stale observation instead of displaying healthy old
counts. `gaebu repair` remains the explicit recovery path.

## Rejected concepts

| Concept | Why not |
| --- | --- |
| A hold an agent sets or lifts | A stop is the person's: holds come and go only through root directives that quote the person's current prompt or their [words from Discord](threat-model.md#words-from-discord). A commander that wants work stopped cancels or amends it. |
| `DutyStatus::Held` | A status would lose what the duty was doing; a separate `hold` field returns it to its own status when lifted. |
| Lifting a hold on a question, a new clue or automated feedback | None of these is the person deciding to resume. |
| An unverified `source` | A quote that matches no prompt recorded in the issuer's own session is refused, not stored as provenance. |
| Notices for progress | Accepting, unblocking and other changes nobody must act on wait for the next card; interrupting for them spends attention for nothing. |
| Root directives over MCP | Holds, appointments and dismissals stay in the command line, where the person sees the command and the words it quotes. `schedule_adopt` with `path` is the one tool that takes quoted words; it checks them the same way. |
| Blocking inferred directives | "가절월 줄게" is a valid way to appoint; `strength` records how direct the words were instead of refusing them. |
| A countdown on the card | It would change the card hash every minute and re-inject it. |
