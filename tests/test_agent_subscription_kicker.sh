#!/usr/bin/env bash

set -u
set -o pipefail

readonly TEST_DIR=$(cd -- "$(dirname -- "$0")" && pwd -P)
readonly PROJECT_DIR=$(cd -- "$TEST_DIR/.." && pwd -P)
readonly SCRIPT_PATH="$PROJECT_DIR/agent-subscription-kicker.sh"
readonly MOCK_COMMAND="$TEST_DIR/fixtures/mock-command.sh"

failures=0
declare -a temporary_directories=()

cleanup() {
    local temporary_directory

    for temporary_directory in "${temporary_directories[@]}"; do
        [[ -n "$temporary_directory" ]] || continue
        if [[ -d "$temporary_directory" ]]; then
            rm -rf -- "$temporary_directory"
        elif [[ -e "$temporary_directory" ]]; then
            rm -f -- "$temporary_directory"
        fi
    done
}
trap cleanup EXIT

fail() {
    printf 'FAIL: %s\n' "$*" >&2
    failures=$((failures + 1))
}

assert_contains() {
    local file=$1
    local expected=$2
    local description=$3

    grep -F -- "$expected" "$file" >/dev/null 2>&1 ||
        fail "$description (missing: $expected)"
}

assert_not_contains() {
    local file=$1
    local unexpected=$2
    local description=$3

    if grep -F -- "$unexpected" "$file" >/dev/null 2>&1; then
        fail "$description (unexpected: $unexpected)"
    fi
}

assert_exact_count() {
    local file=$1
    local expected_text=$2
    local expected_count=$3
    local description=$4
    local actual_count

    actual_count=$(grep -Fxc -- "$expected_text" "$file" 2>/dev/null || true)
    if [[ "$actual_count" != "$expected_count" ]]; then
        fail "$description (expected=$expected_count actual=$actual_count text=$expected_text)"
    fi
}

assert_match_count() {
    local file=$1
    local expected_text=$2
    local expected_count=$3
    local description=$4
    local actual_count

    actual_count=$(grep -Fc -- "$expected_text" "$file" 2>/dev/null || true)
    if [[ "$actual_count" != "$expected_count" ]]; then
        fail "$description (expected=$expected_count actual=$actual_count text=$expected_text)"
    fi
}

assert_before() {
    local file=$1
    local earlier_text=$2
    local later_text=$3
    local description=$4
    local earlier_line
    local later_line

    earlier_line=$(grep -nF -- "$earlier_text" "$file" 2>/dev/null | head -n 1 | cut -d: -f1)
    later_line=$(grep -nF -- "$later_text" "$file" 2>/dev/null | head -n 1 | cut -d: -f1)
    if [[ -z "$earlier_line" || -z "$later_line" || $earlier_line -ge $later_line ]]; then
        fail "$description (earlier=$earlier_line later=$later_line)"
    fi
}

new_case() {
    CASE_DIR=$(mktemp -d "${TMPDIR:-/tmp}/kicker-test.XXXXXX") || exit 1
    temporary_directories+=("$CASE_DIR")
    MOCK_BIN="$CASE_DIR/bin"
    TEST_HOME="$CASE_DIR/home"
    TEST_CODEX_HOME="$CASE_DIR/codex-home"
    TEST_FIXTURES="$CASE_DIR/fixtures"
    TEST_STATE="$CASE_DIR/state"
    TEST_RUNTIME="$CASE_DIR/runtime"
    TEST_TMP="$CASE_DIR/tmp"
    TEST_CONFIG="$CASE_DIR/config"
    COMMAND_LOG="$CASE_DIR/commands.log"
    STDOUT_FILE="$CASE_DIR/stdout.log"
    STDERR_FILE="$CASE_DIR/stderr.log"
    CURRENT_FILE="$TEST_STATE/current-provider"
    AUTH_DIR="$CASE_DIR/auth"
    MESSAGE_PUSHER_TOKEN_FILE="$CASE_DIR/message-pusher.token"

    mkdir -p -- "$MOCK_BIN" "$TEST_HOME" "$TEST_CODEX_HOME" "$TEST_FIXTURES" \
        "$TEST_STATE" "$TEST_RUNTIME" "$TEST_TMP" "$TEST_CONFIG" "$AUTH_DIR"
    ln -s -- "$MOCK_COMMAND" "$MOCK_BIN/cc-switch-cli"
    ln -s -- "$MOCK_COMMAND" "$MOCK_BIN/codex"
    ln -s -- "$MOCK_COMMAND" "$MOCK_BIN/curl"
    ln -s -- "$MOCK_COMMAND" "$MOCK_BIN/systemctl"
    printf '%s\n' 'original-provider' >"$CURRENT_FILE"
    printf '%s\n' '{"auth_mode":"apikey"}' >"$TEST_CODEX_HOME/auth.json"
    : >"$COMMAND_LOG"

    unset KICKER_TEST_FAIL_USE_ID KICKER_TEST_FAIL_QUOTA_PROVIDER
    unset KICKER_TEST_FAIL_KICK_PROVIDER KICKER_TEST_FAIL_CURL_KEY
    unset KICKER_TEST_FAIL_CURL_COUNT KICKER_TEST_FAIL_NOTIFICATION
    unset KICKER_TEST_FAIL_KICK_CALLS
}

