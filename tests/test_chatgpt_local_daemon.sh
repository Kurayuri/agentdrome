#!/usr/bin/env bash

set -u
set -o pipefail

readonly TEST_DIRECTORY=$(cd -- "$(dirname -- "$0")" && pwd -P)
readonly PROJECT_DIRECTORY=$(cd -- "$TEST_DIRECTORY/.." && pwd -P)
readonly LAUNCHER="$PROJECT_DIRECTORY/agentctl"
readonly MOCK_COMMAND="$TEST_DIRECTORY/fixtures/mock-chatgpt-daemon-command.sh"

failures=0
TEST_ROOT=$(mktemp -d "${TMPDIR:-/tmp}/chatgpt-daemon-test.XXXXXX") || exit 1
trap 'rm -rf -- "$TEST_ROOT"' EXIT

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    failures=$((failures + 1))
}

assert_contains() {
    local checked_file=$1
    local expected_text=$2
    local description=$3

    grep -F -- "$expected_text" "$checked_file" >/dev/null 2>&1 ||
        fail "$description (missing: $expected_text)"
}

assert_not_contains() {
    local checked_file=$1
    local unexpected_text=$2
    local description=$3

    if grep -F -- "$unexpected_text" "$checked_file" >/dev/null 2>&1; then
        fail "$description (unexpected: $unexpected_text)"
    fi
}

assert_count() {
    local checked_file=$1
    local expected_text=$2
    local expected_count=$3
    local description=$4
    local actual_count

    actual_count=$(grep -F -c -- "$expected_text" "$checked_file" 2>/dev/null || true)
    if [[ $actual_count -ne $expected_count ]]; then
        fail "$description (expected $expected_count, got $actual_count: $expected_text)"
    fi
}

setup_case() {
    local case_name=$1
    local include_bundled=$2
    local include_path_codex=$3

    CASE_DIRECTORY="$TEST_ROOT/$case_name"
    CASE_INSTALL_ROOT="$CASE_DIRECTORY/install"
    CASE_PATH_BIN="$CASE_DIRECTORY/path-bin"
    CASE_STATE="$CASE_DIRECTORY/state"
    CASE_LOG="$CASE_DIRECTORY/commands.log"
    CASE_OUTPUT="$CASE_DIRECTORY/output.log"

    mkdir -p -- "$CASE_INSTALL_ROOT/resources" "$CASE_PATH_BIN" "$CASE_STATE"
    cp -- "$MOCK_COMMAND" "$CASE_INSTALL_ROOT/codex-launcher"
    cp -- "$MOCK_COMMAND" "$CASE_INSTALL_ROOT/ChatGPT"
    chmod 0755 "$CASE_INSTALL_ROOT/codex-launcher" "$CASE_INSTALL_ROOT/ChatGPT"
    ln -s -- "$CASE_INSTALL_ROOT/codex-launcher" "$CASE_PATH_BIN/chatgpt"
    ln -s -- /usr/bin/python3 "$CASE_PATH_BIN/python3"
    ln -s -- /usr/bin/dirname "$CASE_PATH_BIN/dirname"
    ln -s -- /usr/bin/env "$CASE_PATH_BIN/env"
    ln -s -- /usr/bin/readlink "$CASE_PATH_BIN/readlink"
    ln -s -- /usr/bin/script "$CASE_PATH_BIN/script"
    ln -s -- /usr/bin/which "$CASE_PATH_BIN/which"

    if [[ $include_bundled == 1 ]]; then
        cp -- "$MOCK_COMMAND" "$CASE_INSTALL_ROOT/resources/codex"
        chmod 0755 "$CASE_INSTALL_ROOT/resources/codex"
    fi
    if [[ $include_path_codex == 1 ]]; then
        cp -- "$MOCK_COMMAND" "$CASE_PATH_BIN/codex"
        chmod 0755 "$CASE_PATH_BIN/codex"
    fi

    : >"$CASE_LOG"
    : >"$CASE_OUTPUT"

    MOCK_BUNDLED_PROBE_MODE=fail
    MOCK_BUNDLED_START_STATUS=1
    MOCK_BUNDLED_VERSION_STATUS=0
    MOCK_PATH_PROBE_MODE=fail
    MOCK_PATH_START_STATUS=1
    MOCK_PATH_VERSION_STATUS=0
}

