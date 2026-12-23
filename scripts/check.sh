#!/usr/bin/env bash
# The one gate. The pre-push hook runs --fast. CI runs everything but the mod
# step. Run all of it before a release.
#
#   scripts/check.sh --fast        what a push needs
#   scripts/check.sh               everything
#   scripts/check.sh --skip mod    everything but the named step
#
# Every step runs even after one fails, and the summary says how to fix each.
set -uo pipefail
cd "$(dirname "$0")/.." || exit 2

fast=false
skip=" "
while [ $# -gt 0 ]; do
  case "$1" in
    --fast) fast=true ;;
    --skip)
      shift
      if ! grep -q "^ *step ${1:?--skip needs a step name} " scripts/check.sh; then
        echo "check.sh: no step is named $1" >&2
        exit 2
      fi
      skip="$skip$1 "
      ;;
    *) echo "usage: scripts/check.sh [--fast] [--skip <step>]" >&2; exit 2 ;;
  esac
  shift
done

failed=()
skipped=()
# step <name> <how to fix it> <command...>
step() {
  local name=$1 hint=$2
  shift 2
  if [[ "$skip" == *" $name "* ]]; then
    skipped+=("$name")
    return
  fi
  echo "== $name"
  "$@" || failed+=("$name: $hint")
}

step fmt "run cargo fmt" cargo fmt --check
step clippy "fix the warning, or #[expect] it with a reason" \
  cargo clippy --all-targets --locked -- -D warnings
step layers "depend downward only; see ARCHITECTURE.md" \
  cargo test --quiet --locked --test architecture
step conventions "tag the rule, or give the reason instead of citing a plan" \
  cargo test --quiet --locked --test conventions
step deny "see the reason in deny.toml; install with: cargo install --locked cargo-deny" \
  cargo deny --all-features check bans licenses sources
if ! $fast; then
  step test "run cargo test <name>" cargo test --quiet --locked
  step mod "run claude plugin test mod; it needs the claude command" claude plugin test mod
  step advisories "run cargo update, or replace the crate" cargo deny check advisories
  step release "run cargo build --release" cargo build --release --locked
fi

[ ${#skipped[@]} -eq 0 ] || echo "SKIPPED: ${skipped[*]}"
if [ ${#failed[@]} -gt 0 ]; then
  echo "FAILED:"
  printf '  %s\n' "${failed[@]}"
  exit 1
fi
echo "OK"