write_message_pusher_token() {
    local token_value=$1

    printf '%s\n' "$token_value" >"$MESSAGE_PUSHER_TOKEN_FILE"
    chmod 0600 "$MESSAGE_PUSHER_TOKEN_FILE"
}

write_auth() {
    local provider_id=$1
    local token_key=$2

    printf '%s\n' \
        "{\"auth_mode\":\"chatgpt\",\"tokens\":{\"access_token\":\"token-$token_key\",\"account_id\":\"account-$token_key\"}}" \
        >"$AUTH_DIR/$provider_id.json"
}

write_quota() {
    local provider_id=$1
    local five_reset=$2
    local five_utilization=$3
    local seven_reset=$4
    local seven_utilization=$5

    printf '%s\n' \
        "{\"status\":\"ok\",\"available\":true,\"result\":{\"type\":\"subscription\",\"quota\":{\"success\":true,\"credentialStatus\":\"valid\",\"tiers\":[{\"name\":\"five_hour\",\"utilization\":$five_utilization,\"resetsAt\":\"$five_reset\"},{\"name\":\"seven_day\",\"utilization\":$seven_utilization,\"resetsAt\":\"$seven_reset\"}]}}}" \
        >"$TEST_FIXTURES/quota.$provider_id.json"
}

write_usage() {
    local token_key=$1
    local call_number=$2
    local five_reset=$3
    local five_utilization=$4
    local seven_reset=$5
    local seven_utilization=$6

    printf '%s\n' \
        "{\"rate_limit\":{\"primary_window\":{\"used_percent\":$five_utilization,\"reset_at\":$five_reset,\"limit_window_seconds\":18000},\"secondary_window\":{\"used_percent\":$seven_utilization,\"reset_at\":$seven_reset,\"limit_window_seconds\":604800}}}" \
        >"$TEST_FIXTURES/usage.$token_key.$call_number.json"
}

run_kicker() {
    RUN_STATUS=0
    env \
        PATH="$MOCK_BIN:/usr/bin:/bin" \
        HOME="$TEST_HOME" \
        CODEX_HOME="$TEST_CODEX_HOME" \
        XDG_CONFIG_HOME="$TEST_CONFIG" \
        XDG_RUNTIME_DIR="$TEST_RUNTIME" \
        TMPDIR="$TEST_TMP" \
        KICKER_TEST_CURRENT_FILE="$CURRENT_FILE" \
        KICKER_TEST_AUTH_DIR="$AUTH_DIR" \
        KICKER_TEST_FIXTURE_DIR="$TEST_FIXTURES" \
        KICKER_TEST_STATE_DIR="$TEST_STATE" \
        KICKER_TEST_COMMAND_LOG="$COMMAND_LOG" \
        KICKER_TEST_FAIL_USE_ID="${KICKER_TEST_FAIL_USE_ID:-}" \
        KICKER_TEST_FAIL_QUOTA_PROVIDER="${KICKER_TEST_FAIL_QUOTA_PROVIDER:-}" \
        KICKER_TEST_FAIL_KICK_PROVIDER="${KICKER_TEST_FAIL_KICK_PROVIDER:-}" \
        KICKER_TEST_FAIL_KICK_CALLS="${KICKER_TEST_FAIL_KICK_CALLS:-}" \
        KICKER_TEST_FAIL_CURL_KEY="${KICKER_TEST_FAIL_CURL_KEY:-}" \
        KICKER_TEST_FAIL_CURL_COUNT="${KICKER_TEST_FAIL_CURL_COUNT:-}" \
        KICKER_TEST_FAIL_NOTIFICATION="${KICKER_TEST_FAIL_NOTIFICATION:-}" \
        KICKER_TEST_MESSAGE_PUSHER_TOKEN_FILE="$MESSAGE_PUSHER_TOKEN_FILE" \
        /usr/bin/bash "$SCRIPT_PATH" "$@" >"$STDOUT_FILE" 2>"$STDERR_FILE" || RUN_STATUS=$?
}

