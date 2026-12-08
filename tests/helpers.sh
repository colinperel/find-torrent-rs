# Shared helpers for the behavior tests. Plain bash on macOS and Linux.
# shellcheck shell=bash

# Canonicalize so the suite and the build probes test the same checkout.
TESTS_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)" || exit 1
REPO_ROOT="$(cd "${TESTS_DIR}/.." && pwd -P)" || exit 1
export TESTS_DIR REPO_ROOT

PASS=0
FAIL=0

assert() {
  local name="$1"
  shift
  if "$@" >/dev/null 2>&1; then
    printf 'PASS %s\n' "${name}"
    ((++PASS))
  else
    printf 'FAIL %s\n' "${name}"
    ((++FAIL))
  fi
}

summary() {
  local expected="$1" total=$((PASS + FAIL))
  printf '\n%s: %d passed, %d failed\n' "$(basename "$0")" "${PASS}" "${FAIL}"
  printf 'CHECKS %s %d\n' "$(basename "$0")" "${total}"
  if ((total != expected)); then
    printf 'Expected %d checks, ran %d\n' "${expected}" "${total}" >&2
    return 1
  fi
  ((FAIL == 0))
}