run_noninteractive() {
    env \
        PATH="$CASE_PATH_BIN" \
        CHATGPT_DAEMON_TEST_LOG="$CASE_LOG" \
        MOCK_STATE_DIR="$CASE_STATE" \
        MOCK_BUNDLED_PROBE_MODE="$MOCK_BUNDLED_PROBE_MODE" \
        MOCK_BUNDLED_START_STATUS="$MOCK_BUNDLED_START_STATUS" \
        MOCK_BUNDLED_VERSION_STATUS="$MOCK_BUNDLED_VERSION_STATUS" \
        MOCK_PATH_PROBE_MODE="$MOCK_PATH_PROBE_MODE" \
        MOCK_PATH_START_STATUS="$MOCK_PATH_START_STATUS" \
        MOCK_PATH_VERSION_STATUS="$MOCK_PATH_VERSION_STATUS" \
        CODEX_CLI_PATH=/wrong/codex \
        CODEX_APP_SERVER_FORCE_CLI=1 \
        "$LAUNCHER" codex app start -- 'first argument' second >"$CASE_OUTPUT" 2>&1 </dev/null
    CASE_STATUS=$?
}

run_interactive() {
    local answer=$1
    local launcher_command

    printf -v launcher_command '%q codex app start -- %q' "$LAUNCHER" fallback_argument
    printf '%s\n' "$answer" |
        env \
            PATH="$CASE_PATH_BIN" \
            CHATGPT_DAEMON_TEST_LOG="$CASE_LOG" \
            MOCK_STATE_DIR="$CASE_STATE" \
            MOCK_BUNDLED_PROBE_MODE="$MOCK_BUNDLED_PROBE_MODE" \
            MOCK_BUNDLED_START_STATUS="$MOCK_BUNDLED_START_STATUS" \
            MOCK_BUNDLED_VERSION_STATUS="$MOCK_BUNDLED_VERSION_STATUS" \
            MOCK_PATH_PROBE_MODE="$MOCK_PATH_PROBE_MODE" \
            MOCK_PATH_START_STATUS="$MOCK_PATH_START_STATUS" \
            MOCK_PATH_VERSION_STATUS="$MOCK_PATH_VERSION_STATUS" \
            CODEX_CLI_PATH=/wrong/codex \
            CODEX_APP_SERVER_FORCE_CLI=1 \
            script -q -e -E never -c "$launcher_command" /dev/null >"$CASE_OUTPUT" 2>&1
    CASE_STATUS=$?
}

test_reuses_running_daemon() {
    setup_case reuse_running 1 1
    MOCK_BUNDLED_PROBE_MODE=running

    run_noninteractive

    [[ $CASE_STATUS -eq 0 ]] || fail "running daemon case should succeed (exit $CASE_STATUS)"
    assert_count "$CASE_LOG" 'bundled app-server daemon version' 1 'running daemon is probed once'
    assert_not_contains "$CASE_LOG" 'daemon start' 'running daemon is not started again'
    assert_not_contains "$CASE_LOG" 'path ' 'PATH Codex is not used when bundled probe succeeds'
    assert_contains "$CASE_LOG" 'chatgpt use_local=1 cli_path=unset force_cli=unset' 'ChatGPT receives daemon-only environment'
    assert_contains "$CASE_LOG" 'chatgpt arg=first argument' 'first ChatGPT argument is preserved'
    assert_contains "$CASE_LOG" 'chatgpt arg=second' 'second ChatGPT argument is preserved'
    assert_contains "$CASE_OUTPUT" 'Running Unix-socket app-server found:' 'running socket details are announced'
    assert_contains "$CASE_OUTPUT" '"socketPath":"/mock/app-server-control.sock"' 'socket path is printed'
}

test_starts_with_bundled_codex() {
    setup_case bundled_start 1 1
    MOCK_BUNDLED_PROBE_MODE=after-start
    MOCK_BUNDLED_START_STATUS=0

    run_noninteractive

    [[ $CASE_STATUS -eq 0 ]] || fail "bundled start case should succeed (exit $CASE_STATUS)"
    assert_count "$CASE_LOG" 'bundled app-server daemon version' 2 'bundled daemon is probed before and after start'
    assert_count "$CASE_LOG" 'bundled app-server daemon start' 1 'bundled daemon starts once'
    assert_not_contains "$CASE_LOG" 'path ' 'PATH Codex is not used after bundled success'
    assert_contains "$CASE_LOG" 'chatgpt use_local=1' 'ChatGPT starts after bundled daemon verification'
}

