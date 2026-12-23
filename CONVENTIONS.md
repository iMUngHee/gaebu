# Conventions

How a change to Gaebu is judged. [ARCHITECTURE.md](ARCHITECTURE.md) owns the
structure; this page owns the rules.

Authority, highest first: a decision written down here or in ARCHITECTURE.md with
its reason, the guides below, then the defaults of rustfmt and clippy. Existing
code is evidence, not precedent.

| Guide | Used for | Left out |
| --- | --- | --- |
| [Pragmatic Rust Guidelines](https://microsoft.github.io/rust-guidelines/guidelines/checklist/) (`M-…`) | Types, panics, lints, tests | Library, FFI and telemetry sections: this is one binary |
| [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/checklist.html) (`C-…`) | Types and validation | Published-API items: nobody links this crate |
| [Command Line Interface Guidelines](https://clig.dev/) | Output, errors, help | Color and interactivity: the readers are agents and hooks |

Every rule ends with the check that enforces it, a step of `scripts/check.sh`, or
with what a reviewer has to judge. `tests/conventions.rs` rejects a rule without
one.

## Structure

- A module uses its own layer and the ones below it, so a rule cannot depend on what displays it. The layers are in [ARCHITECTURE.md](ARCHITECTURE.md#layers). [check: layers]
- State changes only inside `Store::transact`; `repair` alone restores a whole generation. A second writer would skip the lock, the lease expiry and the settling of escalations. [unchecked: review looks for code that writes below `Store::home`]
- An operation is written once and called from both the command line and MCP through `command`. Two copies drift: one resolved an assignee by title and the other did not. [unchecked: review compares the callers of a new operation]
- Root directives take verified `Evidence` and stay off MCP, except `schedule_adopt` with `path`. A new tool that takes the human's words needs a decision in ARCHITECTURE.md. [check: test]
- Add a function, type or module when it owns a decision or has a second caller, and not to forward a call. Deleting it must push work onto its callers. [unchecked: review tries the deletion]

## Meaning

- Decode input at its boundary into a type that holds only valid shapes, and pass that inward (M-STRONG-TYPES, C-CUSTOM-TYPE, C-VALIDATE). A map read by field name, or a flag beside an option, moves the mistake to run time. [unchecked: review reads the signatures a boundary calls]
- A command that changed nothing it was asked to change must not report success. A repeat of the same request may. [unchecked: review tries the operation on ended, held and missing targets]
- A refusal carries a `Reason` a program can match and a sentence naming what was refused and what to do next. [unchecked: review reads the message without the code]
- Words said earlier never undo words said later. Compare evidence before a root directive replaces or lifts anything. [unchecked: review retries the directive after its opposite]
- A stored field an older binary would drop needs a schema bump and a migration that keeps the original file. [unchecked: review compares the field with what the last release reads and writes]

## Implementation

- Product code has no `unsafe` (M-UNSAFE). [check: clippy]
- Panic only on a bug, never on input, files or another process (M-PANIC-ON-BUG). [unchecked: incomplete — return checked lookups instead of unwrapping them, then deny `clippy::unwrap_used`]
- Silence a lint with `#[expect]` and a reason, so the exception fails once it is not needed (M-LINT-OVERRIDE-EXPECT). [check: clippy, conventions]
- Only the command line prints to stdout. The hook and MCP write to the stream they are given, because a stray line breaks their protocol. [check: clippy]
- Dependencies are pure Rust under a permissive license, one version each, for the reasons in `deny.toml`. [check: deny]
- No dependency has a known vulnerability or was withdrawn. [check: advisories]
- Claim an effect on speed only with a measurement of the same work before and after. [unchecked: review asks for both numbers]

## Tests

- A fix starts with a test that fails for the reported reason. [unchecked: review reverts the fix and runs the test]
- Test through the public operation and assert what a caller can observe (M-INTEGRATION-TESTS, M-TAUTOLOGICAL-TESTS). [unchecked: review asks whether a correct rewrite would break the test]
- Tests use a scratch `GAEBU_HOME` and a fake pager, never the real ones. [unchecked: review reads the fixture of a new test file]

## Text

- rustfmt decides the layout. [check: fmt]
- A comment gives a reason, constraint or trade-off the code cannot show. It does not tell the history of the change. [unchecked: review reads the comment without the diff]
- A comment does not cite a plan by path or by a decision, phase or milestone number; those are not in this repository. [check: conventions]
- A change to a command, a refusal, a card, the state or the panel updates the page in `docs/` that describes it. [unchecked: review searches `docs/` for the changed name]
- The version, the newest changelog entry and the mod's manifest agree. [check: test]
- A changelog entry says what changed for someone running Gaebu and how to upgrade. [unchecked: review compares the entry with the commits]

## Corrections

What to do when a change was corrected for a mistake:

- Remove the mistake at the first level that holds: structure or a type, then a lint or check whose message names the fix, then a test, and a rule here last. Show a new check failing on the real mistake and passing the closest valid change. [unchecked: review asks for both runs]
- Follow the rules in new code even where old code does not. ARCHITECTURE.md lists the known [debt](ARCHITECTURE.md#debt); lower it when you change the code around it. [unchecked: review compares the debt list with the diff]
- Record a correction no check catches as an issue labeled `lesson`: what went wrong, why, the evidence and what would catch it. On its second occurrence add the check or rule and close the issue in the same change. [unchecked: review searches the `lesson` issues for the same mistake]
- Remove a rule, check or page once its mistake is impossible or its code is gone. [unchecked: review asks what each touched rule still prevents]