run_until_check_count() {
    local expected_count=$1
    shift
    local kicker_pid
    local attempt
    local observed_count

    env \
        PATH="$MOCK_BIN:/usr/bin:/bin" \
        HOME="$TEST_HOME" \
        CODEX_HOME="$TEST_CODEX_HOME" \
        XDG_CONFIG_HOME="$TEST_CONFIG" \
        XDG_RUNTIME_DIR="$TEST_RUNTIME" \
        TMPDIR="$TEST_TMP" \
        KICKER_TEST_CURRENT_FILE="$CURRENT_FILE" \
        KICKER_TEST_AUTH_DIR="$AUTH_DIR" \
        KICKER_TEST_FIXTURE_DIR="$TEST_FIXTURES" \
        KICKER_TEST_STATE_DIR="$TEST_STATE" \
        KICKER_TEST_COMMAND_LOG="$COMMAND_LOG" \
        KICKER_TEST_FAIL_USE_ID="${KICKER_TEST_FAIL_USE_ID:-}" \
        KICKER_TEST_FAIL_QUOTA_PROVIDER="${KICKER_TEST_FAIL_QUOTA_PROVIDER:-}" \
        KICKER_TEST_FAIL_KICK_PROVIDER="${KICKER_TEST_FAIL_KICK_PROVIDER:-}" \
        KICKER_TEST_FAIL_KICK_CALLS="${KICKER_TEST_FAIL_KICK_CALLS:-}" \
        KICKER_TEST_FAIL_CURL_KEY="${KICKER_TEST_FAIL_CURL_KEY:-}" \
        KICKER_TEST_FAIL_CURL_COUNT="${KICKER_TEST_FAIL_CURL_COUNT:-}" \
        KICKER_TEST_FAIL_NOTIFICATION="${KICKER_TEST_FAIL_NOTIFICATION:-}" \
        KICKER_TEST_MESSAGE_PUSHER_TOKEN_FILE="$MESSAGE_PUSHER_TOKEN_FILE" \
        /usr/bin/bash "$SCRIPT_PATH" "$@" >"$STDOUT_FILE" 2>"$STDERR_FILE" &
    kicker_pid=$!

    for ((attempt = 0; attempt < 160; attempt++)); do
        observed_count=$(grep -Fc -- 'check result:' "$STDERR_FILE" 2>/dev/null || true)
        if ((observed_count >= expected_count)); then
            kill -TERM "$kicker_pid" 2>/dev/null || true
            wait "$kicker_pid" 2>/dev/null || true
            return 0
        fi
        sleep 0.05
    done

    kill -TERM "$kicker_pid" 2>/dev/null || true
    wait "$kicker_pid" 2>/dev/null || true
    fail "timed out waiting for $expected_count check results"
    return 1
}

test_cli_validation() {
    local test_output
    local test_status

    test_output=$(mktemp "${TMPDIR:-/tmp}/kicker-cli-test.XXXXXX") || exit 1
    temporary_directories+=("$test_output")

    test_status=0
    /usr/bin/bash "$SCRIPT_PATH" --providers 'p1,' --method cc-switch-cli --once \
        >/dev/null 2>"$test_output" || test_status=$?
    [[ "$test_status" == 2 ]] || fail "trailing empty provider must fail with status 2"
    assert_contains "$test_output" 'contains an empty provider ID' 'empty provider diagnostic'

    test_status=0
    /usr/bin/bash "$SCRIPT_PATH" --providers 'p1,p1' --method cc-switch-cli --once \
        >/dev/null 2>"$test_output" || test_status=$?
    [[ "$test_status" == 2 ]] || fail "duplicate provider must fail with status 2"
    assert_contains "$test_output" 'contains a duplicate provider ID: p1' 'duplicate provider diagnostic'

    test_status=0
    /usr/bin/bash "$SCRIPT_PATH" --providers 'p1,p2' --once \
        >/dev/null 2>"$test_output" || test_status=$?
    [[ "$test_status" == 2 ]] || fail "multi-provider default method chain must fail with status 2"
    assert_contains "$test_output" 'multiple providers do not support the global auth method' 'multi-provider global diagnostic'

    test_status=0
    /usr/bin/bash "$SCRIPT_PATH" --providers 'p1,p2' --method local --once \
        >/dev/null 2>"$test_output" || test_status=$?
    [[ "$test_status" == 2 ]] || fail "multi-provider local without files must fail with status 2"
    assert_contains "$test_output" 'require exactly one --local-auth-file per provider' 'missing local auth mapping diagnostic'

    test_status=0
    /usr/bin/bash "$SCRIPT_PATH" --providers 'p1,p2' --method local \
        --local-auth-file /auth/p1.json --once \
        >/dev/null 2>"$test_output" || test_status=$?
    [[ "$test_status" == 2 ]] || fail "multi-provider local with too few files must fail with status 2"
    assert_contains "$test_output" 'require exactly one --local-auth-file per provider' 'short local auth mapping diagnostic'

    test_status=0
    /usr/bin/bash "$SCRIPT_PATH" --providers 'p1,p2' --method cc-switch-cli \
        --local-auth-file /auth/p1.json --local-auth-file /auth/p2.json --once \
        >/dev/null 2>"$test_output" || test_status=$?
    [[ "$test_status" == 2 ]] || fail "multi-provider files without local method must fail with status 2"
    assert_contains "$test_output" 'only when --method includes local' 'unused multi-provider local auth diagnostic'

    test_status=0
    /usr/bin/bash "$SCRIPT_PATH" --method local --local-auth-file /auth/one.json \
        --local-auth-file /auth/two.json --once \
        >/dev/null 2>"$test_output" || test_status=$?
    [[ "$test_status" == 2 ]] || fail "single provider with repeated auth files must fail with status 2"
    assert_contains "$test_output" 'accepts at most one --local-auth-file' 'single-provider repeated auth diagnostic'

    test_status=0
    /usr/bin/bash "$SCRIPT_PATH" --message-pusher-url http://127.0.0.1:36699 --once \
        >/dev/null 2>"$test_output" || test_status=$?
    [[ "$test_status" == 2 ]] || fail "partial message-pusher configuration must fail with status 2"
    assert_contains "$test_output" 'message-pusher notifications require' 'partial message-pusher diagnostic'

    test_status=0
    /usr/bin/bash "$SCRIPT_PATH" \
        --message-pusher-url http://127.0.0.1:36699 \
        --message-pusher-username root \
        --message-pusher-channel 'WeChat Test' \
        --message-pusher-token-file relative.token \
        --once >/dev/null 2>"$test_output" || test_status=$?
    [[ "$test_status" == 2 ]] || fail "relative message-pusher token path must fail with status 2"
    assert_contains "$test_output" 'must be an absolute path' 'relative message-pusher token diagnostic'
}

