# Architecture

Gaebu is one Rust crate: a command line, a hook and an MCP server over the same
rules, plus a Claude Code mod in `mod/` that calls the command line. This page
says what each part owns and which way dependencies point. What is stored is in
[docs/model.md](docs/model.md), what the checks do and do not protect against is
in [docs/threat-model.md](docs/threat-model.md), and the rules for a change are
in [CONVENTIONS.md](CONVENTIONS.md).

## Layers

A module may use its own layer and the ones below it, and no two modules may
depend on each other in a circle. `tests/architecture.rs` reads this table and
fails on an upward path, a circle or a module missing here.

| Layer | Holds | Modules |
| --- | --- | --- |
| 1 | Values and errors, without I/O | `error`, `model`, `scope`, `titles` |
| 2 | Rules over a `State` in memory | `authz`, `stage`, `ops` |
| 3 | Files, processes and their formats | `store`, `archive`, `pager`, `discord`, `evidence` |
| 4 | Whole operations: lock, check, commit, deliver | `identity`, `outbox`, `command`, `compact`, `purge`, `schedule`, `stalled` |
| 5 | What a person or an agent reads | `card`, `board`, `schedule_view` |
| 6 | Hosts and their formats | `cli`, `mcp`, `hook` |

The cut follows what each part may touch. Rules take a `State` and return a
change, so they are tested without files. Judgement returns a type, such as
`Stage` or `schedule::ItemState`, and the views turn it into words, so
`stalled` does not parse what `schedule_view` prints.

`store` calls two rules of layer 2 itself, `expire_leases` before a change and
`settle_escalations` after it, so no command can commit without them. Only
`gaebu repair` writes past them: it puts the previous generation back as it was.

## Who owns what

| Owner | State or invariant |
| --- | --- |
| `store` | `state.json`, its previous generation, the locks, schema migration and the session logs. Every change goes through `Store::transact`; `Store::repair` only restores the previous generation. |
| `schedule` | The project's Schedule document, its lock and its archive. `schedule::transaction` wraps `transact` for a member's change, so a duty linked to an item cannot leave the item's contract. |
| `ops` | What a command does to teams, seats, duties, leases, escalations and holds, one module per concept under `src/ops/`. Elsewhere, `schedule` closes duties with their holds and leases when it hands a document over, and `compact` and `purge` remove what has ended. |
| `authz` | Who may act, what a grant covers and which seat a session or an alias means. |
| `stage` | Where a duty stands. `schedule::ItemStage` is the same for an item. |
| `evidence` | Whether quoted words are the human's current ones. `Directive` checks them when read and again under the lock. `Away` says which words from Discord a directive takes. |
| `command` | The steps around a change: observe who is gone, commit, deliver notices. |
| `outbox` | Delivery of notices left in the state, at least once. After 10 failed attempts a notice becomes a note in the team record. |
| `archive` | The segment files both histories use. `compact` decides what leaves the state, `schedule::archive` what leaves a Schedule. |

## Boundaries

| Boundary | Where input is parsed | How to cross it |
| --- | --- | --- |
| Command arguments | clap types in `src/cli.rs` and `src/cli/schedule.rs` | Build the typed request and call `command::member`, `command::root` or `command::change`. |
| MCP arguments | The schema check in `src/mcp.rs`, then serde types for briefs, units and Schedule commands | The same functions. Root directives stay off MCP. `schedule_adopt` with `path` is the exception: it takes the human's words and checks them the same way. |
| Hook input | `src/hook.rs`, which must never fail the host | Record the event, confirm a pending seat, print a card. No other change. |
| Who is calling | `identity`, from the host or pager | `Caller::may_mutate` refuses an identity taken from a flag or the environment. |
| `state.json` and the Schedule document | `store` and `schedule::read_document`, by schema version | A newer schema is refused and never overwritten. |
| Other sessions | `pager`, by running its command line | The `Pager` trait, so tests use a fake. Nothing reads pager's files. |
| The human's answers on Discord | `discord`, from the mail in `pager export` that meolli wrote | `Directive::read_away`, which looks there only when the current turn holds no such words. |

