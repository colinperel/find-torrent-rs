#!/usr/bin/env bash
# trova, exercised as a black box against a FAKE Prowlarr.
#
# The script is tested end-to-end over real HTTP rather than by importing its
# functions: the parts that break in practice are the request shape, the JSON
# field names Prowlarr actually returns, and the grab handshake — none of which
# a unit test of a pure function would catch. A stdlib http.server stands in for
# Prowlarr and records every request it receives, so the assertions can check
# what the script SENT, not merely what it printed.
#
# All requests use synthetic keys and loopback fixtures, never live services.
set -uo pipefail

# Restart with an allowlisted environment so inherited proxies, forwards,
# app settings, Python startup hooks and shell startup files cannot leak in.
# Preserve the installed toolchain/cache paths only for offline Cargo probes.
if [[ $# -eq 0 ]]; then
  exec env -i PATH="${PATH}" LC_ALL=C.UTF-8 \
    bash --noprofile --norc "${BASH_SOURCE[0]}" --isolated \
    "${TROVA_BIN:-}" "${CARGO_HOME:-${HOME:-/nonexistent}/.cargo}" \
    "${RUSTUP_HOME:-${HOME:-/nonexistent}/.rustup}"
fi
if [[ $# -ne 4 || $1 != --isolated ]]; then
  printf 'Run with bash tests/cli_blackbox.sh; override via TROVA_BIN.\n' >&2
  exit 1
fi

# shellcheck source=tests/helpers.sh
source "$(dirname "${BASH_SOURCE[0]}")/helpers.sh"
for dependency in python3 cargo curl; do
  command -v "${dependency}" >/dev/null || { printf 'Missing %s\n' "${dependency}" >&2; exit 1; }
done

# A shell-safe temporary path is needed by the oracle's nested bash -c checks.
# Do not let inherited TMPDIR affect those commands or point at a real library.
umask 077
WORK=""
stop_fake() {
  if [[ -n ${FAKE_PID:-} ]]; then
    kill "${FAKE_PID}" 2>/dev/null || true
    wait "${FAKE_PID}" 2>/dev/null || true
    FAKE_PID=""
  fi
}
cleanup() {
  stop_fake
  if [[ -n ${WORK} ]]; then rm -rf "${WORK}"; fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
WORK="$(mktemp -d /tmp/trova.XXXXXXXX)" || exit 1

# Native dependencies can embed the target-dir spelling in the binary.
# Keep that spelling for Cargo's layout, but follow executable symlinks and
# fall back to the resolved path if a directory alias hides the layout.
SCRIPT="$(python3 - "${2:-${REPO_ROOT}/target/debug/trova}" <<'PY'
import sys
from pathlib import Path

supplied = Path(sys.argv[1]).absolute()
resolved = supplied.resolve()
print(resolved if supplied.is_symlink() or supplied.parts[-2:] != resolved.parts[-2:] else supplied)
PY
)" || exit 1
if [[ ! -f ${SCRIPT} || ! -x ${SCRIPT} ]]; then
  printf 'Not an executable trova binary: %s\n' "${SCRIPT}" >&2
  exit 1
fi

# Separate application state from the caller. Only Cargo subprocesses see
# the toolchain/cache paths. Keep the original cache path: rustc can embed
# dependency source paths in the binary, so relocating it changes the bytes.
export HOME="${WORK}/home" XDG_CONFIG_HOME="${WORK}/xdg" XDG_STATE_HOME="${WORK}/state"
export XDG_DATA_HOME="${WORK}/data" XDG_CACHE_HOME="${WORK}/cache" TMPDIR="${WORK}/tmp"
export TROVA_MOVIES_DIR="${WORK}/hermetic-library" TROVA_TV_DIR="${WORK}/hermetic-tv"
mkdir -p "${HOME}" "${XDG_CONFIG_HOME}" "${XDG_STATE_HOME}" "${XDG_DATA_HOME}" \
  "${XDG_CACHE_HOME}" "${TMPDIR}" "${TROVA_MOVIES_DIR}" "${TROVA_TV_DIR}" || exit 1
CARGO_CACHE="$(python3 -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).absolute())' "$3")" || exit 1
RUST_TOOLCHAINS="$(python3 -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).absolute())' "$4")" || exit 1
REQLOG="${WORK}/requests.log"
: > "${REQLOG}"

# ── The fake Prowlarr and TVmaze ─────────────────────────────────────────
# start_fake [fail_mode] — bring the fake up and do NOT return until it is
# actually answering requests.
# Wait for the port, then probe the endpoint. A port file alone does not prove
# readiness; fixture startup failure must not look like an application bug.
start_fake() {
  # Truncate the port file HERE, in the parent, before spawning. `>` on a
  # backgrounded command is performed by the ASYNCHRONOUS CHILD, so the parent
  # resumes immediately while the file still holds the PREVIOUS server's port.
  # The wait loop below would then see a non-empty file on its first iteration,
  # lock PORT to a server that stop_fake has already killed, and either burn the
  # full deadline or probe an unrelated process that owns the stale port.
  : > "${WORK}/port"
  REQLOG="${REQLOG}" FAKE_GRAB_FAIL="${1:-}" python3 \
    "${TESTS_DIR}/support/cli_prowlarr.py" > "${WORK}/port" 2> "${WORK}/server.err" &
  FAKE_PID=$!

  # ELAPSED-TIME deadlines, not iteration counts. An iteration count is only a
  # time bound when each attempt fails instantly: connection-refused returns in
  # ~0ms, but a socket that ACCEPTS and then never answers costs the full
  # `curl -m 2` every time, so "200 tries" is ~20s in one case and ~7 minutes in
  # the other — and the hanging case is exactly what this check exists to
  # contain. SECONDS is a bash builtin and works on macOS bash 3.2.
  local deadline=20

  PORT=""
  SECONDS=0
  while ((SECONDS < deadline)); do
    if [[ -s "${WORK}/port" ]]; then
      PORT="$(tr -d '[:space:]' < "${WORK}/port")"
      [[ -n "${PORT}" ]] && break
    fi
    kill -0 "${FAKE_PID}" 2>/dev/null || { echo "fake prowlarr died during startup" >&2; exit 1; }
    sleep 0.1
  done
  [[ -n "${PORT}" ]] || {
    echo "fake prowlarr never reported a port within ${deadline}s" >&2; exit 1; }

  # Listening is not the same as serving: the socket is bound before
  # serve_forever() runs. Probe the real endpoint until it responds.
  SECONDS=0
  while ((SECONDS < deadline)); do
    # -fs, not -fsS: this loop expects to fail while the server warms up, and
    # --show-error would print one connection error per attempt before the
    # single useful message below.
    if curl -q --noproxy '*' -fs -m 2 -o /dev/null "http://127.0.0.1:${PORT}/api/v1/search?query=probe"; then
      # Even a misconfigured invocation can only reach the fake services.
      export PROWLARR_URL="http://127.0.0.1:${PORT}"
      export TROVA_TVMAZE_URL="${PROWLARR_URL}/tvmaze"
      # Clear the log after readiness: the probe is a real request and would
      # otherwise be the first entry in a log the assertions treat as pristine.
      : > "${REQLOG}"
      return 0
    fi
    sleep 0.1
  done
  echo "fake prowlarr bound port ${PORT} but never served a request within ${deadline}s" >&2
  exit 1
}

run_ft() {
  PROWLARR_URL="http://127.0.0.1:${PORT}${TEST_SERVER_BASE:-}" PROWLARR_API_KEY="testkey123" \
    TROVA_TVMAZE_URL="http://127.0.0.1:${PORT}/tvmaze" \
    "${SCRIPT}" "$@" > "${WORK}/out" 2> "${WORK}/err"
}

# Pin package identity and compare the supplied binary byte-for-byte with
# Cargo's artifact for this checkout. A stale binary or a same-version binary
# from another project must not validate against this project's Rust tests.
run_cargo() (
  local command="$1"
  shift
  cd "${REPO_ROOT}" || exit 1
  CARGO_HOME="${CARGO_CACHE}" RUSTUP_HOME="${RUST_TOOLCHAINS}" \
    cargo "${command}" --offline --locked --manifest-path "${REPO_ROOT}/Cargo.toml" "$@"
)
run_cargo metadata --no-deps --format-version=1 > "${WORK}/metadata" || exit 1
PACKAGE_INFO="$(python3 - "${WORK}/metadata" "${REPO_ROOT}" <<'PY'
import json
import sys
from pathlib import Path

metadata = json.loads(Path(sys.argv[1]).read_text())
root = Path(sys.argv[2])
(package,) = [p for p in metadata["packages"]
              if Path(p["manifest_path"]) == root / "Cargo.toml" and p["name"] == "trova"]
assert Path(metadata["workspace_root"]) == root
assert any(t["kind"] == ["lib"] and Path(t["src_path"]) == root / "src/lib.rs" for t in package["targets"])
print(package["version"])
print(package["id"])
PY
)" || exit 1
EXPECTED_VERSION="${PACKAGE_INFO%%$'\n'*}"
PACKAGE_ID="${PACKAGE_INFO#*$'\n'}"

verify_cargo_origin() {
  local profile directory artifact artifact_root="${REPO_ROOT}/target"
  local profiles=(dev release)
  # Cargo's conventional layout and dep-info identify a separate --target-dir,
  # as distinct from a standalone copy placed in a similarly named directory.
  if [[ -f ${SCRIPT}.d ]]; then
    case ${SCRIPT} in
      */debug/trova) artifact_root="${SCRIPT%/debug/trova}" ;;
      */release/trova) artifact_root="${SCRIPT%/release/trova}"; profiles=(release dev) ;;
    esac
  fi
  # Preserve the supplied bytes before Cargo potentially replaces a stale
  # artifact at the same path. Copies and different target dirs are allowed.
  cp "${SCRIPT}" "${WORK}/selected-bin" || return 1
  for profile in "${profiles[@]}"; do
    directory="${profile}"
    if [[ ${profile} == dev ]]; then directory=debug; fi
    [[ -x ${artifact_root}/${directory}/trova ]] || continue
    run_cargo build --package trova --bin trova --profile "${profile}" \
      --target-dir "${artifact_root}" --message-format=json > "${WORK}/artifacts" || continue
    artifact="$(python3 - "${WORK}/artifacts" "${PACKAGE_ID}" "${REPO_ROOT}/src/main.rs" <<'PY'
import json
import sys
from pathlib import Path

records = map(json.loads, Path(sys.argv[1]).read_text().splitlines())
(executable,) = [r["executable"] for r in records if r["reason"] == "compiler-artifact"
                  and r["package_id"] == sys.argv[2] and r["target"]["src_path"] == sys.argv[3]
                  and r["target"]["kind"] == ["bin"] and not r["profile"]["test"] and r.get("executable")]
print(executable)
PY
)" || continue
    if cmp -s "${WORK}/selected-bin" "${artifact}"; then return 0; fi
  done
  return 1
}

run_cargo_test() {
  local target="$1" name="$2"
  run_cargo test --package trova --color never "${target}" "${name}" -- --exact \
    > "${WORK}/cargo-test" 2>&1 &&
    grep -Fxq "test ${name} ... ok" "${WORK}/cargo-test" &&
    grep -Eq '^test result: ok\. 1 passed; 0 failed; 0 ignored; 0 measured; [0-9]+ filtered out;' "${WORK}/cargo-test"
}

assert "the probes and selected binary come from this checkout's locked Cargo package" verify_cargo_origin
if ((FAIL)); then
  printf 'Build this checkout with cargo build --locked (add --release for a release binary).\n' >&2
  exit 1
fi

start_fake

# Regressions: a better-ranked broken duplicate must not hide a usable grab.
run_ft usable-duplicate --sort seeders --json </dev/null
assert "dedupe: keep usable alternatives without changing distinct-release order" \
  python3 -c 'import json,sys; rows=json.load(open(sys.argv[1])); assert [(r["title"],r["canGrab"]) for r in rows] == [("Distinct",True),("Usable",True)]' "${WORK}/out"
: > "${REQLOG}"
run_ft usable-duplicate --sort seeders --grab all --yes </dev/null; rc=$?
assert "dedupe: both distinct releases can still be handed to Prowlarr" \
  bash -c "[[ ${rc} -eq 0 && \$(grep -c '^POSTVAL' '${REQLOG}') -eq 2 ]]"

# Upstream details may carry tracker credentials unrelated to our API key.
for mode in http json redirect; do
  run_ft "private-error-${mode}" --list-only </dev/null; rc=$?
  assert "privacy: ${mode} diagnostics omit upstream secrets" \
    bash -c "[[ ${rc} -eq 1 ]] && grep -q 'Prowlarr' '${WORK}/err' \
      && ! grep -Eq 'FAKE_|tracker.invalid' '${WORK}/out' '${WORK}/err' \
      && ! grep -q 'BADPATH' '${REQLOG}'"
done
: > "${REQLOG}"

# ── Listing, filtering, dedupe ───────────────────────────────────────────
run_ft "movie" --show 10 </dev/null; rc=$?
assert "search: exits 0 with results" bash -c "[[ ${rc} -eq 0 ]]"
assert "search: lists the top release" grep -q "Movie.2012.1080p.GOOD" "${WORK}/out"
assert "search: drops the release below --min-seeders" \
  bash -c "! grep -q 'LOWSEED' '${WORK}/out'"
assert "dedupe: the same infoHash from a second indexer is not listed twice" \
  bash -c "[[ \$(grep -c 'urn:btih:AAAA\|1080p.DUPE' '${WORK}/out') -eq 0 ]]"
assert "search: sends the API key as X-Api-Key" grep -q "^GET	testkey123" "${REQLOG}"

# Pin the endpoint and the query parameters, not merely "a GET happened". The
# fake 404s any other path, so a renamed endpoint fails loudly — but the params
# still need asserting or dropping `type=` would go unnoticed.
assert "search: sends EXACTLY the indexerIds/query/type/limit parameters" \
  bash -c "grep -q '^GETKEYS	testkey123	indexerIds,limit,query,type$' '${REQLOG}'"
# Exact canonical parameters distinguish query=movie from query=movie-wrong
# and check limit. --show 10 does not change --limit, whose default is 400.
assert "search: sends EXACTLY indexerIds=1&limit=400&query=movie&type=search" \
  bash -c "grep -q '^GETQS	testkey123	indexerIds=1&limit=400&query=movie&type=search$' '${REQLOG}'"
assert "search: never hits an unexpected path" \
  bash -c "! grep -q 'BADPATH' '${REQLOG}'"