test_generated_service() {
    local service_file
    local service_wrapper
    local wrapper_backup
    local wrapper_was_present=0

    wrapper_backup=$(mktemp "${TMPDIR:-/tmp}/kicker-wrapper-backup.XXXXXX") || exit 1
    temporary_directories+=("$wrapper_backup")
    if [[ -e "$PROJECT_DIR/commands/service.sh" ]]; then
        cp -- "$PROJECT_DIR/commands/service.sh" "$wrapper_backup"
        wrapper_was_present=1
    fi

    new_case
    run_kicker install --providers 'p1, p2' --method cc-switch-cli --proxy http://proxy.test:7890
    [[ "$RUN_STATUS" == 0 ]] || fail "multi-provider install should succeed in the mock environment"
    service_file="$TEST_CONFIG/systemd/user/agent-subscription-kicker.service"
    [[ -f "$service_file" ]] || {
        fail "generated service file is missing"
        return
    }
    service_wrapper="$PROJECT_DIR/commands/service.sh"
    [[ -x "$service_wrapper" ]] || fail "generated service wrapper is missing or not executable"
    assert_contains "$service_file" "ExecStart=\"$service_wrapper\"" 'service starts only the wrapper'
    assert_not_contains "$service_file" '--providers' 'service keeps complex arguments out of ExecStart'
    assert_contains "$service_wrapper" "'--providers' 'p1,p2'" 'wrapper preserves canonical provider list'
    assert_contains "$service_wrapper" "'--method' 'cc-switch-cli'" 'wrapper preserves cc-switch-cli-only method'
    assert_contains "$service_wrapper" "'--adapt-to-cc-switch-cli-inactive-codex-official-acceleration'" 'wrapper enables cache acceleration'

    new_case
    run_kicker install --providers p1,p2 --method local,cc-switch-cli \
        --local-auth-file /auth/p1.json --local-auth-file /auth/p2.json
    [[ "$RUN_STATUS" == 0 ]] || fail "ordered local-auth service install should succeed in the mock environment"
    service_file="$TEST_CONFIG/systemd/user/agent-subscription-kicker.service"
    service_wrapper="$PROJECT_DIR/commands/service.sh"
    assert_contains "$service_wrapper" \
        "'--local-auth-file' '/auth/p1.json' '--local-auth-file' '/auth/p2.json'" \
        'service preserves repeated local auth file order'

    new_case
    write_message_pusher_token 'unit-notification-secret'
    run_kicker install --providers p1,p2 --method cc-switch-cli \
        --message-pusher-url http://127.0.0.1:36699 \
        --message-pusher-username root \
        --message-pusher-channel 'WeChat Test' \
        --message-pusher-token-file "$MESSAGE_PUSHER_TOKEN_FILE"
    [[ "$RUN_STATUS" == 0 ]] || fail "message-pusher service install should succeed in the mock environment"
    service_file="$TEST_CONFIG/systemd/user/agent-subscription-kicker.service"
    service_wrapper="$PROJECT_DIR/commands/service.sh"
    assert_contains "$service_wrapper" "'--message-pusher-url' 'http://127.0.0.1:36699'" 'service preserves message-pusher URL'
    assert_contains "$service_wrapper" "'--message-pusher-username' 'root'" 'service preserves message-pusher username'
    assert_contains "$service_wrapper" "'--message-pusher-channel' 'WeChat Test'" 'service preserves message-pusher channel'
    assert_contains "$service_wrapper" \
        "'--message-pusher-token-file' '$MESSAGE_PUSHER_TOKEN_FILE'" \
        'service preserves only the message-pusher token file path'
    assert_not_contains "$service_wrapper" 'unit-notification-secret' 'service wrapper must not contain message-pusher token content'

    if ((wrapper_was_present == 1)); then
        cp -- "$wrapper_backup" "$PROJECT_DIR/commands/service.sh"
    else
        rm -f -- "$PROJECT_DIR/commands/service.sh"
    fi
}