A change to both a Schedule and the state takes the Schedule's lock first and
`state.lock` second, never the other way round.

## How to extend it

| To add | Do this | Example |
| --- | --- | --- |
| A member's command | A function in the `src/ops/` module of its concept taking `&mut State` and an `Actor`; then a clap variant calling `member_op`, and an MCP tool if an agent needs it | `lease_renew` |
| A root directive | A `root_*` function taking `&Evidence`, recorded with `root_done`; a CLI variant calling `root_op`, or `directed` with `Directive::read_away` when the human may also give it on Discord; no MCP tool | `root_rebind` |
| A Schedule command | A request type in `src/schedule/request.rs` and a function taking it; the CLI builds the type and MCP decodes it | `retire_attempt` |
| A field on a card or the board | The view type in `card` or `board`, `docs/model.md`, and the parser in `mod/hooks/contracts.ts` if the panel reads it | `DutyView::hold` |
| A stored field | `model` with a serde default when older states lack it; a schema bump and a migration in `store` when an older binary would lose it | `Duty::wait` |

## Decisions

- **Renew and release leases by id.** Cards and the board show the id first.
  A key can name several shared leases or a later lease on the same path.
- **The human's answer is quoted, never typed.** The asker records it with
  evidence from the current turn, as a root directive does, and the quote must
  be the whole prompt: a fragment can say the opposite. A free-text answer to a
  question for the human is refused.
- **On Discord the human can stop, resume and answer, and nothing else.** A stop
  takes any words of theirs, because it must not wait. A release starts work, so
  it takes only their yes to a card that shows the command and the hold, and
  only until they write something else. Handing out or taking back command
  stays at the terminal: whoever holds the Discord account could give those
  words too.
- **One crate.** The layers are held by a test, not by crates. Splitting would
  add manifests and a public API to maintain for a binary nobody links.
- **One JSON state under one lock, no daemon.** Commands are short and rare, and
  a file can be read and repaired by hand.
- **The state and the Schedule are separate files.** The document belongs to the
  project and survives the team; runtime progress is joined to it by token and
  never written into it.
- **`archive` and `schedule::archive` stay two modules.** They share the segment
  files and differ in what they may delete and how they find a hole.
- **Dependencies are pure Rust.** The development host links with a linker that
  builds no C code and no raw-dylib import libraries.
- **`syn` is a development dependency.** The layer test needs the paths the
  compiler sees; a text search missed grouped imports and `super`.

## Debt

No layer violation is left. What still departs from the conventions:

- Production code calls `unwrap` 37 times, mostly on a lookup checked just
  before (measured with `cargo clippy --lib --bins -- -W clippy::unwrap_used`
  on 2026-12-24).
- MCP's duty, lease and escalation tools read their checked arguments by field
  name instead of decoding them into a type.
- Words that name a member by title are not compared with when the seat got
  that title.

## Open decisions

Each entry waits for the maintainer. Once decided it moves to
[Decisions](#decisions), or to the check that carries it, and leaves this list.

| Decision | Evidence | Proposal |
| --- | --- | --- |
| Help a member find a grantor | A missing verb refusal names the verb and requested scope. `me` omits grants | Name the nearest superior able to delegate it and show own grants in `me` |
| Descriptions and examples in `--help` | 28 subcommands have no description | Describe every subcommand, then deny a missing one in a test |
| Which commands MCP offers | A member blocks, waits, amends, cancels, renews a lease, changes seats and units other than `bu form`, and grants or revokes only from the command line | Add blocking, waiting and renewing first; keep root directives out, and decide whether `schedule_adopt` with `path` should leave |
| Hide cancelled teams | The board lists them until they are purged | Hide them by default, with a flag to show them |
| Tell workers when an item is held | A Schedule item's hold sends no notice, while a duty's does | Notify the item's live assignees |
| Run the mod's tests in CI | `claude plugin test mod` needs the `claude` command, which the runners lack | Keep it in the local full tier until it is known to run without an account |
| Replace `unwrap` on checked lookups | The count above | Return the looked-up value from the check, module by module, then deny `unwrap_used` |