# Assert what SURVIVES as well as what is dropped: a filter that removed
# everything, or a crash, would otherwise pass a bare "HUGE is absent" check.
run_ft "movie" --max-size 10 --show 10 </dev/null; rc=$?
assert "--max-size exits 0" bash -c "[[ ${rc} -eq 0 ]]"
assert "--max-size drops the oversized release" bash -c "! grep -q 'HUGE' '${WORK}/out'"
assert "--max-size keeps the releases under the limit" \
  bash -c "grep -q 'GOOD' '${WORK}/out' && grep -q 'SECOND' '${WORK}/out'"
assert "--max-size treats Prowlarr's size 0 as unknown and excludes it" \
  bash -c "! grep -q 'XYZEND' '${WORK}/out'"

# The client's job is to resolve the name to an id and ASK Prowlarr to restrict;
# Prowlarr does the filtering. Asserting on the displayed rows would really be
# asserting that our fake honours indexerIds, which tests the fixture. Pin the
# request instead — and that a bogus name fails loudly rather than silently
# returning everything.
: > "${REQLOG}"
run_ft "movie" --indexer YTS --show 10 </dev/null; rc=$?
assert "--indexer exits 0 for a name that resolves" bash -c "[[ ${rc} -eq 0 ]]"
assert "--indexer resolves the name against /api/v1/indexer" \
  bash -c "grep -q 'GETINDEXERS' '${REQLOG}'"
assert "--indexer asks Prowlarr to restrict to that indexer's id" \
  bash -c "grep '^GET	' '${REQLOG}' | grep -q 'indexerIds=2'"
assert "--indexer does not restrict to some other indexer's id" \
  bash -c "! grep '^GET	' '${REQLOG}' | grep -q 'indexerIds=1'"

run_ft "movie" --indexer ZZZNOSUCH --show 10 </dev/null; rc=$?
assert "--indexer with an unknown name fails loudly" bash -c "[[ ${rc} -ne 0 ]]"

# "In flight at once" holds only if each indexer's request is parked
# at the same moment, not if the search sends exactly one request per
# indexer. The fake's barrier releases only when every enabled indexer's
# request is parked at once.
: > "${REQLOG}"
run_ft concurrentfixture --json --show 20 </dev/null; rc=$?
assert "fan-out: one search per ENABLED indexer, never a disabled one" \
  bash -c "[[ \$(grep -c '^GETQS' '${REQLOG}') -eq 3 ]] \
    && grep -q '^GETQS	testkey123	indexerIds=1&' '${REQLOG}' \
    && grep -q '^GETQS	testkey123	indexerIds=2&' '${REQLOG}' \
    && grep -q '^GETQS	testkey123	indexerIds=3&' '${REQLOG}' \
    && ! grep -q 'indexerIds=4' '${REQLOG}'"
assert "fan-out: the per-indexer searches are in flight concurrently" \
  bash -c "[[ ${rc} -eq 0 && ! -s '${WORK}/err' ]]"
# GOOD's infoHash and DUPE's magnet identify the same torrent across requests;
# this exercises cross-indexer deduplication.
assert "fan-out: merges every indexer's rows and dedupes across them" \
  python3 -c 'import json,sys; t=[r["title"] for r in json.load(open(sys.argv[1]))]; assert "Movie.2012.1080p.GOOD" in t and "Movie.2012.720p.SECOND" in t and "Movie.2012.1080p.DUPE" not in t' "${WORK}/out"

# One broken indexer costs its own rows, not the search.
run_ft partialfail --json --show 20 </dev/null; rc=$?
assert "partial failure: exits 0 with the other indexers' rows" \
  python3 -c 'import json,sys; t=[r["title"] for r in json.load(open(sys.argv[1]))]; assert sys.argv[2] == "0" and "Movie.2012.1080p.GOOD" in t and "Movie.2012.720p.SECOND" not in t' "${WORK}/out" "${rc}"
assert "partial failure: warns naming the failed indexer, credential-safe" \
  bash -c "grep -q 'warning' '${WORK}/err' && grep -q 'indexer YTS failed: Prowlarr returned HTTP 500' '${WORK}/err' \
    && ! grep -q 'The Pirate Bay' '${WORK}/err' && ! grep -q 'FAKE_' '${WORK}/out' '${WORK}/err'"

run_ft allfail --show 20 </dev/null; rc=$?
assert "all indexers failed: the search fails, naming each indexer" \
  bash -c "[[ ${rc} -eq 1 ]] && grep -q 'every indexer search failed' '${WORK}/err' \
    && grep -q 'The Pirate Bay: Prowlarr returned HTTP 500' '${WORK}/err' \
    && grep -q 'YTS: Prowlarr returned invalid JSON' '${WORK}/err' \
    && grep -q 'NZBGeek' '${WORK}/err' && ! grep -q 'FAKE_' '${WORK}/out' '${WORK}/err'"

# --max-size 500M rides along because NOSEED is exempt from the seeder floor
# by design (unknown ≠ too few) — the size cap is what excludes it here.
run_ft "movie" --min-seeders 99999 --max-size 500M </dev/null; rc=$?
assert "no matches: exits non-zero" bash -c "[[ ${rc} -ne 0 ]]"
# Property, not wording or stream: a no-match run must exit non-zero (asserted
# above) and say something rather than producing nothing at all. Which stream it
# uses is a design choice — reporting "found nothing" on stdout is legitimate,
# since it is an outcome rather than an error.
assert "no matches: says something rather than exiting silently" \
  bash -c "[[ -s '${WORK}/out' || -s '${WORK}/err' ]]"

# ── Read-only by default ─────────────────────────────────────────────────
# The load-bearing safety property: a plain search must never start a download.
#
# Two assertions, because the no-POST one alone is defended in depth and so
# cannot isolate a regression here: if the read-only default were removed, the
# non-tty confirmation guard would still block the POST, and this would stay
# green while the default had silently become "grab". Asserting the script never
# even ENTERS the grab path pins the default itself.
: > "${REQLOG}"
run_ft "movie" --show 5 </dev/null
assert "a plain search issues NO grab (no POST)" \
  bash -c "! grep -q '^POST	' '${REQLOG}'"
# On a terminal an unflagged run prompts, and Enter must leave without
# grabbing. Piped invocations do not exercise this path.
#
# That needs a real pty; a pipe takes the non-interactive branch and proves
# nothing about it. python3's pty module is stdlib and behaves the same on macOS
# and Linux.

: > "${REQLOG}"
python3 "${TESTS_DIR}/support/cli_pty.py" "http://127.0.0.1:${PORT}" testkey123 $'\n' \
  "${SCRIPT}" movie --show 5 \
  > "${WORK}/out" 2> "${WORK}/err"
assert "on a tty an unflagged run PROMPTS (the interactive path is reachable)" \
  bash -c "grep -qiE 'select|choose|enter|grab' '${WORK}/out'"
assert "pressing Enter at the prompt grabs NOTHING" \
  bash -c "! grep -q '^POST	' '${REQLOG}'"

# ── Shared grab targets ──────────────────────────────────────────────────
run_ft shared-target --sort seeders --json </dev/null
assert "shared target: keep distinct known and unknown content rows" \
  python3 -c 'import json,sys; rows=json.load(open(sys.argv[1])); assert [(r["title"], r["canGrab"]) for r in rows] == [("Film A", True), ("Film B", True), ("Film C", True)]' "${WORK}/out"

: > "${REQLOG}"
run_ft shared-target --sort seeders --grab 2,1,3 --yes </dev/null; rc=$?
assert "shared target: disclose which selected row is omitted and count the two sends" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q 'Result 1 shares a Prowlarr target with result 2' '${WORK}/err' \
    && grep -q 'Ready to grab 2 releases' '${WORK}/out' \
    && grep -q '2 handed to Prowlarr.*1 shared-target pick omitted' '${WORK}/out'"
assert "shared target: POST each exact indexer and GUID pair once, not the GUID alone" \
  python3 -c 'import json,sys; requests=[json.loads(line.split("\t", 2)[2]) for line in open(sys.argv[1]) if line.startswith("POST\t")]; assert requests == [{"guid": "shared-target-guid", "indexerId": i} for i in (1, 2)]' "${REQLOG}"

: > "${REQLOG}"
run_ft shared-target-failure --sort seeders --grab all --yes </dev/null; rc=$?
assert "shared target: a failed handoff is not retried through the omitted row" \
  python3 -c 'import json,sys; requests=[json.loads(line.split("\t", 2)[2]) for line in open(sys.argv[1]) if line.startswith("POST\t")]; assert requests == [{"guid": "shared-target-failure-guid", "indexerId": i} for i in (1, 2)]' "${REQLOG}"
assert "shared target: report one real success and one failure, not an omitted-row failure" \
  bash -c "[[ ${rc} -eq 1 ]] && grep -q '1 handed to Prowlarr.*1 failed.*1 shared-target pick omitted' '${WORK}/out'"

# ── Grabbing ─────────────────────────────────────────────────────────────
: > "${REQLOG}"
TEST_SERVER_BASE=/intake run_ft mixed-intake --indexer pirate --sort prowlarr --limit 7 --show 2 --json </dev/null; rc=$?
assert "intake keeps named siblings and full titles, with tolerant optional fields and separate caps" \
  python3 -c 'import json,sys; rows=json.load(open(sys.argv[1])); assert sys.argv[2] == "0"; assert [(r["title"], r["canGrab"], r["seeders"]) for r in rows] == [("Named without GUID", False, 300), ("Fictional " + "long " * 104 + "full-title-marker", True, None)]' "${WORK}/out" "${rc}"
assert "intake reports both skipped counts, forwards the per-indexer limit and omits raw rows" \
  bash -c "grep -q 'skipped 1 invalid indexer row' '${WORK}/err' && grep -q 'skipped 6 invalid release rows' '${WORK}/err' \
    && grep -q 'indexerIds=1&limit=7&query=mixed-intake' '${REQLOG}' \
    && ! grep -q 'fixture-private\|fixture-named-target' '${WORK}/out' '${WORK}/err'"
: > "${REQLOG}"
TEST_SERVER_BASE=/intake run_ft mixed-intake --indexer pirate --sort prowlarr --show 2 --grab-top --yes --allow-incomplete </dev/null; rc=$?
assert "--allow-incomplete sends only the first grabbable displayed row, never an untitled or wrong-indexer target" \
  python3 -c 'import json,sys; assert sys.argv[2] == "0"; assert [json.loads(line.split("\t", 2)[2]) for line in open(sys.argv[1]) if line.startswith("POST\t")] == [{"guid": "https://tracker.invalid/download?passkey=fixture-named-target", "indexerId": 1}]' "${REQLOG}" "${rc}"
: > "${REQLOG}"
TEST_SERVER_BASE=/intake run_ft mixed-intake --indexer pirate --sort prowlarr --show 1 --grab-top --yes --allow-incomplete </dev/null; rc=$?
assert "--allow-incomplete cannot use a grabbable row beyond the displayed cap" \
  bash -c "[[ ${rc} -eq 1 ]] && grep -q 'no displayed release can be grabbed' '${WORK}/err' && ! grep -q '^POST' '${REQLOG}'"

: > "${REQLOG}"
run_ft shared-target-lost --sort seeders --grab all --yes </dev/null; rc=$?
assert "lost acknowledgement: POST is not replayed and later targets are still sent" \
  python3 -c 'import json,sys; assert [json.loads(line.split("\t", 2)[2]) for line in open(sys.argv[1]) if line.startswith("POST\t")] == [{"guid": "shared-target-lost-guid", "indexerId": i} for i in (1, 2)]' "${REQLOG}"
assert "lost acknowledgement: CLI names the affected release, advises checking history and exits nonzero" \
  bash -c "[[ ${rc} -eq 1 ]] && grep -q 'Film A' '${WORK}/err' \
    && grep -q 'outcome is unknown; check Prowlarr history before retrying' '${WORK}/err' \
    && grep -q '1 handed to Prowlarr.*1 failed.*1 shared-target pick omitted' '${WORK}/out'"

: > "${REQLOG}"
PROWLARR_URL="http://127.0.0.1:${PORT}" PROWLARR_API_KEY="fixture-private-key-é" \
  "${SCRIPT}" movie --list-only > "${WORK}/out" 2> "${WORK}/err" </dev/null; rc=$?
assert "key that cannot be used as a header: exit 2, no requests, no private key text" \
  bash -c "[[ ${rc} -eq 2 && ! -s '${REQLOG}' ]] && grep -q 'API key .* ASCII' '${WORK}/err' \
    && ! grep -q 'fixture-private-key\|Traceback' '${WORK}/out' '${WORK}/err'"

: > "${REQLOG}"
run_ft "movie" --grab-top --yes </dev/null; rc=$?
assert "--grab-top exits 0" bash -c "[[ ${rc} -eq 0 ]]"
assert "--grab-top POSTs exactly one release" \
  bash -c "[[ \$(grep -c '^POST	' '${REQLOG}') -eq 1 ]]"
# Pin parsed values rather than whitespace from a particular JSON serializer.
# EXACT guid and indexerId. A grep for "indexerId": 1 also matches 10, and a
# guid prefix match tolerates a corrupted suffix.
assert "--grab-top sends EXACTLY the top result's guid and indexerId" \
  bash -c "grep -q '^POSTVAL	testkey123	guid=magnet:?xt=urn:btih:AAAA|indexerId=1$' '${REQLOG}'"
# Exact JSON key set, so a field renamed to "notguid" cannot satisfy a substring
# grep for "guid"; the grab must also authenticate.
assert "--grab-top POSTs EXACTLY guid+indexerId, authenticated" \
  bash -c "grep -q '^POSTKEYS	testkey123	guid,indexerId	AUTH$' '${REQLOG}'"

: > "${REQLOG}"
run_ft "movie" --grab 1-2 --yes </dev/null
assert "--grab 1-2 POSTs two releases" \
  bash -c "[[ \$(grep -c '^POST	' '${REQLOG}') -eq 2 ]]"
# Counting POSTs cannot catch an off-by-one: selecting results 2-3 instead of
# 1-2 also sends two. Assert which releases went. Displayed order
# after quality rank is GOOD(AAAA), Amélie(JJJJ), SECOND(BBBB).
assert "--grab 1-2 sends exactly the first two displayed releases" \
  bash -c "grep '^POST	' '${REQLOG}' | grep -q 'urn:btih:AAAA' \
    && grep '^POST	' '${REQLOG}' | grep -q 'urn:btih:JJJJ' \
    && ! grep '^POST	' '${REQLOG}' | grep -q 'urn:btih:BBBB'"