test_single_provider_regression() {
    new_case
    printf '%s\n' 'codex-official' >"$CURRENT_FILE"
    write_auth codex-official single
    cp -- "$AUTH_DIR/codex-official.json" "$TEST_CODEX_HOME/auth.json"
    write_quota codex-official 100 7 1000 9

    run_kicker --method cc-switch-cli --once --reset-at-tolerance 0
    [[ "$RUN_STATUS" == 0 ]] || fail "single-provider once run should succeed"
    assert_contains "$STDERR_FILE" 'started; interval=60s provider=codex-official' 'single-provider startup remains singular'
    assert_contains "$STDERR_FILE" 'check result: tier five_hour initialized' 'single-provider result remains unprefixed'
    assert_not_contains "$STDERR_FILE" 'check result: provider codex-official:' 'single-provider result must not gain a provider prefix'
    assert_exact_count "$COMMAND_LOG" 'quota codex-official current=codex-official' 1 'single-provider quota target'
}

test_multi_provider_local_mapping() {
    new_case
    write_auth p1 p1
    write_auth p2 p2
    write_usage p1 1 101 4 1001 5
    write_usage p2 1 201 6 2001 7

    run_kicker --providers p1,p2 --method local \
        --local-auth-file "$AUTH_DIR/p1.json" \
        --local-auth-file "$AUTH_DIR/p2.json" \
        --once --reset-at-tolerance 0

    [[ "$RUN_STATUS" == 0 ]] || fail "ordered multi-provider local lookup should succeed"
    assert_exact_count "$COMMAND_LOG" 'curl p1 count=1' 1 'first provider uses first auth file'
    assert_exact_count "$COMMAND_LOG" 'curl p2 count=1' 1 'second provider uses second auth file'
    assert_match_count "$COMMAND_LOG" 'current' 0 'pure local mode does not query current cc-switch-cli provider'
    assert_match_count "$COMMAND_LOG" 'use ' 0 'pure local mode does not switch providers'
    assert_match_count "$COMMAND_LOG" 'quota ' 0 'pure local mode does not query cc-switch-cli quota'
    assert_contains "$STDERR_FILE" \
        'provider p1: tier five_hour initialized (none -> 101); utilization=4; no kick' \
        'p1 result comes from the first local auth file'
    assert_contains "$STDERR_FILE" \
        'provider p2: tier five_hour initialized (none -> 201); utilization=6; no kick' \
        'p2 result comes from the second local auth file'
    assert_not_contains "$STDERR_FILE" 'token-p1' 'ordered local token must not enter logs'
    assert_not_contains "$STDERR_FILE" 'account-p2' 'ordered local account ID must not enter logs'
}