test_falls_back_to_confirmed_path_codex() {
    setup_case path_fallback 1 1
    MOCK_BUNDLED_PROBE_MODE=fail
    MOCK_BUNDLED_START_STATUS=7
    MOCK_PATH_PROBE_MODE=after-start
    MOCK_PATH_START_STATUS=0

    run_interactive y

    [[ $CASE_STATUS -eq 0 ]] || fail "confirmed PATH fallback should succeed (exit $CASE_STATUS)"
    assert_contains "$CASE_OUTPUT" "Codex found in PATH: $CASE_PATH_BIN/codex" 'PATH Codex real path is shown'
    assert_contains "$CASE_OUTPUT" 'Codex version: codex-cli mock-path' 'PATH Codex version is shown'
    assert_contains "$CASE_OUTPUT" 'Use this PATH Codex' 'PATH Codex confirmation is requested'
    assert_count "$CASE_LOG" 'bundled app-server daemon start' 1 'bundled start is attempted first'
    assert_count "$CASE_LOG" 'path --version' 1 'PATH Codex version is checked once'
    assert_count "$CASE_LOG" 'path app-server daemon version' 2 'PATH daemon is probed before and after start'
    assert_count "$CASE_LOG" 'path app-server daemon start' 1 'confirmed PATH Codex starts once'
    assert_contains "$CASE_LOG" 'chatgpt use_local=1 cli_path=unset force_cli=unset' 'ChatGPT starts with cleaned environment after fallback'
}

test_reuses_daemon_through_confirmed_path_codex() {
    setup_case path_reuse 0 1
    MOCK_PATH_PROBE_MODE=running

    run_interactive y

    [[ $CASE_STATUS -eq 0 ]] || fail "confirmed PATH reuse should succeed (exit $CASE_STATUS)"
    assert_count "$CASE_LOG" 'path --version' 1 'PATH Codex identity is shown before reuse'
    assert_count "$CASE_LOG" 'path app-server daemon version' 1 'PATH Codex probes the running daemon once'
    assert_not_contains "$CASE_LOG" 'daemon start' 'responsive daemon is not started through PATH Codex'
    assert_contains "$CASE_LOG" 'chatgpt use_local=1' 'ChatGPT starts after PATH daemon reuse'
}

test_refuses_path_codex_without_tty() {
    setup_case no_tty 0 1

    run_noninteractive

    [[ $CASE_STATUS -eq 1 ]] || fail "non-TTY fallback should exit 1 (exit $CASE_STATUS)"
    assert_contains "$CASE_OUTPUT" 'Cannot confirm PATH Codex without an interactive terminal' 'non-TTY refusal is explained'
    assert_count "$CASE_LOG" 'path --version' 1 'PATH version is shown before confirmation refusal'
    assert_not_contains "$CASE_LOG" 'path app-server' 'unconfirmed PATH Codex does not manage daemon'
    assert_not_contains "$CASE_LOG" 'chatgpt ' 'ChatGPT does not launch without confirmation'
}

test_refuses_declined_path_codex() {
    setup_case declined 0 1

    run_interactive n

    [[ $CASE_STATUS -eq 1 ]] || fail "declined PATH fallback should exit 1 (exit $CASE_STATUS)"
    assert_contains "$CASE_OUTPUT" 'PATH Codex was not confirmed' 'declined confirmation is explained'
    assert_not_contains "$CASE_LOG" 'path app-server' 'declined PATH Codex does not manage daemon'
    assert_not_contains "$CASE_LOG" 'chatgpt ' 'ChatGPT does not launch after decline'
}

test_reports_missing_codex() {
    setup_case missing_codex 0 0

    run_noninteractive

    [[ $CASE_STATUS -eq 127 ]] || fail "missing Codex should exit 127 (exit $CASE_STATUS)"
    assert_contains "$CASE_OUTPUT" 'Bundled Codex executable not found:' 'missing bundled Codex is reported'
    assert_contains "$CASE_OUTPUT" 'codex command not found in PATH' 'missing PATH Codex is reported'
    assert_not_contains "$CASE_LOG" 'chatgpt ' 'ChatGPT does not launch without Codex'
}

test_rejects_unusable_started_daemon() {
    setup_case unusable_daemon 1 1
    MOCK_BUNDLED_PROBE_MODE=fail
    MOCK_BUNDLED_START_STATUS=1
    MOCK_PATH_PROBE_MODE=fail
    MOCK_PATH_START_STATUS=0

    run_interactive y

    [[ $CASE_STATUS -eq 1 ]] || fail "unusable started daemon should exit 1 (exit $CASE_STATUS)"
    assert_contains "$CASE_OUTPUT" 'start command succeeded, but its Unix socket is not usable' 'post-start probe failure is explained'
    assert_contains "$CASE_OUTPUT" 'PATH Codex could not make a reusable local daemon available' 'final failure is reported'
    assert_not_contains "$CASE_LOG" 'chatgpt ' 'ChatGPT does not launch after failed verification'
}

test_reuses_running_daemon
test_starts_with_bundled_codex
test_falls_back_to_confirmed_path_codex
test_reuses_daemon_through_confirmed_path_codex
test_refuses_path_codex_without_tty
test_refuses_declined_path_codex
test_reports_missing_codex
test_rejects_unusable_started_daemon

if [[ $failures -ne 0 ]]; then
    printf '%s\n' "$failures test assertion(s) failed" >&2
    exit 1
fi

printf '%s\n' 'All agentctl codex app tests passed'