# Mixed syntax must accept commas and ranges in the same selection.
# Displayed order after dedupe + quality rank: 1=GOOD(AAAA) 2=Amélie(JJJJ)
# 3=SECOND(BBBB) 4=HUGE(DDDD) 5=EVIL(EEEE).
: > "${REQLOG}"
run_ft "movie" --grab 1-2,4 --yes </dev/null; rc=$?
assert "--grab 1-2,4 (mixed range + single) succeeds" bash -c "[[ ${rc} -eq 0 ]]"
assert "--grab 1-2,4 POSTs exactly three releases" \
  bash -c "[[ \$(grep -c '^POST	' '${REQLOG}') -eq 3 ]]"
assert "--grab 1-2,4 sends exactly AAAA, JJJJ and DDDD" \
  bash -c "grep '^POST	' '${REQLOG}' | grep -q 'urn:btih:AAAA' \
    && grep '^POST	' '${REQLOG}' | grep -q 'urn:btih:JJJJ' \
    && grep '^POST	' '${REQLOG}' | grep -q 'urn:btih:DDDD' \
    && ! grep '^POST	' '${REQLOG}' | grep -q 'urn:btih:EEEE'"

# Duplicate selections must collapse, not grab the same release twice.
: > "${REQLOG}"
run_ft "movie" --grab 1,1,1-1 --yes </dev/null
assert "--grab dedupes overlapping selections" \
  bash -c "[[ \$(grep -c '^POST	' '${REQLOG}') -eq 1 ]]"

# 'all' selects the 9 displayed releases (NOPROTO stays protocol-unknown and
# is excluded by the default torrent filter; DECLAREDUNKNOWN is inferred as a
# torrent and kept; NOSEED's unknown seeder count is exempt from the floor)
# but NOGUID cannot be grabbed, so the grab is PARTIAL: 8 POSTs, a skip
# warning, an 8/9 tally, and a non-zero exit. An 8/8 report would let scripted
# callers mistake partial acquisition for success.
: > "${REQLOG}"
run_ft "movie" --grab all --yes </dev/null; rc=$?
assert "--grab all grabs every grabbable displayed release" \
  bash -c "[[ \$(grep -c '^POST	' '${REQLOG}') -eq 8 ]]"
assert "--grab all warns about the ungrabbable selection" \
  bash -c "grep -q 'skipping result' '${WORK}/err'"
assert "--grab all reports the partial tally and exits non-zero" \
  bash -c "[[ ${rc} -ne 0 ]] && grep -q '8 handed to Prowlarr' '${WORK}/out' \
    && grep -q '1 skipped' '${WORK}/out'"

run_ft "movie" --grab 99 --yes </dev/null; rc=$?
assert "--grab out of range fails" bash -c "[[ ${rc} -ne 0 ]]"
assert "--grab out of range explains the valid range" grep -q "out of range" "${WORK}/err"

# A range whose endpoints are validated only AFTER expansion would try to
# materialise a billion ints here. Bounded runtime is the assertion.
: > "${REQLOG}"
run_ft "movie" --grab 1-1000000000 --yes </dev/null; rc=$?
assert "--grab with an absurd range is rejected, not expanded" \
  bash -c "[[ ${rc} -ne 0 ]]"
assert "--grab absurd range grabs nothing" bash -c "! grep -q '^POST	' '${REQLOG}'"

# An all-empty spec must be an error, not a cheerful 0/0.
: > "${REQLOG}"
run_ft "movie" --grab "," --yes </dev/null; rc=$?
assert "--grab ',' selects nothing and fails" bash -c "[[ ${rc} -ne 0 ]]"
assert "--grab ',' grabs nothing" bash -c "! grep -q '^POST	' '${REQLOG}'"

# --json and grab selectors are incompatible; ignoring a grab is not success.
: > "${REQLOG}"
run_ft "movie" --json --grab 1 --yes </dev/null; rc=$?
assert "--json with --grab is rejected, not a silent no-op" bash -c "[[ ${rc} -ne 0 ]]"
assert "--json with --grab grabs nothing" bash -c "! grep -q '^POST	' '${REQLOG}'"

# ── Proxy isolation ────────────────────────────────────────────────────
# An environment proxy could carry these requests — X-Api-Key header included
# — to a third party. If the client tries the configured loopback proxy rather
# than the fake directly, the request cannot succeed.
: > "${REQLOG}"
HTTP_PROXY="http://127.0.0.1:1" HTTPS_PROXY="http://127.0.0.1:1" ALL_PROXY="http://127.0.0.1:1" \
  PROWLARR_URL="http://127.0.0.1:${PORT}" PROWLARR_API_KEY="testkey123" \
  "${SCRIPT}" "movie" --show 3 > "${WORK}/out" 2> "${WORK}/err" </dev/null; rc=$?
assert "a proxy in the environment does not divert loopback requests" \
  bash -c "[[ ${rc} -eq 0 ]]"
assert "the request still reached Prowlarr directly with its API key" \
  bash -c "grep -q '^GET	testkey123' '${REQLOG}'"

# ── Terminal-injection safety ──────────────────────────────────────────
# Titles come from public trackers and are therefore attacker-controlled. Raw
# escapes reaching the terminal can redraw the confirmation list the user reads
# before approving a grab, and OSC-52 reaches the clipboard.
run_ft "movie" --show 10 </dev/null
assert "listing strips ESC from a hostile title" \
  bash -c "! LC_ALL=C grep -q \$'\\x1b' '${WORK}/out'"
assert "listing strips the bare CR from a hostile title" \
  bash -c "! LC_ALL=C grep -q \$'\\r' '${WORK}/out'"
assert "listing still shows the sanitized title text" \
  bash -c "grep -q 'EVIL' '${WORK}/out' && grep -q 'SPOOFED' '${WORK}/out'"
# 80 CJK chars = 160 cells; a len()-based pipe-width calculation allocates
# half the needed space and ellipsizes the trailing marker.
assert "wide (CJK) titles survive piped output untruncated" \
  bash -c "grep -q 'XYZEND' '${WORK}/out'"

# The confirmation list is the line that actually matters for spoofing.
# Quality rank puts EVIL fifth (GOOD, Amélie, SECOND, HUGE, EVIL);
# selecting a clean title would not exercise sanitization.
run_ft "movie" --grab 5 --yes </dev/null
# LF specifically: a forged line in the confirmation list is the highest-value
# spoof, because that list is what the user reads before approving.
# Count the confirmation bullets structurally. An anchored grep for the forged
# text is NOT enough: with LF leaking, the injected line continues with
# "\x1b[0mSPOOFED", so a `...release$` match fails and the assertion passes
# while the forgery is present. Exactly one release is grabbed, so exactly one
# bullet may appear.
# The property is that a hostile title cannot forge an extra CONFIRMATION
# ENTRY. Counting a specific bullet prefix pins one renderer's formatting; count
# how many times the injected bait appears instead — it must appear only inside
# the sanitized title, never as its own entry.
# The bait legitimately appears once per render site (row, panel, confirmation),
# so COUNTING it pins the renderer. The actual property: it must never appear on
# a line of its own. Sanitization strips the LF, so every occurrence stays on the
# same line as the real title ("EVIL"). If LF ever leaks again, the injected text
# lands on its own line with no EVIL on it — which is exactly the forgery.
assert "the injected line never stands alone (always on the real title's line)" \
  bash -c "[[ \$(grep 'Trusted-looking release' '${WORK}/out' | grep -cv 'EVIL') -eq 0 ]]"
assert "the forged text stays on the sanitized title's own line" \
  bash -c "grep -q 'EVIL.*Trusted-looking release.*SPOOFED' '${WORK}/out'"
assert "the confirmation list strips control characters" \
  bash -c "! LC_ALL=C grep -q \$'\\x1b' '${WORK}/out'"

# ── Argument validation ────────────────────────────────────────────────
# An empty --grab is still an explicit grab request. Truthiness checks must
# not bypass mutual exclusion, --json rejection, or the grab branch.
: > "${REQLOG}"
run_ft "movie" --grab "" --yes </dev/null; rc=$?
assert '--grab "" is rejected, not silently read-only' bash -c "[[ ${rc} -ne 0 ]]"
assert '--grab "" grabs nothing' bash -c "! grep -q '^POST	' '${REQLOG}'"

: > "${REQLOG}"
run_ft "movie" --json --grab "" </dev/null; rc=$?
assert '--json with --grab "" is still rejected' bash -c "[[ ${rc} -ne 0 ]]"

# --show feeds a slice bound; reject negatives instead of displaying all but
# the last N rows.
for bad in -1 0; do
  run_ft "movie" --show "${bad}" </dev/null; rc=$?
  assert "--show ${bad} is rejected" bash -c "[[ ${rc} -ne 0 ]]"
done
for bad in 0 -5; do
  run_ft "movie" --limit "${bad}" </dev/null; rc=$?
  assert "--limit ${bad} is rejected" bash -c "[[ ${rc} -ne 0 ]]"
done
run_ft "movie" --min-seeders -1 </dev/null; rc=$?
assert "--min-seeders -1 is rejected" bash -c "[[ ${rc} -ne 0 ]]"
# nan slips past a bare `<= 0` because NaN compares False to everything, and
# then silently disables the cap. inf is the same family.
for bad in 0 -1 nan inf; do
  run_ft "movie" --max-size "${bad}" </dev/null; rc=$?
  assert "--max-size ${bad} is rejected" bash -c "[[ ${rc} -ne 0 ]]"
done

# Mutual exclusion must be pinned with an EMPTY --grab: with `--grab 1` this
# assertion would also pass with an incorrect truthiness check.
run_ft "movie" --grab "" --grab-top --yes </dev/null; rc=$?
assert '--grab "" with --grab-top is still mutually exclusive' \
  bash -c "[[ ${rc} -ne 0 ]]"
assert '--grab "" with --grab-top explains itself on stderr' \
  bash -c "[[ -s '${WORK}/err' ]]"

# --json output is the mode most likely to be redirected into a log, and
# Prowlarr's magnetUrl carries ?apikey=<key>. It must never appear.
: > "${REQLOG}"
run_ft "movie" --json --show 5 </dev/null
assert "--json emits valid JSON" \
  bash -c "python3 -c 'import json,sys;json.load(open(sys.argv[1]))' '${WORK}/out'"
assert "--json NEVER prints the API key" \
  bash -c "! grep -q 'testkey123' '${WORK}/out'"
# The API key must not appear in --json. Assert absence rather than requiring
# a particular redaction spelling, which would reject omission of the link.
assert "--json never contains the API key" \
  bash -c "! grep -q 'testkey123' '${WORK}/out'"
assert "--json never contains an apikey query parameter" \
  bash -c "! grep -qi 'apikey=[A-Za-z0-9]' '${WORK}/out'"

run_ft "movie" --grab 1 --grab-top --yes </dev/null; rc=$?
assert "--grab and --grab-top are mutually exclusive" bash -c "[[ ${rc} -ne 0 ]]"

# Non-tty without --yes must REFUSE, not read EOF as consent. This is the
# difference between "no confirmation possible" and "confirmed".
#
# The message assertion is NOT decoration. Deleting the isatty() guard leaves
# every other assertion here green: input() on /dev/null raises EOFError, which
# also exits non-zero and also POSTs nothing. Exit code and absence-of-POST
# therefore cannot tell a deliberate refusal apart from an uncaught traceback.
# Only the message can — mutation-verified by removing the guard.
: > "${REQLOG}"
run_ft "movie" --grab-top </dev/null; rc=$?
assert "no tty and no --yes: refuses" bash -c "[[ ${rc} -ne 0 ]]"
# Deliberate refusal vs. an uncaught EOF is the distinction that matters, and a
# traceback is how you tell them apart — that part is a property. The exact
# sentence is not.
assert "no tty and no --yes: refuses deliberately, not via a traceback" \
  bash -c "[[ -s '${WORK}/err' ]] && ! grep -q 'Traceback' '${WORK}/err'"
assert "no tty and no --yes: grabs NOTHING" bash -c "! grep -q '^POST	' '${REQLOG}'"

# ── Config errors: exit 2, and never read a world-readable key ───────────
# XDG_CONFIG_HOME is honoured by the script, so these run against a throwaway
# config dir and never touch the real ~/.config/trova.
FAKEHOME="${WORK}/xdg"
mkdir -p "${FAKEHOME}/trova"
CFG="${FAKEHOME}/trova/config.toml"

# History is a strict TOML boolean, accepted by both front ends without
# changing non-TUI searches. Strings and integers must not coerce to booleans.
for value in true false; do
  printf 'history = %s\n' "${value}" > "${CFG}"
  run_ft movie --list-only </dev/null; rc=$?
  assert "history = ${value} is accepted in config" bash -c "[[ ${rc} -eq 0 ]]"
done
printf 'history = "false"\n' > "${CFG}"
run_ft movie --list-only </dev/null; rc=$?
assert "history rejects a non-boolean config value" \
  bash -c "[[ ${rc} -eq 2 ]] && grep -q 'history' '${WORK}/err'"
printf 'api_key = "testkey456"\n' > "${CFG}"
chmod 600 "${CFG}"

# --help documents exit 2 for configuration problems. A caller scripting this
# needs to tell "your setup is wrong" from "the search failed", so the code is
# part of the contract, not an implementation detail.
env -u PROWLARR_API_KEY XDG_CONFIG_HOME="${FAKEHOME}" \
  PROWLARR_CONFIG_XML="${WORK}/does-not-exist.xml" \
  "${SCRIPT}" movie --list-only > "${WORK}/out" 2> "${WORK}/err" </dev/null; rc=$?
assert "a configuration error exits 2, not 1" bash -c "[[ ${rc} -eq 2 ]]"

# ~/.config is commonly 0755 and so is $HOME, so a default-umask config.toml
# lands at 0644 — world-readable, holding an API key.
printf 'api_key = "testkey456"\n' > "${CFG}"
chmod 644 "${CFG}"
: > "${REQLOG}"
env -u PROWLARR_API_KEY XDG_CONFIG_HOME="${FAKEHOME}" \
  PROWLARR_URL="http://127.0.0.1:${PORT}" \
  PROWLARR_CONFIG_XML="${WORK}/does-not-exist.xml" \
  "${SCRIPT}" movie --list-only > "${WORK}/out" 2> "${WORK}/err" </dev/null; rc=$?
assert "a group/world-readable config.toml is refused" bash -c "[[ ${rc} -ne 0 ]]"
assert "the refusal names the mode and the fix" \
  bash -c "grep -q '0644' '${WORK}/err' && grep -q 'chmod 600' '${WORK}/err'"
assert "a world-readable key is never sent anywhere" \
  bash -c "! grep -q '^GET	' '${REQLOG}'"

# Keep the config usable for the explicit-XML precedence checks below.
# Default-sibling-XML fallback coverage stays with the host adapter.
chmod 600 "${CFG}"