test_multi_provider_local_falls_back_per_provider() {
    new_case
    write_auth p1 p1
    write_auth p2 p2
    write_quota p1 110 3 1010 4
    write_usage p2 1 210 5 2010 6
    KICKER_TEST_FAIL_CURL_KEY=p1
    KICKER_TEST_FAIL_CURL_COUNT=1
    export KICKER_TEST_FAIL_CURL_KEY KICKER_TEST_FAIL_CURL_COUNT

    run_kicker --providers p1,p2 --method local,cc-switch-cli \
        --local-auth-file "$AUTH_DIR/p1.json" \
        --local-auth-file "$AUTH_DIR/p2.json" \
        --once --reset-at-tolerance 0

    assert_exact_count "$COMMAND_LOG" 'curl p1 count=1' 1 'p1 local method is attempted first'
    assert_exact_count "$COMMAND_LOG" 'use p1' 1 'p1 local failure falls back to cc-switch-cli activation'
    assert_exact_count "$COMMAND_LOG" 'quota p1 current=p1' 1 'p1 fallback queries its cc-switch-cli quota'
    assert_exact_count "$COMMAND_LOG" 'use original-provider' 1 'p1 fallback restores the original provider'
    assert_exact_count "$COMMAND_LOG" 'curl p2 count=1' 1 'p2 still uses its own local file'
    assert_exact_count "$COMMAND_LOG" 'use p2' 0 'successful p2 local lookup skips cc-switch-cli'
    assert_contains "$STDERR_FILE" 'provider p1: tier five_hour initialized (none -> 110)' 'p1 fallback result is processed'
    assert_contains "$STDERR_FILE" 'provider p2: tier five_hour initialized (none -> 210)' 'p2 local result is processed'
}

test_provider_scoped_state_cache_and_kicks() {
    new_case
    write_auth p1 p1
    write_auth p2 p2
    write_quota p1 100 5 1000 5
    write_quota p2 200 5 2000 5
    write_usage p1 1 100 0 1000 0
    write_usage p2 1 210 0 2010 0
    write_usage p1 2 110 0 1010 0
    write_usage p2 2 220 0 2020 0

    run_until_check_count 3 --providers p1,p2 --method cc-switch-cli --interval 1 \
        --reset-at-tolerance 0

    assert_match_count "$STDERR_FILE" 'check result:' 3 'one final summary per multi-provider poll'
    assert_match_count "$STDERR_FILE" 'provider p1:' 3 'p1 is represented in every poll summary'
    assert_match_count "$STDERR_FILE" 'provider p2:' 3 'p2 is represented in every poll summary'
    assert_exact_count "$COMMAND_LOG" 'use p1' 1 'p1 is activated only for its initial cache fill'
    assert_exact_count "$COMMAND_LOG" 'use p2' 1 'p2 is activated only for its initial cache fill'
    assert_exact_count "$COMMAND_LOG" 'use original-provider' 2 'original provider is restored after both initial activations'
    assert_exact_count "$COMMAND_LOG" 'kick p1' 1 'p1 independent reset produces one kick'
    assert_exact_count "$COMMAND_LOG" 'kick p2' 2 'p2 multiple changed tiers collapse to one kick per poll'
    assert_not_contains "$STDERR_FILE" 'token-p1' 'p1 token must not enter logs'
    assert_not_contains "$STDERR_FILE" 'account-p2' 'p2 account ID must not enter logs'
}

test_ordinary_failure_continues() {
    new_case
    write_auth p1 p1
    write_auth p2 p2
    write_quota p2 200 4 2000 8
    KICKER_TEST_FAIL_QUOTA_PROVIDER=p1
    export KICKER_TEST_FAIL_QUOTA_PROVIDER

    run_kicker --providers p1,p2 --method cc-switch-cli --once --reset-at-tolerance 0
    assert_contains "$STDERR_FILE" 'provider p1: quota query failed; no kick' 'p1 failure is summarized'
    assert_contains "$STDERR_FILE" 'provider p2: tier five_hour initialized' 'p2 is processed after p1 failure'
    assert_exact_count "$COMMAND_LOG" 'use p2' 1 'p2 activation occurs after p1 failure'
}

test_restore_failure_aborts() {
    new_case
    write_auth p1 p1
    write_auth p2 p2
    write_quota p1 110 0 1010 0
    write_quota p2 210 0 2010 0
    KICKER_TEST_FAIL_USE_ID=original-provider
    export KICKER_TEST_FAIL_USE_ID

    run_kicker --providers p1,p2 --method cc-switch-cli --once --reset-at-tolerance 0
    assert_contains "$STDERR_FILE" 'provider p1: quota query failed; provider restoration failed; poll aborted' 'restore failure is summarized'
    assert_contains "$STDERR_FILE" 'remaining providers not checked' 'restore failure aborts the remaining poll'
    assert_exact_count "$COMMAND_LOG" 'use p2' 0 'p2 must not be touched after restore failure'
    assert_match_count "$COMMAND_LOG" 'kick ' 0 'unrestored quota result must not be kicked'
}