# The flip side of the precedence rule: an EXPLICIT PROWLARR_CONFIG_XML that
# points at a missing file is a hard error even though config.toml holds a
# usable key — silently falling back would mask the misconfiguration.
: > "${REQLOG}"
env -u PROWLARR_API_KEY XDG_CONFIG_HOME="${FAKEHOME}" \
  PROWLARR_URL="http://127.0.0.1:${PORT}" \
  PROWLARR_CONFIG_XML="${WORK}/does-not-exist.xml" \
  "${SCRIPT}" movie --list-only > "${WORK}/out" 2> "${WORK}/err" </dev/null; rc=$?
assert "an explicit missing PROWLARR_CONFIG_XML never falls back to config.toml" \
  bash -c "[[ ${rc} -eq 2 ]] && grep -q 'missing file' '${WORK}/err' \
    && ! grep -q '^GET	' '${REQLOG}'"

# An entity declaration inside a DOCTYPE is refused as a parse error (never
# expanded, never a traceback). A bare DOCTYPE without entities is accepted.
printf '%s\n' '<?xml version="1.0"?>' \
  '<!DOCTYPE Config [<!ENTITY xxe "pwned">]>' \
  '<Config><ApiKey>&xxe;</ApiKey></Config>' > "${WORK}/evil.xml"
: > "${REQLOG}"
env -u PROWLARR_API_KEY XDG_CONFIG_HOME="${FAKEHOME}" \
  PROWLARR_URL="http://127.0.0.1:${PORT}" \
  PROWLARR_CONFIG_XML="${WORK}/evil.xml" \
  "${SCRIPT}" movie --list-only > "${WORK}/out" 2> "${WORK}/err" </dev/null; rc=$?
assert "an entity-bearing config.xml is refused as a parse error" \
  bash -c "[[ ${rc} -eq 2 ]] && grep -q 'cannot parse' '${WORK}/err'"
assert "an entity-bearing config.xml never reaches a traceback or the wire" \
  bash -c "! grep -q 'Traceback' '${WORK}/err' && ! grep -q '^GET	' '${REQLOG}'"
printf '%s\n' '<?xml version="1.0"?>' '<!DOCTYPE Config>' \
  '<Config><ApiKey>testkey789</ApiKey></Config>' > "${WORK}/dtd.xml"
: > "${REQLOG}"
env -u PROWLARR_API_KEY XDG_CONFIG_HOME="${FAKEHOME}" \
  PROWLARR_URL="http://127.0.0.1:${PORT}" \
  PROWLARR_CONFIG_XML="${WORK}/dtd.xml" \
  "${SCRIPT}" movie --list-only > "${WORK}/out" 2> "${WORK}/err" </dev/null; rc=$?
assert "a bare DOCTYPE config.xml still yields the key" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q '^GET	testkey789	' '${REQLOG}'"

# ── --protocol restricts for real ────────────────────────────────────────
# Infer torrent from an infoHash or magnet guid when protocol is absent.
# Unknowns without that evidence belong only in --protocol any.
run_ft "movie" --protocol usenet --show 10 </dev/null; rc=$?
assert "--protocol usenet exits 0" bash -c "[[ ${rc} -eq 0 ]]"
assert "--protocol usenet keeps the usenet release" \
  bash -c "grep -q 'USENET' '${WORK}/out'"
assert "--protocol usenet drops declared torrents" \
  bash -c "! grep -q 'Movie.2012.1080p.GOOD' '${WORK}/out'"
assert "--protocol usenet drops a protocol-less release" \
  bash -c "! grep -q 'NOPROTO' '${WORK}/out'"
assert "--protocol usenet drops a declared-unknown torrent" \
  bash -c "! grep -q 'DECLAREDUNKNOWN' '${WORK}/out'"

# The other half of the same rule: an unrecognised declared protocol must not
# strand a release outside EVERY filter. With an infoHash it is a torrent, so
# the default view keeps it.
run_ft "movie" --show 10 </dev/null
assert "a declared-unknown release with an infoHash survives the torrent filter" \
  bash -c "grep -q 'DECLAREDUNKNOWN' '${WORK}/out'"

# --protocol rejects the internal sentinel: '?' is how an unclassifiable row is
# represented, never something a user can ask for. The rejection must NAME the
# valid options — a bare type=Protocol converts before argparse checks choices,
# which reports "invalid Protocol value" and strands the user.
run_ft "movie" --protocol '?' </dev/null; rc=$?
assert "--protocol '?' is rejected and lists the real choices" \
  bash -c "[[ ${rc} -eq 2 ]] && grep -q 'must be one of: torrent, usenet, any' '${WORK}/err'"

run_ft "movie" --kind pack </dev/null; rc=$?
# Clap calls argparse's "maybe you meant" suggestion a similar value.
assert "--kind pack suggests the plain-string choice" \
  bash -c "[[ ${rc} -eq 2 ]] && grep -Fq \"a similar value exists: 'packs'\" '${WORK}/err'"

# Case is irrelevant everywhere else in this CLI (categories, size units, the
# selection keywords), so it is here too.
run_ft "movie" --protocol USENET --show 10 </dev/null; rc=$?
assert "--protocol accepts any case" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q 'USENET' '${WORK}/out'"

# ...while the default still keeps rows whose protocol can be inferred.
run_ft "movie" --show 10 </dev/null
assert "default torrent filter keeps rows with an inferable protocol" \
  bash -c "grep -q 'Movie.2012.1080p.GOOD' '${WORK}/out'"
assert "default torrent filter drops the usenet release" \
  bash -c "! grep -q 'USENET' '${WORK}/out'"

# ── Unknown PROWLARR_* variables ────────────────────────────────────────
# Misspelled target settings must fail instead of silently using loopback.
: > "${REQLOG}"
PROWLARR_URL="http://127.0.0.1:${PORT}" PROWLARR_API_KEY="testkey123" \
  PROWLARR_APP_URL="http://127.0.0.1:${PORT}" \
  "${SCRIPT}" movie --list-only > "${WORK}/out" 2> "${WORK}/err" </dev/null; rc=$?
assert "an unrecognised PROWLARR_* variable fails instead of being ignored" \
  bash -c "[[ ${rc} -ne 0 ]]"
assert "the error names the offending variable" \
  bash -c "grep -q 'PROWLARR_APP_URL' '${WORK}/err'"
assert "a typo'd variable sends no request at all" \
  bash -c "! grep -q '^GET	' '${REQLOG}'"

# ── Plaintext HTTP to a non-loopback host ────────────────────────────────
# PROWLARR_ALLOW_REMOTE alone says "this host is not loopback and I mean it";
# it says nothing about putting the API key on the wire in the clear. The two
# concerns need separate consent, so an existing plaintext-LAN setup must fail
# closed without the additional plaintext consent. Use the same 0.0.0.0 fixture
# as the positive case below: even a regression will stay on the local machine.
: > "${REQLOG}"
PROWLARR_URL="http://0.0.0.0:${PORT}" PROWLARR_API_KEY="testkey123" \
  PROWLARR_ALLOW_REMOTE=1 \
  "${SCRIPT}" movie --list-only > "${WORK}/out" 2> "${WORK}/err" </dev/null; rc=$?
assert "plaintext HTTP to a non-loopback host is refused" \
  bash -c "[[ ${rc} -eq 2 ]]"
assert "the refusal names the variable that permits it" \
  bash -c "grep -q 'PROWLARR_ALLOW_INSECURE_HTTP' '${WORK}/err'"
assert "the refused plaintext host is never contacted" \
  bash -c "! grep -q '^GET	' '${REQLOG}'"

# The escape hatch has to actually work, or it is documentation for a dead end,
# and it has to be exercised on a host the gate actually guards — a loopback URL
# never reaches the plaintext branch, so it would pass even if the flag enabled
# nothing. 0.0.0.0 is the one address that is both: _is_loopback_host
# rejects it (INADDR_ANY is not in 127/8), while connect() to it is remapped to
# loopback by the kernel, so the fake server answers with no DNS and no timeout.
# Both consents are required together — that composition is the feature.
: > "${REQLOG}"
PROWLARR_URL="http://0.0.0.0:${PORT}" PROWLARR_API_KEY="testkey123" \
  PROWLARR_ALLOW_REMOTE=1 PROWLARR_ALLOW_INSECURE_HTTP=1 \
  "${SCRIPT}" movie --list-only > "${WORK}/out" 2> "${WORK}/err" </dev/null; rc=$?
assert "PROWLARR_ALLOW_INSECURE_HTTP=1 opens plaintext to a guarded host" \
  bash -c "[[ ${rc} -eq 0 ]]"
assert "the permitted plaintext host is genuinely contacted" \
  bash -c "grep -q '^GET	' '${REQLOG}'"

# Loopback never reaches the gate at all, so setting the flag there is inert.
PROWLARR_URL="http://127.0.0.1:${PORT}" PROWLARR_API_KEY="testkey123" \
  PROWLARR_ALLOW_INSECURE_HTTP=1 \
  "${SCRIPT}" movie --list-only > "${WORK}/out" 2> "${WORK}/err" </dev/null; rc=$?
assert "PROWLARR_ALLOW_INSECURE_HTTP=1 does not disturb a loopback run" \
  bash -c "[[ ${rc} -eq 0 ]]"

# Loopback is exempt: the key never leaves the machine, so requiring consent
# there would train the user to set the flag permanently and lose its meaning.
run_ft "movie" --list-only </dev/null; rc=$?
assert "a plain loopback run still needs no insecure-HTTP consent" \
  bash -c "[[ ${rc} -eq 0 ]]"

# A bad value must not read as "off" — that would silently re-arm the gate the
# user believes they opened.
PROWLARR_URL="http://127.0.0.1:${PORT}" PROWLARR_API_KEY="testkey123" \
  PROWLARR_ALLOW_INSECURE_HTTP=maybe \
  "${SCRIPT}" movie --list-only > "${WORK}/out" 2> "${WORK}/err" </dev/null; rc=$?
assert "a non-boolean PROWLARR_ALLOW_INSECURE_HTTP is rejected" \
  bash -c "[[ ${rc} -eq 2 ]] && grep -q 'PROWLARR_ALLOW_INSECURE_HTTP' '${WORK}/err'"

# ── Sentinel publish dates ───────────────────────────────────────────────
# Prowlarr emits an epoch-ish date for indexers that publish none. Rendering it
# literally shows "56y", which reads as a bug in this tool.
run_ft "movie" --list-only --show 10 </dev/null
assert "epoch-sentinel dates are not rendered as a ~56 year age" \
  bash -c "! grep -qE '(5[0-9]|[6-9][0-9])y' '${WORK}/out'"

# ── Unknown seeder counts (nullable in Prowlarr) ─────────────────────────
# NOSEED has no seeders field. Coerced to 0 it is silently swallowed by the
# default --min-seeders floor; the property is that unknown survives, renders
# as '?', ranks below every KNOWN count, and round-trips as null in --json.
run_ft "movie" --show 10 </dev/null; rc=$?
assert "unknown seeders: survives the default --min-seeders floor" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q 'NOSEED' '${WORK}/out'"
# The age column is also '?' (no publishDate), so a bare '?' grep would pass
# with seeders coerced to 0. The row must ALSO carry no standalone 0.
assert "unknown seeders: rendered as '?', not a fake 0" \
  bash -c "grep 'NOSEED' '${WORK}/out' | grep -q '?' \
    && ! grep 'NOSEED' '${WORK}/out' | grep -qE '[[:space:]]0[[:space:]]'"
assert "unknown seeders: ranks below every known count (sorts last)" \
  bash -c "awk '/NOSEED/{n=NR} /DECLAREDUNKNOWN/{d=NR} END{exit !(n && d && n>d)}' '${WORK}/out'"
# Same row pins the human_size unit boundary: 1_073_740_000 B is 1023.998 MiB,
# which rounds for display to "1024.00" — it must promote to the next unit.
assert "a size that rounds to 1024.00 promotes to the next unit" \
  bash -c "grep 'NOSEED' '${WORK}/out' | grep -q '1.00 GiB'"
assert "no size is ever rendered as an impossible 1024.00 of a unit" \
  bash -c "! grep -q '1024.00' '${WORK}/out'"

run_ft "movie" --json --show 10 </dev/null
assert "--json emits null, not 0, for an unknown seeder count" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'NOSEED' in r['title']][0]
sys.exit(0 if row['seeders'] is None else 1)\" '${WORK}/out'"

# ── Size units: the displayed spelling must parse ────────────────────────
# The table prints binary units as KiB/MiB/GiB/TiB, so --max-size has to
# accept the exact spelling it shows the user, not only the K/M/G/T shorthand.
run_ft "movie" --max-size 4.5GiB --show 10 </dev/null; rc=$?
assert "--max-size accepts the displayed GiB spelling" bash -c "[[ ${rc} -eq 0 ]]"
assert "--max-size 4.5GiB filters like 4.5G (drops HUGE, keeps GOOD)" \
  bash -c "grep -q 'GOOD' '${WORK}/out' && ! grep -q 'HUGE' '${WORK}/out'"

# ── Piped width budgets for the optional columns ─────────────────────────
# --protocol any adds the Protocol column (and NOGUID forces the Ready
# column). The piped-width budget must grow with them, or the CJK title that
# fits under the default filter gets ellipsized and loses its end marker.
run_ft "movie" --protocol any --show 12 </dev/null; rc=$?
assert "--protocol any piped output still fits the widest title" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q 'XYZEND' '${WORK}/out'"

# ── --tui: the keyboard UI never runs without a terminal ─────────────────
# TUI behavior belongs in a separate suite. Here:
# a piped invocation must refuse with the usage exit code rather than mount an
# app that reads EOF as keypresses, and the flag stays honest about being
# interactive — none of the scripted selectors combine with it.
: > "${REQLOG}"
run_ft "movie" --tui </dev/null; rc=$?
assert "--tui without a terminal exits 2 and says why" \
  bash -c "[[ ${rc} -eq 2 ]] && grep -q 'interactive terminal' '${WORK}/err'"
assert "--tui without a terminal sends nothing to Prowlarr" \
  bash -c "! grep -q . '${REQLOG}'"
run_ft "movie" --tui --json </dev/null; rc=$?
assert "--tui refuses --json" \
  bash -c "[[ ${rc} -eq 2 ]] && grep -q 'cannot be combined' '${WORK}/err'"
run_ft "movie" --tui --grab 1 --yes </dev/null; rc=$?
assert "--tui refuses --grab" bash -c "[[ ${rc} -eq 2 ]]"

# ── --version ────────────────────────────────────────────────────────────
run_ft --version </dev/null; rc=$?
assert "--version exits 0 and names the tool" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q 'trova' '${WORK}/out'"
assert "--version reports the Cargo package version" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -Fxq 'trova ${EXPECTED_VERSION}' '${WORK}/out'"

# ── NO_COLOR spec: only a NON-EMPTY value disables color ─────────────────
# Needs a pty plus a color-capable TERM: piped output is colorless anyway,
# and TERM=dumb disables color before NO_COLOR is even consulted.
python3 "${TESTS_DIR}/support/cli_pty.py" "http://127.0.0.1:${PORT}" testkey123 $'\n' \
  TERM=xterm-256color NO_COLOR= "${SCRIPT}" movie --show 5 \
  > "${WORK}/out" 2> "${WORK}/err"
# Grep for SGR COLOR codes (ESC[3x), not any CSI: the tty status spinner
# emits cursor-control sequences even with color disabled; a bare ESC[ grep
# would pass vacuously.
assert "an EMPTY NO_COLOR does not disable color (spec says non-empty)" \
  bash -c "LC_ALL=C grep -q \$'\\x1b\\[3' '${WORK}/out'"
python3 "${TESTS_DIR}/support/cli_pty.py" "http://127.0.0.1:${PORT}" testkey123 $'\n' \
  TERM=xterm-256color NO_COLOR=1 "${SCRIPT}" movie --show 5 \
  > "${WORK}/out" 2> "${WORK}/err"
assert "a non-empty NO_COLOR disables color" \
  bash -c "! LC_ALL=C grep -q \$'\\x1b\\[3' '${WORK}/out'"

# ── Explicit --grab without --yes: unified y/e/n confirmation ────────────
# [e]dit opens interactive selection so a mistyped spec is recoverable
# without rerunning the search.
: > "${REQLOG}"
python3 "${TESTS_DIR}/support/cli_pty.py" "http://127.0.0.1:${PORT}" testkey123 $'n\n' \
  "${SCRIPT}" movie --grab 1 --show 5 \
  > "${WORK}/out" 2> "${WORK}/err"
assert "--grab without --yes offers the edit option" \
  bash -c "grep -q '\[e\]dit' '${WORK}/out'"
assert "answering n cancels the explicit grab (exit 1, no POST)" \
  bash -c "grep -q 'EXIT=1' '${WORK}/err' && ! grep -q '^POST	' '${REQLOG}'"
: > "${REQLOG}"
python3 "${TESTS_DIR}/support/cli_pty.py" "http://127.0.0.1:${PORT}" testkey123 $'e\n2\ny\n' \
  "${SCRIPT}" movie --grab 1 --show 5 \
  > "${WORK}/out" 2> "${WORK}/err"
assert "answering e re-selects: result 2 is grabbed instead of 1" \
  bash -c "grep -q '^POSTVAL	testkey123	guid=magnet:?xt=urn:btih:JJJJ|indexerId=2$' '${REQLOG}'"
assert "the edited grab succeeds (exit 0, exactly one POST)" \
  bash -c "grep -q 'EXIT=0' '${WORK}/err' && [[ \$(grep -c '^POST	' '${REQLOG}') -eq 1 ]]"
# Quitting the re-selection is a CANCELLATION of the requested grab, not a
# browse ending: e then q must exit 1 like answering n does, or a scripted
# caller reads "grabbed" for a run that grabbed nothing.
: > "${REQLOG}"
python3 "${TESTS_DIR}/support/cli_pty.py" "http://127.0.0.1:${PORT}" testkey123 $'e\nq\n' \
  "${SCRIPT}" movie --grab 1 --show 5 \
  > "${WORK}/out" 2> "${WORK}/err"
assert "e then quit cancels the explicit grab (exit 1, no POST)" \
  bash -c "grep -q 'EXIT=1' '${WORK}/err' && ! grep -q '^POST	' '${REQLOG}'"

# ── Selection re-prompts re-list the candidates ───────────────────────────
# After an invalid spec or [e]dit the numbered rows have scrolled away on a
# short terminal, and the prompt is unusable without their numbers: the
# candidate list is re-printed before every re-prompt. GOOD then appears
# exactly twice — once in the results table, once in the re-list — while the
# confirmation and the grab line name the row actually chosen (JJJJ).
: > "${REQLOG}"
python3 "${TESTS_DIR}/support/cli_pty.py" "http://127.0.0.1:${PORT}" testkey123 $'zzz\n2\ny\n' \
  "${SCRIPT}" movie --show 5 \
  > "${WORK}/out" 2> "${WORK}/err"
assert "an invalid selection says why" grep -q 'Invalid selection' "${WORK}/out"
assert "an invalid selection re-lists the candidates before re-prompting" \
  bash -c "[[ \$(grep -c 'Movie.2012.1080p.GOOD' '${WORK}/out') -eq 2 ]]"
assert "the re-prompted selection still grabs the chosen row" \
  bash -c "grep -q 'EXIT=0' '${WORK}/err' && grep -q '^POSTVAL	testkey123	guid=magnet:?xt=urn:btih:JJJJ|indexerId=2$' '${REQLOG}'"

# The sibling re-prompt: picking only an UNGRABBABLE row also re-prompts, and
# the numbered rows must be on screen again there too. XYZEND (the CJK row's
# tail marker) then appears exactly twice — table + re-list. The ungrabbable
# row is 7th (quality rank puts the tokened rows ahead of unlabeled NOGUID),
# so this runs --show 7 to put it on the numbered list.
: > "${REQLOG}"
python3 "${TESTS_DIR}/support/cli_pty.py" "http://127.0.0.1:${PORT}" testkey123 $'7\nq\n' \
  "${SCRIPT}" movie --show 7 > "${WORK}/out" 2> "${WORK}/err"
assert "a none-grabbable re-prompt re-lists the candidates" \
  bash -c "[[ \$(grep -c 'XYZEND' '${WORK}/out') -eq 2 ]]"
assert "a none-grabbable pick says why and sends nothing" \
  bash -c "grep -q 'none of the selected releases can be grabbed' '${WORK}/out' \
    && ! grep -q '^POST	' '${REQLOG}'"

# ── The confirmation ends in totals ───────────────────────────────────────
: > "${REQLOG}"
run_ft "movie" --grab 1 --yes </dev/null
assert "the confirmation totals the batch (count · size · seeder range)" \
  grep -q "1 release · 2.79 GiB total · seeders 300" "${WORK}/out"

# ── A truncated summary names what it hid ─────────────────────────────────
run_ft "movie" --show 5 </dev/null
assert "a truncated summary names the hidden rows and the flag that shows them" \
  grep -q "more not shown — use -n" "${WORK}/out"

# ── Long titles keep both ends ────────────────────────────────────────────
# The pipe width grows to fit titles up to MAX_PIPE_WIDTH (500 cells); past
# that the budget truncates, and the release group and codec at the TAIL are
# exactly what an end-ellipsis destroys. HEAD and TAILMARK must both survive.
run_ft longtail --show 5 </dev/null
assert "an over-budget title keeps its tail (middle ellipsis)" \
  grep -q "TAILMARK" "${WORK}/out"
assert "an over-budget title keeps its head" grep -q "HEAD" "${WORK}/out"

# The same invariant at a SECOND width: COLUMNS pins the console so the
# fixed-budget path runs instead of the pipe-growth path. A future column
# tweak that lets title_budget run hot would end-cut TAILMARK here.
COLUMNS=100 PROWLARR_URL="http://127.0.0.1:${PORT}" PROWLARR_API_KEY="testkey123" \
  "${SCRIPT}" longtail --show 5 </dev/null > "${WORK}/out" 2> "${WORK}/err"
assert "an over-budget title keeps its tail at COLUMNS=100" \
  grep -q "TAILMARK" "${WORK}/out"
assert "an over-budget title keeps its head at COLUMNS=100" \
  grep -q "HEAD" "${WORK}/out"

# ── Prompts get line editing ──────────────────────────────────────────────
# Type an invalid selection, move the caret left and delete the unwanted
# character. These are raw key sequences: canonical tty input alone does not
# understand Left/Delete. Pin the resulting exact grab, not the editor echo.
: > "${REQLOG}"
PTY_EDIT_SELECTION=1 python3 "${TESTS_DIR}/support/cli_pty.py" "http://127.0.0.1:${PORT}" testkey123 \
  $'2x\x1b[D\x1b[3~\n' TERM=xterm "${SCRIPT}" movie --show 5 \
  > "${WORK}/out" 2> "${WORK}/err"; rc=$?
assert "the interactive prompt edits a selection in place" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -qx 'EXIT=0' '${WORK}/err' \
    && [[ \$(grep -c '^POST	' '${REQLOG}') -eq 1 ]] \
    && grep -qx 'POSTVAL	testkey123	guid=magnet:?xt=urn:btih:JJJJ|indexerId=2' '${REQLOG}'"

# ── Broken pipe: honest exit codes ───────────────────────────────────────
# Close the read end before executing the binary so the first write must
# hit a dead pipe. `| true` can race a quick diagnostic on stderr.
# A listing cut short by its consumer is a normal way to stop reading: 0.
PROWLARR_API_KEY="testkey123" \
  python3 "${TESTS_DIR}/support/cli_closed_pipe.py" stdout "${SCRIPT}" movie --show 5 \
  2> "${WORK}/err"; rc=$?
assert "a listing into a closed pipe exits 0" bash -c "[[ ${rc} -eq 0 ]]"
# An explicit grab aborted by a dead pipe is NOT success: the loop never ran.
: > "${REQLOG}"
PROWLARR_API_KEY="testkey123" \
  python3 "${TESTS_DIR}/support/cli_closed_pipe.py" stdout "${SCRIPT}" movie --grab 1 --yes \
  2> "${WORK}/err"; rc=$?
assert "a grab aborted by a closed pipe exits 141, not 0" \
  bash -c "[[ ${rc} -eq 141 ]]"
assert "a grab aborted by a closed pipe sends no POST" \
  bash -c "! grep -q '^POST	' '${REQLOG}'"
# The skipped-row warning must not close the independent JSON listing.
PROWLARR_API_KEY="testkey123" \
  python3 "${TESTS_DIR}/support/cli_closed_pipe.py" stderr "${SCRIPT}" "Example Movie" --json \
  > "${WORK}/out"; rc=$?
assert "a dead warning pipe preserves the valid JSON row" \
  python3 -c 'import json, sys
assert sys.argv[1] == "0"
row, = json.load(open(sys.argv[2]))
assert (row["position"], row["title"], row["protocol"], row["seeders"]) == (
    1, "Movie.2012.1080p.GOOD", "torrent", 300)' "${rc}" "${WORK}/out"
for mode in "" --list-only; do
  PROWLARR_API_KEY="testkey123" \
    python3 "${TESTS_DIR}/support/cli_closed_pipe.py" stderr "${SCRIPT}" "Example Movie" ${mode} \
    > "${WORK}/out"; rc=$?
  assert "a dead warning pipe preserves a ${mode:-noninteractive} listing" \
    bash -c "[[ ${rc} -eq 0 ]] && grep -Fq 'Movie.2012.1080p.GOOD' '${WORK}/out'"
done
: > "${REQLOG}"
PROWLARR_API_KEY="testkey123" \
  python3 "${TESTS_DIR}/support/cli_closed_pipe.py" stderr "${SCRIPT}" "Example Movie" \
  --grab-top --yes --allow-incomplete > "${WORK}/out"; rc=$?
assert "a dead warning pipe still aborts a requested grab before POST" \
  bash -c "[[ ${rc} -eq 141 ]] && ! grep -q '^POST	' '${REQLOG}'"
# A configuration error whose ERROR MESSAGE hits a dead stderr pipe must keep
# exit 2 even when rendering the diagnostic raises BrokenPipeError.
PROWLARR_API_KEY="testkey123" PROWLARR_APP_URL="http://127.0.0.1:${PORT}" \
  python3 "${TESTS_DIR}/support/cli_closed_pipe.py" stderr "${SCRIPT}" movie --list-only; rc=$?
assert "a config error with a dead stderr pipe still exits 2" \
  bash -c "[[ ${rc} -eq 2 ]]"

stop_fake

# ── A failing grab is reported, not swallowed ────────────────────────────
start_fake 1   # FAKE_GRAB_FAIL -> 400
run_ft "movie" --grab-top --yes </dev/null; rc=$?
assert "a rejected grab exits non-zero" bash -c "[[ ${rc} -ne 0 ]]"
assert "a rejected grab distinguishes HTTP 400 from an unknown outcome and keeps the download-client hint" \
  bash -c "grep -q 'Prowlarr rejected the grab (HTTP 400)' '${WORK}/err' \
    && grep -q 'enabled Download Client' '${WORK}/err' \
    && ! grep -q 'check Prowlarr history' '${WORK}/err'"
stop_fake

# Prowlarr 404s a grab whose guid fell out of its ~30-minute search cache —
# a reachable path in a long interactive session. The hint must say to
# search again, not send the user chasing PROWLARR_URL config.
start_fake 404
run_ft "movie" --grab-top --yes </dev/null; rc=$?
assert "an expired grab (404) explains re-searching, not URL config" \
  bash -c "[[ ${rc} -ne 0 ]] && grep -q 'search again' '${WORK}/err' \
    && ! grep -q 'PROWLARR_URL' '${WORK}/err'"
stop_fake

# ── "Already in library" flag ────────────────────────────────────────────
# The movie-library overlay: a release whose title contains a FileBot-canonical
# "Title (Year)" folder name from the library is flagged — warn-only, never a
# block. The fixture library also exercises the indexing filters: a yearless
# folder and a plain file must not become entries, so the "2 titles" count
# below pins both exclusions at once.
LIBFIX="${WORK}/library"
mkdir -p "${LIBFIX}/Movie (2012)" "${LIBFIX}/Unrelated Film (1999)" \
  "${LIBFIX}/NoYearFolder"
touch "${LIBFIX}/Stray File (2012)"

start_fake
TROVA_MOVIES_DIR="${LIBFIX}" run_ft "movie" --show 10 </dev/null; rc=$?
assert "library: a flagged listing still exits 0" bash -c "[[ ${rc} -eq 0 ]]"
assert "library: the In lib column appears" grep -q "In lib" "${WORK}/out"
assert "library: the summary counts the matches" \
  grep -q "already in library" "${WORK}/out"
assert "library: 2 films indexed (plain file and yearless folder excluded)" \
  bash -c "grep -q 'library 2 films' '${WORK}/out'"