test_stale_cache_refreshes_only_affected_provider() {
    new_case
    write_auth p1 p1
    write_auth p2 p2
    write_quota p1 100 5 1000 5
    write_quota p2 200 5 2000 5
    write_usage p2 1 200 5 2000 5
    KICKER_TEST_FAIL_CURL_KEY=p1
    KICKER_TEST_FAIL_CURL_COUNT=1
    export KICKER_TEST_FAIL_CURL_KEY KICKER_TEST_FAIL_CURL_COUNT

    run_until_check_count 2 --providers p1,p2 --method cc-switch-cli --interval 1 \
        --reset-at-tolerance 0

    assert_contains "$STDERR_FILE" 'provider=p1 invalidated cached official auth' 'stale p1 cache is invalidated'
    assert_exact_count "$COMMAND_LOG" 'use p1' 2 'stale p1 cache causes only p1 to reactivate'
    assert_exact_count "$COMMAND_LOG" 'use p2' 1 'healthy p2 cache avoids reactivation'
    assert_exact_count "$COMMAND_LOG" 'curl p1 count=1' 1 'p1 stale cache is attempted once'
    assert_exact_count "$COMMAND_LOG" 'curl p2 count=1' 1 'p2 healthy cache remains usable'
}

test_message_pusher_notification_success_and_redaction() {
    local notification_secret='notification-secret-success'

    new_case
    printf '%s\n' 'p1' >"$CURRENT_FILE"
    write_quota p1 110 0 1010 0
    write_message_pusher_token "$notification_secret"

    run_kicker --providers p1 --method cc-switch-cli --once --reset-at-tolerance 0 \
        --message-pusher-url http://127.0.0.1:36699 \
        --message-pusher-username root \
        --message-pusher-channel 'WeChat Test' \
        --message-pusher-token-file "$MESSAGE_PUSHER_TOKEN_FILE"

    [[ "$RUN_STATUS" == 0 ]] || fail "successful notification case should complete"
    assert_exact_count "$COMMAND_LOG" 'notify root channel=WeChat Test' 2 'kick-required and kick-succeeded notifications are sent'
    assert_exact_count "$COMMAND_LOG" 'kick p1' 1 'notification success still performs the kick'
    assert_before "$COMMAND_LOG" 'notify root channel=WeChat Test' 'kick p1' 'notification is sent before the kick'
    assert_before "$COMMAND_LOG" 'kick p1' 'title=Agent Sub Kicker: Codex Quota Kick Succeeded' 'success notification follows the kick'
    assert_match_count "$COMMAND_LOG" 'title=Agent Sub Kicker: Codex Quota Kick Required' 1 'required title is exact'
    assert_match_count "$COMMAND_LOG" 'title=Agent Sub Kicker: Codex Quota Kick Succeeded' 1 'success title is exact'
    assert_contains "$COMMAND_LOG" 'description=p1 content=Detected a new 0 util quota window (' 'required payload uses the provider description and requested content'
    assert_contains "$COMMAND_LOG" ' 本地时间)' 'notification content labels the rendered reset as local time'
    assert_contains "$STDERR_FILE" 'provider=p1 message-pusher notification succeeded' 'notification success is logged'
    assert_contains "$STDERR_FILE" 'utilization=0; kicked' 'kick summary remains successful'
    assert_not_contains "$COMMAND_LOG" "$notification_secret" 'notification token must not enter child argv log'
    assert_not_contains "$STDERR_FILE" "$notification_secret" 'notification token must not enter logs'
}

test_message_pusher_failure_does_not_block_kick() {
    new_case
    printf '%s\n' 'p1' >"$CURRENT_FILE"
    write_quota p1 120 0 1020 0
    write_message_pusher_token 'notification-secret-failure'
    KICKER_TEST_FAIL_NOTIFICATION=1

    run_kicker --providers p1 --method cc-switch-cli --once --reset-at-tolerance 0 \
        --message-pusher-url http://127.0.0.1:36699 \
        --message-pusher-username root \
        --message-pusher-channel 'WeChat Test' \
        --message-pusher-token-file "$MESSAGE_PUSHER_TOKEN_FILE"

    [[ "$RUN_STATUS" == 0 ]] || fail "notification failure must not fail the quota poll"
    assert_exact_count "$COMMAND_LOG" 'notify root channel=WeChat Test' 2 'required and success notifications are independently attempted'
    assert_exact_count "$COMMAND_LOG" 'kick p1' 1 'notification failure does not block kick'
    assert_contains "$STDERR_FILE" 'message-pusher notification failed (exit=' 'notification failure is diagnosed'
    assert_contains "$STDERR_FILE" 'continuing with kick after message-pusher notification failure' 'failure isolation is explicit'
    assert_contains "$STDERR_FILE" 'utilization=0; kicked' 'kick succeeds after notification failure'
    assert_not_contains "$STDERR_FILE" 'notification-secret-failure' 'failed notification must not leak the token'
}