TROVA_MOVIES_DIR="${LIBFIX}" run_ft "movie" --json --show 10 </dev/null
assert "library: --json flags a matching release with its folder name" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'GOOD' in r['title']][0]
sys.exit(0 if row['inLibrary'] and row['libraryMatch'] == 'Movie (2012)' else 1)\" '${WORK}/out'"
assert "library: --json leaves a non-matching release unflagged" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'EVIL' in r['title']][0]
sys.exit(0 if not row['inLibrary'] and row['libraryMatch'] is None else 1)\" '${WORK}/out'"

# Shared TOML config applies only when the matching environment variable or
# CLI flag is absent. Give this fixture its own XDG root, with no API key.
DEFAULTS_XDG="${WORK}/shared-config"
mkdir -p "${DEFAULTS_XDG}/trova"
DEFAULTS_CFG="${DEFAULTS_XDG}/trova/config.toml"
printf '%s\n' '[library]' "movies_dir = \"${LIBFIX}\"" "tv_dir = \"${WORK}/absent-tv\"" \
  '[defaults]' 'min_seeders = 90' 'max_size = "2G"' 'resolution = ["720p"]' \
  'categories = ["movies"]' > "${DEFAULTS_CFG}"
chmod 644 "${DEFAULTS_CFG}"
: > "${REQLOG}"
env -u TROVA_MOVIES_DIR -u TROVA_TV_DIR \
  XDG_CONFIG_HOME="${DEFAULTS_XDG}" \
  PROWLARR_URL="http://127.0.0.1:${PORT}" PROWLARR_API_KEY="testkey123" \
  "${SCRIPT}" movie --json > "${WORK}/out" 2> "${WORK}/err" </dev/null
assert "config: CLI filters with TOML defaults and marks a TOML library match" \
  python3 -c 'import json,sys; rows=json.load(open(sys.argv[1])); assert [(r["title"], r["libraryMatch"]) for r in rows] == [("Movie.2012.720p.SECOND", "Movie (2012)")]' "${WORK}/out"
assert "config: CLI sends TOML categories and warns on a missing TOML root" \
  bash -c "grep -q 'categories=2000' '${REQLOG}' && grep -q 'TV library check skipped' '${WORK}/err'"

: > "${REQLOG}"
XDG_CONFIG_HOME="${DEFAULTS_XDG}" \
  TROVA_MOVIES_DIR="${WORK}/hermetic-library" TROVA_TV_DIR="" \
  run_ft movie --json -s 0 -S 4G --resolution 1080p -c tv </dev/null
assert "config: CLI flags override TOML filters, and env overrides the TOML movie root" \
  python3 -c 'import json,sys; rows={r["title"]: r for r in json.load(open(sys.argv[1]))}; assert rows["Movie.2012.1080p.GOOD"]["libraryMatch"] is None; assert "Movie.2012.720p.SECOND" not in rows' "${WORK}/out"
assert "config: explicit CLI categories win and empty env silently disables the TOML TV root" \
  bash -c "grep -q 'categories=5000' '${REQLOG}' && [[ ! -s '${WORK}/err' ]]"

printf '[defaults]\nprotocol = "invalid"\n' > "${DEFAULTS_CFG}"
: > "${REQLOG}"
XDG_CONFIG_HOME="${DEFAULTS_XDG}" run_ft movie --protocol torrent --json </dev/null; rc=$?
assert "config: invalid defaults fail closed with exit 2 even if a CLI flag would override them" \
  bash -c "[[ ${rc} -eq 2 && ! -s '${REQLOG}' ]] && grep -q 'defaults.protocol:' '${WORK}/err'"

# Precision over recall: a false "in lib" flag is worse than a missed one, so
# a partial token ("Mov"), the wrong year, and the right words in the wrong
# order (title token not immediately followed by the year) all stay unflagged
# against the Movie.2012.* fixture titles.
for fixture in "Mov (2012)" "Movie (2019)" "GOOD (2012)"; do
  rm -rf "${WORK}/library-neg"
  mkdir -p "${WORK}/library-neg/${fixture}"
  TROVA_MOVIES_DIR="${WORK}/library-neg" run_ft "movie" --show 10 </dev/null
  assert "library: '${fixture}' does not falsely flag Movie.2012.*" \
    bash -c "! grep -q 'already in library' '${WORK}/out'"
done

# An EXPLICITLY configured missing dir warns (a typo'd path must not silently
# disable the check), but stays non-fatal — the search is the job.
TROVA_MOVIES_DIR="${WORK}/absent-library" run_ft "movie" --show 5 </dev/null; rc=$?
assert "library: an explicitly configured missing dir warns" \
  bash -c "grep -q 'library check skipped' '${WORK}/err'"
assert "library: a missing dir is non-fatal and unflagged" \
  bash -c "[[ ${rc} -eq 0 ]] && ! grep -q 'In lib' '${WORK}/out'"

# An empty value disables the check outright: no scan, no filters segment,
# no warning. BOTH roots are emptied here because the filters line carries one
# shared "library …" segment — leaving the TV root pointed at its (existing,
# empty) fixture would still print "library 0 episodes" and the grep below
# would be asserting the wrong thing.
TROVA_MOVIES_DIR="" TROVA_TV_DIR="" run_ft "movie" --show 5 </dev/null; rc=$?
assert "library: empty library env vars disable the checks silently" \
  bash -c "[[ ${rc} -eq 0 ]] && ! grep -q 'library' '${WORK}/out' \
    && [[ ! -s '${WORK}/err' ]]"

# macOS stores folder names DECOMPOSED (NFD) while indexers emit precomposed
# (NFC) titles — without NFC normalization the Amélie folder tokenizes as
# ["ame", "lie"] (a combining mark is not a word character) and can never
# match its release.
LIBNFD="${WORK}/library-nfd"
mkdir -p "${LIBNFD}/$(printf 'Ame\xcc\x81lie (2012)')"
TROVA_MOVIES_DIR="${LIBNFD}" run_ft "movie" --json --show 10 </dev/null
assert "library: an NFD folder matches its NFC release title" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'REMUX' in r['title']][0]
sys.exit(0 if row['inLibrary'] else 1)\" '${WORK}/out'"

# An unresolvable ~user must exit 2 under the documented configuration-error
# contract, not escape Path.expanduser() as a RuntimeError traceback —
# FindTorrentError subclasses RuntimeError, but not the other way around.
TROVA_MOVIES_DIR="~no-such-user-xyz/movies" run_ft "movie" --show 5 </dev/null; rc=$?
assert "library: an unresolvable ~user exits 2 (config-error contract)" \
  bash -c "[[ ${rc} -eq 2 ]]"
assert "library: the ~user failure names the knob, no traceback" \
  bash -c "grep -q 'TROVA_MOVIES_DIR' '${WORK}/err' \
    && ! grep -q 'Traceback' '${WORK}/err'"

# The confirmation screen is where the warning earns its keep: the user must
# see WHICH library folder matched before approving — and the flag must not
# block the grab, since re-grabbing a quality upgrade is legitimate.
: > "${REQLOG}"
TROVA_MOVIES_DIR="${LIBFIX}" run_ft "movie" --grab 1 --yes </dev/null; rc=$?
assert "library: the confirmation names the matching library folder" \
  bash -c "grep -q 'in library: Movie (2012)' '${WORK}/out'"
assert "library: the flag warns without blocking the grab" \
  bash -c "[[ ${rc} -eq 0 ]] && [[ \$(grep -c '^POST	' '${REQLOG}') -eq 1 ]]"

# ── The TV overlay: episode-level "already in library" ───────────────────
# Movies match library-name-in-release-name and parse nothing. Episodes cannot:
# "S01E01" carries the identity, so the release title IS parsed. The fixture
# covers every shape the real library actually contains — an organised season
# folder, a multi-episode file, an episode loose in the series dir, and a
# non-video file that must not become an entry.
TVFIX="${WORK}/tv-library"
mkdir -p "${TVFIX}/Fixture Show/Season 01" "${TVFIX}/Fixture Show/Season 02" \
  "${TVFIX}/Fixture Show/Screens" "${TVFIX}/Loose Show"
touch "${TVFIX}/Fixture Show/Season 01/Fixture Show - S01E01.mkv"
touch "${TVFIX}/Fixture Show/Season 02/Fixture Show - S02E01-E02.mkv"
touch "${TVFIX}/Loose Show/Loose Show - S01E01.mkv"
# Neither of these is an episode: a non-video file that happens to be named
# like one, and a video whose name carries no marker at all.
touch "${TVFIX}/Fixture Show/Screens/Fixture Show - S01E05.jpg"
touch "${TVFIX}/Fixture Show/Season 01/behind the scenes.mkv"
# A real episode-named VIDEO one level below the season level. Extras buried
# this deep must not claim episode ownership.
mkdir -p "${TVFIX}/Fixture Show/Screens/Archive"
touch "${TVFIX}/Fixture Show/Screens/Archive/Fixture Show - S09E09.mkv"
# A GAPPED enumeration: this file holds E04 and E06, not E05. Indexing must
# take it literally — the match side reads a run inclusively, and reusing that
# here would invent ownership of E05, which is not on disk.
touch "${TVFIX}/Fixture Show/Season 01/Fixture Show - S01E04E06.mkv"
# The trailing-ambiguity guard exists on BOTH sides, and every fixture above
# has a clean marker — so these two exercise the INDEX side specifically.
# A part letter must not be indexed as its base episode...
mkdir -p "${TVFIX}/Part Show/Season 01"
touch "${TVFIX}/Part Show/Season 01/Part Show - S01E01A.mkv"
# ...while a version token is a complete marker and must still index, which is
# what stops the guard from being widened into suppressing real files.
mkdir -p "${TVFIX}/Ver Show/Season 01"
touch "${TVFIX}/Ver Show/Season 01/Ver Show - S01E01v2.mkv"

# A video suffix alone is not ownership: reject broken links and special files,
# but retain a symlink to an existing regular video.
LINKFIX="${WORK}/tv-links"
mkdir -p "${LINKFIX}/Fixture Show"
touch "${WORK}/real-video.mkv"
ln -s "${WORK}/real-video.mkv" "${LINKFIX}/Fixture Show/Fixture Show S01E01.mkv"
ln -s "${WORK}/missing-video.mkv" "${LINKFIX}/Fixture Show/Fixture Show S01E09.mkv"
mkfifo "${LINKFIX}/Fixture Show/Fixture Show S01E05.mkv"
TROVA_TV_DIR="${LINKFIX}" run_ft tvfixture --json --show 30 </dev/null
assert "tv: only existing regular videos count as owned, including valid symlinks" \
  python3 -c 'import json,sys; rows=json.load(open(sys.argv[1])); owned={r["libraryMatch"] for r in rows if r["inLibrary"]}; assert owned == {"Fixture Show - S01E01"}' "${WORK}/out"

# The movie overlay is disabled for this run only, so the filters segment is
# exactly the TV one. Left enabled it reads "library 0 films + 7 episodes" —
# the suite-wide hermetic movie fixture exists and is empty — and the count
# assertion below would be matching a substring of a two-part segment.
TROVA_MOVIES_DIR="" TROVA_TV_DIR="${TVFIX}" \
  run_ft "tvfixture" --show 30 </dev/null; rc=$?
assert "tv: a flagged episode listing still exits 0" bash -c "[[ ${rc} -eq 0 ]]"
assert "tv: the In lib column appears for episodes" grep -q "In lib" "${WORK}/out"
# 7 = S01E01 + both halves of the S02E01-E02 range file + the loose S01E01 +
# E04 and E06 from the GAPPED S01E04E06 file (E05 deliberately absent) + the
# version-token "Ver Show - S01E01v2". The part-letter "Part Show - S01E01A"
# contributes nothing, which is the index-side guard doing its job. The
# .jpg, the marker-less .mkv and the depth-3 extras file are all excluded, so
# this one count pins every exclusion, the range expansion, and the literal
# reading of an enumeration at once.
assert "tv: 7 episodes indexed (non-video and marker-less files excluded)" \
  bash -c "grep -q 'library 7 episodes' '${WORK}/out'"

TROVA_TV_DIR="${TVFIX}" run_ft "tvfixture" --json --show 30 </dev/null
assert "tv: --json flags an owned episode with its library label" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'Fixture Show S01E01' in r['title']][0]
sys.exit(0 if row['inLibrary'] and row['libraryMatch'] == 'Fixture Show - S01E01' else 1)\" '${WORK}/out'"
# The load-bearing one: matching is episode-level, not series-level. Owning
# S01E01 must not flag S01E09 of the same series.
assert "tv: an episode NOT on disk stays unflagged even when the series is" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'Fixture Show S01E09' in r['title']][0]
sys.exit(0 if not row['inLibrary'] and row['libraryMatch'] is None else 1)\" '${WORK}/out'"
assert "tv: the second half of a multi-episode file is indexed" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'Fixture Show S02E02' in r['title']][0]
sys.exit(0 if row['inLibrary'] and row['libraryMatch'] == 'Fixture Show - S02E02' else 1)\" '${WORK}/out'"
assert "tv: an episode loose in the series dir (no season folder) is indexed" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'Loose Show S01E01' in r['title']][0]
sys.exit(0 if row['inLibrary'] else 1)\" '${WORK}/out'"
assert "tv: a series absent from the library stays unflagged" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'Absent Show' in r['title']][0]
sys.exit(0 if not row['inLibrary'] else 1)\" '${WORK}/out'"
# Precision over recall, same rule as the movie overlay: the tokens before the
# marker must equal the series EXACTLY, so a longer name ending in a library
# series must not flag.
assert "tv: 'The Fixture Show' does not falsely flag against 'Fixture Show'" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'The Fixture Show' in r['title']][0]
sys.exit(0 if not row['inLibrary'] else 1)\" '${WORK}/out'"
# Ownership of a multi-episode release requires every episode, not just
# the first; a partially owned pack must remain unflagged.
assert "tv: a multi-episode release covering an unowned episode stays unflagged" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'S01E01-E02' in r['title']][0]
sys.exit(0 if not row['inLibrary'] else 1)\" '${WORK}/out'"
assert "tv: a multi-episode release fully on disk flags with the whole range" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'S02E01-E02' in r['title']][0]
sys.exit(0 if row['libraryMatch'] == 'Fixture Show - S02E01-E02' else 1)\" '${WORK}/out'"
# A deep extras file must not flag an episode absent from the seasons.
assert "tv: an episode-named video below the season level is not indexed" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'S09E09' in r['title']][0]
sys.exit(0 if not row['inLibrary'] else 1)\" '${WORK}/out'"
# Consume the complete three-episode marker in both spellings and the
# bare-number shorthand; the third episode is absent.
for probe in "S02E01E02E03" "S02E01-E02-E03" "S01E01-02"; do
  assert "tv: '${probe}' is not flagged while it covers an unowned episode" \
    bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if '${probe}' in r['title']][0]
sys.exit(0 if not row['inLibrary'] else 1)\" '${WORK}/out'"
done
# Index enumerations literally: "S01E04E06" does not contain E05.
# The match side's inclusive reading must not invent library ownership.
assert "tv: a gapped library filename does not invent the episode between" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'S01E05' in r['title']][0]
sys.exit(0 if not row['inLibrary'] else 1)\" '${WORK}/out'"
assert "tv: both ends of that gapped file are still indexed" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'S01E06' in r['title']][0]
sys.exit(0 if row['inLibrary'] else 1)\" '${WORK}/out'"
# Two full markers cannot establish ownership from the first alone.
assert "tv: a release carrying two separate markers is not flagged" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'S01E01.S01E09' in r['title']][0]
sys.exit(0 if not row['inLibrary'] else 1)\" '${WORK}/out'"
# Episode-like content flush against the marker makes the run ambiguous;
# its episode list cannot establish ownership.
for probe in "S01E01-02x265-GRP" "S01E0012"; do
  assert "tv: '${probe}' is not flagged on a partially-read marker" \
    bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if '${probe}' in r['title']][0]
sys.exit(0 if not row['inLibrary'] else 1)\" '${WORK}/out'"
done
# The guard must not fire on a COMPLETE marker followed by ordinary release
# junk — a separator first is the normal case (" 1080p", ".1080p", "-GRP").
assert "tv: a complete marker followed by normal junk still flags" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if r['title'].startswith('Fixture Show S01E01 1080p')][0]
sys.exit(0 if row['inLibrary'] else 1)\" '${WORK}/out'"
# A sub-episode part letter is different content, so S01E01 on
# disk must not answer for S01E01B.
assert "tv: a sub-episode part letter is not answered by the base episode" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'S01E01B' in r['title']][0]
sys.exit(0 if not row['inLibrary'] else 1)\" '${WORK}/out'"
# The other half of that rule, pinned separately: a letter followed by a digit
# is a version or codec token, not a part marker, and must still match. Without
# it the guard would quietly start suppressing real matches.
assert "tv: a version token after the marker still flags" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'S01E01v2' in r['title']][0]
sys.exit(0 if row['inLibrary'] else 1)\" '${WORK}/out'"
# Exercise the library-side guard: a part-letter file must not be indexed
# as its base episode, while a version-token file must still be indexed.
assert "tv: a part-letter library file is not indexed as its base episode" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if r['title'].startswith('Part Show S01E01 ')][0]
sys.exit(0 if not row['inLibrary'] else 1)\" '${WORK}/out'"
assert "tv: a version-token library file is still indexed" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if r['title'].startswith('Ver Show S01E01 ')][0]
sys.exit(0 if row['inLibrary'] else 1)\" '${WORK}/out'"

# An episode miss must not fall through to a same-named movie folder.
# Use a separate movie fixture to preserve the shared LIBFIX counts.
MOVFIX_TV="${WORK}/movies-for-tv"
mkdir -p "${MOVFIX_TV}/Fixture Show (2024)"
TROVA_MOVIES_DIR="${MOVFIX_TV}" TROVA_TV_DIR="${TVFIX}" \
  run_ft "tvfixture" --json --show 30 </dev/null
assert "tv: an episode-shaped release never falls back to a same-named film" \
  bash -c "python3 -c \"
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if 'Fixture Show 2024 S01E09' in r['title']][0]
sys.exit(0 if not row['inLibrary'] else 1)\" '${WORK}/out'"
# The same film fixture still flags a genuine FILM release, so the guard above
# suppresses only the episode-shaped path rather than the movie overlay itself.
TROVA_MOVIES_DIR="${LIBFIX}" TROVA_TV_DIR="${TVFIX}" \
  run_ft movie --json --show 10 </dev/null
assert "tv: the movie overlay still works for a non-episode release" \
  python3 -c '
import json, sys
rows = json.load(open(sys.argv[1]))
row = [r for r in rows if "GOOD" in r["title"]][0]
sys.exit(0 if row["libraryMatch"] == "Movie (2012)" else 1)' "${WORK}/out"

# Both overlays active at once: one shared filters segment reports each.
TROVA_MOVIES_DIR="${LIBFIX}" TROVA_TV_DIR="${TVFIX}" \
  run_ft "tvfixture" --show 30 </dev/null
assert "tv: the filters line reports both overlays together" \
  bash -c "grep -q 'library 2 films + 7 episodes' '${WORK}/out'"

# Same contract as the movie root: an explicit missing path warns and names the
# TV side specifically, but never aborts the search.
TROVA_TV_DIR="${WORK}/absent-tv" run_ft "tvfixture" --show 5 </dev/null; rc=$?
assert "tv: an explicitly configured missing dir warns and names TV" \
  bash -c "grep -q 'TV library check skipped' '${WORK}/err'"
assert "tv: a missing dir is non-fatal and unflagged" \
  bash -c "[[ ${rc} -eq 0 ]] && ! grep -q 'In lib' '${WORK}/out'"

TROVA_TV_DIR="" run_ft "tvfixture" --show 5 </dev/null; rc=$?
assert "tv: an empty TROVA_TV_DIR disables the episode check silently" \
  bash -c "[[ ${rc} -eq 0 ]] && ! grep -q 'episodes' '${WORK}/out' \
    && [[ ! -s '${WORK}/err' ]]"

# The confirmation is where the flag earns its keep — the user must see WHICH
# episode matched before approving, and it must not block the grab.
: > "${REQLOG}"
TROVA_TV_DIR="${TVFIX}" run_ft "tvfixture" --grab 1 --yes </dev/null; rc=$?
assert "tv: the confirmation names the matching episode" \
  bash -c "grep -q 'in library: Fixture Show - S01E01' '${WORK}/out'"
assert "tv: the episode flag warns without blocking the grab" \
  bash -c "[[ ${rc} -eq 0 ]] && [[ \$(grep -c '^POST	' '${REQLOG}') -eq 1 ]]"

# ── English-only: opt-in CLI view, including selection and JSON metadata ──
run_ft subtitlefixture --english-only --json </dev/null
assert "language: subtitle-only tags stay visible without suppressing English" \
  python3 -c 'import json,sys; rows={r["infoHash"]:r["languages"] for r in json.load(open(sys.argv[1]))}; assert rows == {"VOSTFR":[], "SUBFRENCH":[], "NORDIC.Subs":[], "ITA.Subs":[], "ENG.SUB.ITA":["English"], "SUB.ITA":[], "ENG.VOSTFR":["English"]}' "${WORK}/out"
run_ft languagefixture --list-only </dev/null
assert "language: CLI shows foreign audio with English subtitles by default" \
  grep -Fq 'Sub.ITA.ENG' "${WORK}/out"
run_ft languagefixture --english-only --list-only </dev/null; rc=$?
assert "language: opt-in hides foreign audio despite English subtitles" \
  bash -c "[[ ${rc} -eq 0 ]] && ! grep -Fq 'Sub.ITA.ENG' '${WORK}/out' \
    && grep -q '^1 foreign language hidden' '${WORK}/out'"
run_ft languagefixture --json </dev/null
assert "language: JSON lists named audio with foreign-only audio demoted by default" \
  python3 -c 'import json,sys; rows={r["infoHash"]:r["languages"] for r in json.load(open(sys.argv[1]))}; assert next(iter(rows)) == "LANGEN"; assert rows == {"LANGHI":["Italian"], "LANGEN":["English","Italian"], "LANGMULTI":[], "LANGDUAL":[], "LANGNONE":[]}' "${WORK}/out"
run_ft languagefixture --sort quality --json </dev/null
assert "language: explicit quality sort overrides the audio preference" \
  python3 -c 'import json,sys; assert json.load(open(sys.argv[1]))[0]["infoHash"] == "LANGHI"' "${WORK}/out"
run_ft languagefixture --english-only --json </dev/null
assert "language: English-only JSON excludes foreign releases too" \
  python3 -c 'import json,sys; rows=json.load(open(sys.argv[1])); assert len(rows)==4 and all(r["infoHash"] != "LANGHI" for r in rows)' "${WORK}/out"
: > "${REQLOG}"
run_ft languagefixture --english-only --grab-top --yes </dev/null; rc=$?
assert "language: grab-top skips a higher-quality foreign release" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q '^POSTVAL.*guid=magnet:?xt=urn:btih:LANGEN|indexerId=1$' '${REQLOG}' \
    && ! grep -q '^POSTVAL.*LANGHI' '${REQLOG}'"
: > "${REQLOG}"
run_ft languagefixture --english-only --grab 1-4 --yes </dev/null; rc=$?
assert "language: explicit grabs use only the filtered table" \
  bash -c "[[ ${rc} -eq 0 ]] && [[ \$(grep -c '^POSTVAL' '${REQLOG}') -eq 4 ]] \
    && ! grep -q '^POSTVAL.*LANGHI' '${REQLOG}'"

# Resolution is an exact set, excludes unknowns, and precedes selection.
run_ft resolutionfixture --resolution 2160p,1080P,720p --list-only </dev/null; rc=$?
singular_resolution_ok=0
if [[ ${rc} -eq 0 ]] && grep -q '1 release at other resolutions hidden' "${WORK}/out" \
  && ! grep -q 'untagged' "${WORK}/out"; then
  singular_resolution_ok=1
fi
run_ft resolutionfixture --resolution 1080P --list-only </dev/null; rc=$?
assert "resolution: case-insensitive flag and singular/plural hidden counts" \
  bash -c "[[ ${singular_resolution_ok} -eq 1 && ${rc} -eq 0 ]] && grep -q '3 releases at other resolutions hidden' '${WORK}/out' && ! grep -q 'untagged' '${WORK}/out'"
run_ft resolutionfixture --resolution 2160p,1080p --json </dev/null
assert "resolution: JSON keeps the exact set" \
  python3 -c 'import json,sys; assert {r["infoHash"] for r in json.load(open(sys.argv[1]))} == {"R2160", "R1080"}' "${WORK}/out"
run_ft resolutionfixture --resolution 900p --list-only </dev/null; rc=$?
assert "resolution: invalid value is a usage error" \
  bash -c "[[ ${rc} -eq 2 ]] && grep -q -- '--resolution' '${WORK}/err'"
: > "${REQLOG}"
run_ft resolutionfixture --sort seeders --resolution 1080p --grab-top --yes </dev/null; rc=$?
assert "resolution: grab-top never grabs unknown or other resolution" \
  bash -c "[[ ${rc} -eq 0 ]] && [[ \$(grep -c '^POSTVAL' '${REQLOG}') -eq 1 ]] && grep -q '^POSTVAL.*guid=magnet:?xt=urn:btih:R1080|indexerId=1$' '${REQLOG}'"
: > "${REQLOG}"
run_ft resolutionfixture --resolution 1080p --grab 1 --yes </dev/null; rc=$?
assert "resolution: explicit grab uses displayed numbering" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q '^POSTVAL.*guid=magnet:?xt=urn:btih:R1080|indexerId=1$' '${REQLOG}'"

# Kind is opt-in, conservative for unknowns, and precedes selection.
run_ft kindfixture --json </dev/null
assert "kind: JSON identifies packs, episodes and unknowns" \
  python3 -c 'import json,sys; assert {r["infoHash"]:r["kind"] for r in json.load(open(sys.argv[1]))} == {"KEP":"episode", "KPACK":"pack", "KUNKNOWN":None, "KRUN":None}' "${WORK}/out"
run_ft kindfixture --kind packs --list-only </dev/null; rc=$?
assert "kind: packs hide episodes, count them and retain unknowns" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q '1 episode hidden' '${WORK}/out' && ! grep -q 'S01E05' '${WORK}/out' && grep -q 'Special' '${WORK}/out'"
run_ft kindfixture --kind episodes --json </dev/null
assert "kind: episodes hide packs but retain unknowns in JSON" \
  python3 -c 'import json,sys; assert {r["infoHash"] for r in json.load(open(sys.argv[1]))} == {"KEP", "KUNKNOWN", "KRUN"}' "${WORK}/out"
: > "${REQLOG}"
run_ft kindfixture --kind packs --grab-top --yes </dev/null; rc=$?
assert "kind: grab-top skips the episode quality winner" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q '^POSTVAL.*guid=magnet:?xt=urn:btih:KPACK|indexerId=1$' '${REQLOG}' && ! grep -q '^POSTVAL.*KEP' '${REQLOG}'"
: > "${REQLOG}"
run_ft kindfixture --kind packs --grab 1-3 --yes </dev/null; rc=$?
assert "kind: explicit grabs use the filtered numbering" \
  bash -c "[[ ${rc} -eq 0 ]] && [[ \$(grep -c '^POSTVAL' '${REQLOG}') -eq 3 ]] && grep -q '^POSTVAL.*KRUN' '${REQLOG}' && ! grep -q '^POSTVAL.*KEP' '${REQLOG}'"

# ── Suspect releases: archive tokens and unaired episodes ────────────────
# Even an explicit episode and a configured TVmaze endpoint require opt-in.
: > "${REQLOG}"
run_ft "VisionQuest S01E05" --json --show 30 </dev/null; rc=$?
assert "suspect: default settings send no show name and skip the unaired check" \
  bash -c "[[ ${rc} -eq 0 ]] && ! grep -q '^TVMAZE' '${REQLOG}' \
    && python3 -c \"
import json, sys
rows = {r['infoHash']: r['suspect'] for r in json.load(open(sys.argv[1]))}
assert rows['VQ03'] is None and rows['VQ01'] == 'archive'\" '${WORK}/out'"

XDG_CONFIG_HOME="${WORK}/airdates-on"
mkdir -p "${XDG_CONFIG_HOME}/trova"
printf 'airdates = true\n' > "${XDG_CONFIG_HOME}/trova/config.toml"
# A bare show name is a show once a release's series equals it, so the lookup
# starts from the rows; the fake TVmaze lists S01E05 as airing in 2999.
: > "${REQLOG}"
run_ft VisionQuest --show 30 </dev/null; rc=$?
assert "suspect: the table withholds archive-token and unaired rows" \
  bash -c "[[ ${rc} -eq 0 ]] && ! grep -q 'Firewall' '${WORK}/out' \
    && grep -q 'Rewind' '${WORK}/out' && grep -q 'S01E06' '${WORK}/out' \
    && grep -q 'S01E09' '${WORK}/out' && grep -q 'VisionQuest S01 720p' '${WORK}/out' \
    && grep -q 'Unzipped' '${WORK}/out'"
assert "suspect: one line counts what was hidden and names the flag" \
  bash -c "grep -q '^3 suspect releases hidden .* --include-suspect shows them' '${WORK}/out'"