test_message_pusher_only_notifies_when_kick_is_required() {
    new_case
    printf '%s\n' 'p1' >"$CURRENT_FILE"
    write_quota p1 130 4 1030 8
    write_message_pusher_token 'notification-secret-unused'

    run_kicker --providers p1 --method cc-switch-cli --once --reset-at-tolerance 0 \
        --message-pusher-url http://127.0.0.1:36699 \
        --message-pusher-username root \
        --message-pusher-channel 'WeChat Test' \
        --message-pusher-token-file "$MESSAGE_PUSHER_TOKEN_FILE"

    assert_match_count "$COMMAND_LOG" 'notify ' 0 'nonzero utilization must not notify'
    assert_match_count "$COMMAND_LOG" 'kick ' 0 'nonzero utilization must not kick'
}

test_message_pusher_notifies_each_provider_independently() {
    new_case
    write_auth p1 p1
    write_auth p2 p2
    write_quota p1 140 0 1040 0
    write_quota p2 240 0 2040 0
    write_message_pusher_token 'notification-secret-multi'

    run_kicker --providers p1,p2 --method cc-switch-cli --once --reset-at-tolerance 0 \
        --message-pusher-url http://127.0.0.1:36699 \
        --message-pusher-username root \
        --message-pusher-channel 'WeChat Test' \
        --message-pusher-token-file "$MESSAGE_PUSHER_TOKEN_FILE"

    assert_exact_count "$COMMAND_LOG" 'notify root channel=WeChat Test' 4 'each provider sends required and success notifications'
    assert_exact_count "$COMMAND_LOG" 'kick p1' 1 'p1 receives its independent kick'
    assert_exact_count "$COMMAND_LOG" 'kick p2' 1 'p2 receives its independent kick'
    assert_match_count "$COMMAND_LOG" 'title=Agent Sub Kicker: Codex Quota Kick Required' 2 'each provider has a required notification'
    assert_match_count "$COMMAND_LOG" 'title=Agent Sub Kicker: Codex Quota Kick Succeeded' 2 'each provider has a success notification'
    assert_not_contains "$STDERR_FILE" 'notification-secret-multi' 'multi-provider notifications must not leak the token'
}

test_message_pusher_deduplicates_consecutive_kick_failures() {
    new_case
    write_auth p1 p1
    write_usage p1 1 150 0 1050 0
    write_usage p1 2 150 0 1050 0
    write_usage p1 3 150 0 1050 0
    write_usage p1 4 160 0 1060 0
    write_message_pusher_token 'notification-secret-outcomes'
    KICKER_TEST_FAIL_KICK_PROVIDER=p1
    KICKER_TEST_FAIL_KICK_CALLS=1,2,4

    run_until_check_count 4 --providers p1 --method local \
        --local-auth-file "$AUTH_DIR/p1.json" \
        --interval 1 --reset-at-tolerance 0 \
        --message-pusher-url http://127.0.0.1:36699 \
        --message-pusher-username root \
        --message-pusher-channel 'WeChat Test' \
        --message-pusher-token-file "$MESSAGE_PUSHER_TOKEN_FILE"

    assert_exact_count "$COMMAND_LOG" 'kick p1' 4 'the resident case reaches all four kick outcomes'
    assert_match_count "$COMMAND_LOG" 'title=Agent Sub Kicker: Codex Quota Kick Required' 4 'each kick attempt retains its required notification'
    assert_match_count "$COMMAND_LOG" 'title=Agent Sub Kicker: Codex Quota Kick Failed' 2 'only the first consecutive failure and the post-success failure notify'
    assert_match_count "$COMMAND_LOG" 'title=Agent Sub Kicker: Codex Quota Kick Succeeded' 1 'the recovery success notifies once'
    assert_match_count "$STDERR_FILE" 'consecutive kick failure notification suppressed' 1 'the second consecutive failure is suppressed'
    assert_contains "$COMMAND_LOG" 'description=p1 content=Codex quota kick failed (' 'failure payload uses the provider description'
    assert_contains "$COMMAND_LOG" 'description=p1 content=Codex quota kick succeeded (' 'success payload uses the provider description'
    assert_not_contains "$STDERR_FILE" 'notification-secret-outcomes' 'outcome notifications must not leak the token'
}

test_cli_validation
test_generated_service
test_single_provider_regression
test_multi_provider_local_mapping
test_multi_provider_local_falls_back_per_provider
test_provider_scoped_state_cache_and_kicks
test_ordinary_failure_continues
test_restore_failure_aborts
test_stale_cache_refreshes_only_affected_provider
test_message_pusher_notification_success_and_redaction
test_message_pusher_failure_does_not_block_kick
test_message_pusher_only_notifies_when_kick_is_required
test_message_pusher_notifies_each_provider_independently
test_message_pusher_deduplicates_consecutive_kick_failures

if ((failures > 0)); then
    printf '%s agent-subscription-kicker tests failed\n' "$failures" >&2
    exit 1
fi

printf 'all agent-subscription-kicker tests passed\n'