assert "suspect: one keyless TVmaze lookup per search, for the show name" \
  bash -c "[[ \$(grep -c '^TVMAZE' '${REQLOG}') -eq 1 ]] \
    && grep -q '^TVMAZE		q=VisionQuest|embed=episodes$' '${REQLOG}'"

# A marker in the query starts the lookup with the search; --json keeps every
# row and says why each suspect looks fake.
run_ft "VisionQuest S01E05" --json --show 30 </dev/null
assert "suspect: --json includes suspects with a reason, null when clean" \
  bash -c "python3 -c \"
import json, sys
rows = {r['infoHash']: r['suspect'] for r in json.load(open(sys.argv[1]))}
sys.exit(0 if rows == {'VQ01': 'archive', 'VQ02': 'archive', 'VQ03': 'unaired',
    'VQ04': None, 'VQ06': None, 'VQ09': None, 'VQPK': None, 'VQUZ': None,
    'OS05': None, 'MS05': None} else 1)\" '${WORK}/out'"

run_ft VisionQuest --include-suspect --list-only --show 30 </dev/null
assert "suspect: --include-suspect lists them and counts them instead" \
  bash -c "grep -q 'Firewall' '${WORK}/out' \
    && grep -q '3 suspect (likely fake)' '${WORK}/out' \
    && ! grep -q 'suspect releases hidden' '${WORK}/out'"

# The suspects outrank every clean row (2160p): a scripted grab must skip them
# unless they were asked for.
: > "${REQLOG}"
run_ft VisionQuest --grab-top --yes </dev/null; rc=$?
assert "suspect: --grab-top skips suspects for the best clean release" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q '^POSTVAL	testkey123	guid=magnet:?xt=urn:btih:VQ04|indexerId=1$' '${REQLOG}'"
: > "${REQLOG}"
run_ft VisionQuest --include-suspect --grab-top --yes </dev/null; rc=$?
assert "suspect: --include-suspect lets a scripted grab take a suspect" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q '^POSTVAL	testkey123	guid=magnet:?xt=urn:btih:VQ03|indexerId=1$' '${REQLOG}'"

# TVmaze's best match is a different show: its schedule must flag nothing.
: > "${REQLOG}"
run_ft "Mismatch Show S01E05" --json --show 30 </dev/null; rc=$?
assert "suspect: a mismatched TVmaze show flags no episode" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q '^TVMAZE		q=Mismatch Show|embed=episodes$' '${REQLOG}' \
    && python3 -c \"
import json, sys
rows = {r['infoHash']: r['suspect'] for r in json.load(open(sys.argv[1]))}
sys.exit(0 if rows['MS05'] is None and rows['VQ03'] is None else 1)\" '${WORK}/out'"

# A failed lookup skips only the air-date check and warns on stderr.
run_ft "Outage Show S01E05" --json --show 30 </dev/null; rc=$?
assert "suspect: a TVmaze failure keeps the search and the archive check" \
  bash -c "[[ ${rc} -eq 0 ]] && python3 -c \"
import json, sys
rows = {r['infoHash']: r['suspect'] for r in json.load(open(sys.argv[1]))}
sys.exit(0 if rows['OS05'] is None and rows['VQ01'] == 'archive' else 1)\" '${WORK}/out'"
assert "suspect: a TVmaze failure warns that the air-date check was skipped" \
  grep -q 'warning:.*TVmaze.*air-date' "${WORK}/err"

# airdates = false in config.toml sends nothing to TVmaze; the archive-token
# check still flags, and the 2999 episode is no longer called unaired.
mkdir -p "${WORK}/airdates-off/trova"
printf 'airdates = false\n' > "${WORK}/airdates-off/trova/config.toml"
: > "${REQLOG}"
XDG_CONFIG_HOME="${WORK}/airdates-off" run_ft "VisionQuest S01E05" --json --show 30 </dev/null; rc=$?
assert "suspect: airdates = false skips TVmaze but keeps the archive check" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q '^GET' '${REQLOG}' && ! grep -q '^TVMAZE' '${REQLOG}' \
    && python3 -c \"
import json, sys
rows = {r['infoHash']: r['suspect'] for r in json.load(open(sys.argv[1]))}
sys.exit(0 if rows['VQ01'] == 'archive' and rows['VQ03'] is None else 1)\" '${WORK}/out'"

# A film query never reaches TVmaze: its rows name no series.
: > "${REQLOG}"
run_ft movie --list-only </dev/null
assert "suspect: a film query sends nothing to TVmaze" \
  bash -c "grep -q '^GET' '${REQLOG}' && ! grep -q '^TVMAZE' '${REQLOG}'"

# Shared schedule/library coverage reaches table, list and JSON without
# changing the JSON schema. Only S01E04 has aired in this synthetic schedule.
mkdir -p "${WORK}/coverage-tv/VisionQuest"
touch "${WORK}/coverage-tv/VisionQuest/VisionQuest S01E04.mkv"
TROVA_TV_DIR="${WORK}/coverage-tv" run_ft VisionQuest --list-only --show 30 </dev/null
assert "coverage: list distinguishes known aired, unknown dates, and next episode" \
  grep -q '^VisionQuest · 1 of 1 known aired · other dates unknown · next S01E05 2999-10-27' "${WORK}/out"
TROVA_TV_DIR="${WORK}/coverage-tv" run_ft VisionQuest --json --show 30 </dev/null
assert "coverage: JSON leaves mid-season packs unflagged with existing keys" \
  python3 -c 'import json,sys; rows={r["infoHash"]:r for r in json.load(open(sys.argv[1]))}; assert not rows["VQPK"]["inLibrary"] and rows["VQPK"]["libraryMatch"] is None' "${WORK}/out"
TROVA_TV_DIR="${WORK}/coverage-tv" XDG_CONFIG_HOME="${WORK}/airdates-off" run_ft VisionQuest --json --show 30 </dev/null
assert "coverage: disabling airdates leaves packs unflagged" \
  python3 -c 'import json,sys; rows={r["infoHash"]:r for r in json.load(open(sys.argv[1]))}; assert not rows["VQPK"]["inLibrary"] and rows["VQPK"]["libraryMatch"] is None' "${WORK}/out"
TROVA_TV_DIR="" run_ft VisionQuest --list-only --show 30 </dev/null
assert "coverage: no TV library means no show status" \
  bash -c "! grep -Eq 'library complete:|not in library ·|missing [0-9]:' '${WORK}/out'"

XDG_CONFIG_HOME="${FAKEHOME}"

# ── Browse: recent releases instead of a search ──────────────────────────
# The whole feature is "send an empty query with a category", so the REQUEST
# is what needs pinning — the displayed rows come from the fixture and would
# look identical if --browse silently fell back to searching for the word
# "browse".
: > "${REQLOG}"
run_ft --browse --categories movies --show 5 </dev/null; rc=$?
assert "--browse exits 0 with results" bash -c "[[ ${rc} -eq 0 ]]"
assert "--browse sends EXACTLY the categories/limit/query/type parameters" \
  bash -c "grep -q '^GETKEYS	testkey123	categories,indexerIds,limit,query,type$' '${REQLOG}'"
# Exact-match the whole canonical string, for the reason recorded on the search
# equivalent: substring greps are blind to values, and the value under test here
# IS the empty one. `categories=2000` also pins the movies alias resolution.
assert "--browse sends an EMPTY query alongside the resolved category" \
  bash -c "grep -q '^GETQS	testkey123	categories=2000&indexerIds=1&limit=400&query=&type=search$' '${REQLOG}'"
# The heading's two branches are mutually exclusive, so the positive check is
# also the guard against the empty-query render: falling through to the search
# heading would print an empty pair of quotes and no "recent releases" at all.
# Asserted positively on purpose — the negative form needs literal curly quotes,
# which shellcheck rejects as SC1111.
assert "--browse heads the table as recent releases, not a quoted query" \
  bash -c "grep -q 'recent releases' '${WORK}/out'"
# The design decision most likely to be "helpfully" reverted later: browse keeps
# the seeder default. Sorting a browse by newest surfaces the highest-VOLUME
# posters (anime batches under Movies, daily soaps under TV) rather than the
# releases anyone wants, so the default is load-bearing, not incidental.
assert "--browse keeps the default seeder sort rather than switching to newest" \
  bash -c "grep -q 'sort seeders' '${WORK}/out'"
# Browse is the likeliest way to grab something already owned — the user is
# looking at whatever is new, not searching with intent — so the read-only
# default matters at least as much here as on a search.
assert "--browse issues NO grab (no POST)" bash -c "! grep -q '^POST	' '${REQLOG}'"

# ── Quality rank (torrent search default) ───────────────────────────────
# The movie fixture's first row is already the quality winner, so it cannot
# catch a silent return to seeder order. This query exists for that.
: > "${REQLOG}"
run_ft "qualityfixture" --list-only </dev/null
assert "a torrent search defaults to sort quality" \
  bash -c "grep -q 'sort quality' '${WORK}/out'"
# Line numbers of the hash markers: the better release must be printed first.
_before() {
  awk -v hi="$1" -v lo="$2" 'index($0, hi){h=NR} index($0, lo){l=NR} END{exit !(h && l && h < l)}' "${WORK}/out"
}
assert "quality rank puts BluRay ahead of a better-seeded YTS encode" \
  _before MBLU MYTS
assert "quality rank puts a normal episode ahead of an implausibly small movie" \
  _before MEP MTINY
assert "quality rank puts DV+HDR ahead of Dolby Vision profile 5" \
  _before MDVH MP5
assert "quality rank puts H.264 ahead of a better-seeded XviD" \
  _before MH264 MXVID
assert "quality rank puts a genuine 2160p ahead of an AI upscale" \
  _before MDVH MUPS
assert "quality rank does not demote a film named Upscaled" \
  _before MNAME MUPS
_screener_last() {
  awk '
    index($0, "MBLU") || index($0, "MYTS") || index($0, "MEP") || index($0, "MTINY") || index($0, "MDVH") || index($0, "MP5") || index($0, "MH264") || index($0, "MXVID") || index($0, "MUPS") || index($0, "MNAME") { other=NR }
    index($0, "MSCR") { scr=NR }
    END { exit !(scr && other && scr > other) }
  ' "${WORK}/out"
}
assert "quality rank puts a screener last" _screener_last

: > "${REQLOG}"
run_ft "qualityfixture" --grab-top --yes </dev/null
assert "default --grab-top grabs the quality winner" \
  bash -c "grep -q 'sort quality' '${WORK}/out' && grep -q '^POSTVAL	testkey123	guid=magnet:?xt=urn:btih:QDV|indexerId=1$' '${REQLOG}'"

: > "${REQLOG}"
run_ft "qualityfixture" --sort seeders --grab-top --yes </dev/null
assert "--sort seeders still grabs the largest swarm, not the quality winner" \
  bash -c "grep -q 'sort seeders' '${WORK}/out' && grep -q '^POSTVAL	testkey123	guid=magnet:?xt=urn:btih:QSCR|indexerId=1$' '${REQLOG}'"
# --protocol any flips a SEARCH's default sort to newest. A browse must not
# follow it there: the episodic-flood problem is a property of who uploads most
# often, not of the protocol; --browse -p any must also rank by seeders.
run_ft --browse --categories movies --protocol any --show 5 </dev/null; rc=$?
assert "--browse -p any still defaults to seeders, not newest" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q 'sort seeders' '${WORK}/out'"
# The override has to stay an override: --sort is explicit user intent and wins.
run_ft --browse --categories movies --sort newest --show 5 </dev/null; rc=$?
assert "--browse still honours an explicit --sort newest" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q 'sort newest' '${WORK}/out'"
# A plain search under -p any keeps newest — the browse rule must not leak into
# the search path.
run_ft "movie" --protocol any --show 5 </dev/null; rc=$?
assert "a plain search under -p any is unaffected and still defaults to newest" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q 'sort newest' '${WORK}/out'"
# The other side of the same matrix: usenet reports no seeders, so a usenet-only
# browse keeps newest. Without this, widening the rule to "every browse sorts by
# seeders" would pass every other check here while silently ranking usenet rows
# by a column that is always "–".
run_ft --browse --categories movies --protocol usenet --show 5 </dev/null; rc=$?
assert "--browse -p usenet keeps newest, having no seeders to rank by" \
  bash -c "[[ ${rc} -eq 0 ]] && grep -q 'sort newest' '${WORK}/out'"

env -u PROWLARR_API_KEY -u PROWLARR_CONFIG_XML XDG_CONFIG_HOME="${WORK}/empty-config" \
  "${SCRIPT}" --browse --show 5 > "${WORK}/out" 2> "${WORK}/err" </dev/null; rc=$?
assert "--browse without --categories is a usage error" bash -c "[[ ${rc} -eq 2 ]]"
assert "--browse without --categories names --categories in the message" \
  bash -c "grep -q -- '--categories' '${WORK}/err'"

run_ft --browse --categories movies movie </dev/null; rc=$?
assert "--browse with query terms is a usage error" bash -c "[[ ${rc} -eq 2 ]]"

# An optional query for --browse must not make a bare invocation browse.
: > "${REQLOG}"
run_ft </dev/null; rc=$?
assert "a bare invocation is still a usage error, not an unbounded browse" \
  bash -c "[[ ${rc} -eq 2 ]] && ! grep -q '^GET	' '${REQLOG}'"
stop_fake

# These probes run the shipped orchestration from this same Cargo package.
# Each invocation must execute one exact test, not merely exit zero (as an
# unmatched libtest filter does). Keep the overlap and message order independent:
# the former uses a two-way rendezvous, the latter captures the real process.
assert "the library walk overlaps the Prowlarr search (rendezvous, not clock)" \
  run_cargo_test --lib cli::run::tests::scan_overlaps_search_and_warns_before_render
assert "library warnings reach the UI after the join and before the render" \
  run_cargo_test --test=cli_entrypoint_test search_and_scan_warnings_reach_the_terminal_before_the_first_result
assert "a failed search does not wait for a blocked library scan" \
  run_cargo_test --lib cli::run::tests::search_failure_does_not_wait_for_a_blocked_scan

# Still count all three behaviors independently; these use production HTTP
# orchestration with synthetic loopback indexers in tests/client_test.rs.
assert "fan-out: parallel indexer searches reach but never exceed the cap" \
  run_cargo_test --test=client_test fan_out_reaches_but_never_exceeds_the_cap_and_merges_in_target_order
assert "fan-out: an abandoned search never requests the queued indexers" \
  run_cargo_test --test=client_test cancelled_or_dropped_fan_outs_stop_queued_work
assert "fan-out: an already-cancelled search yields no answers or requests" \
  run_cargo_test --test=client_test an_already_cancelled_fan_out_sends_nothing

summary 298
