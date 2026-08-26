#!/usr/bin/env bash

set -u
set -o pipefail

readonly TEST_DIRECTORY=$(cd -- "$(dirname -- "$0")" && pwd -P)
readonly PROJECT_DIRECTORY=$(cd -- "$TEST_DIRECTORY/.." && pwd -P)
readonly INSTALLER="$PROJECT_DIRECTORY/scripts/install-kicker.sh"
readonly WRAPPER="$PROJECT_DIRECTORY/artifacts/agent-subscription-kicker.sh"
readonly MOCK_COMMAND="$TEST_DIRECTORY/fixtures/mock-command.sh"

failures=0
TEST_ROOT=$(mktemp -d "${TMPDIR:-/tmp}/install-kicker-test.XXXXXX") || exit 1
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

test_installer_renders_paths_from_any_cwd() {
    local case_directory="$TEST_ROOT/install case%"
    local mock_bin="$case_directory/mock bin"
    local test_home="$case_directory/home with percent%"
    local test_config="$case_directory/config with spaces"
    local command_log="$case_directory/systemctl.log"
    local service_file="$test_config/systemd/user/agent-subscription-kicker.service"
    local expected_service_path

    mkdir -p -- "$mock_bin" "$test_home" "$test_config"
    ln -s -- "$MOCK_COMMAND" "$mock_bin/systemctl"
    ln -s -- "$MOCK_COMMAND" "$mock_bin/cc-switch-cli"
    ln -s -- "$MOCK_COMMAND" "$mock_bin/codex"
    : >"$command_log"

    mkdir -p -- "$(dirname -- "$service_file")"
    ln -s -- /missing/stale-unit "$service_file"

    if ! (
        cd -- "$TEST_ROOT" &&
            env \
                PATH="$mock_bin:/usr/bin:/bin" \
                HOME="$test_home" \
                XDG_CONFIG_HOME="$test_config" \
                KICKER_TEST_COMMAND_LOG="$command_log" \
                "$INSTALLER"
    ); then
        fail 'installer should succeed from an unrelated cwd'
        return
    fi

    [[ -f "$service_file" && ! -L "$service_file" ]] ||
        fail 'installer should atomically replace a stale symlink with a regular unit'
    assert_contains "$service_file" \
        "WorkingDirectory=$PROJECT_DIRECTORY" \
        'unit receives the resolved repository root'
    assert_contains "$service_file" \
        "ExecStart=\"$PROJECT_DIRECTORY/artifacts/agent-subscription-kicker.sh\"" \
        'unit receives the resolved wrapper path'
    assert_contains "$service_file" 'Environment="HOME=%h"' \
        'unit uses the systemd home specifier'
    expected_service_path=${mock_bin//%/%%}
    assert_contains "$service_file" \
        "Environment=\"PATH=$expected_service_path:/usr/bin:/usr/local/bin:/bin\"" \
        'unit gets a minimal deduplicated service PATH'
    assert_not_contains "$service_file" '@WORKING_DIRECTORY@' \
        'working-directory marker is rendered'
    assert_not_contains "$service_file" '@SERVICE_PATH@' \
        'service-path marker is rendered'
    assert_not_contains "$service_file" '@EXEC_START@' \
        'exec-start marker is rendered'
    assert_contains "$command_log" 'systemctl --user daemon-reload' \
        'installer reloads the user manager'
    assert_contains "$command_log" \
        'systemctl --user enable agent-subscription-kicker.service' \
        'installer enables the unit'
    assert_contains "$command_log" \
        'systemctl --user restart agent-subscription-kicker.service' \
        'installer restarts the changed unit'
    assert_contains "$command_log" \
        'systemctl --user is-active --quiet agent-subscription-kicker.service' \
        'installer verifies active state'
}

test_wrapper_resolves_copied_repository() {
    local copied_repository="$TEST_ROOT/copied repository%"
    local copied_wrapper="$copied_repository/artifacts/agent-subscription-kicker.sh"
    local copied_installer="$copied_repository/scripts/install-kicker.sh"
    local copied_template="$copied_repository/artifacts/systemd/agent-subscription-kicker.service.in"
    local mock_bin="$TEST_ROOT/copied mock bin%"
    local test_home="$TEST_ROOT/wrapper home"
    local test_config="$TEST_ROOT/copied config"
    local command_log="$TEST_ROOT/copied-systemctl.log"
    local service_file="$test_config/systemd/user/agent-subscription-kicker.service"
    local wrapper_log="$TEST_ROOT/wrapper.log"
    local escaped_repository

    mkdir -p -- "$copied_repository/artifacts/systemd" \
        "$copied_repository/scripts" "$mock_bin" "$test_home" "$test_config"
    cp -- "$WRAPPER" "$copied_wrapper"
    cp -- "$INSTALLER" "$copied_installer"
    cp -- "$PROJECT_DIRECTORY/artifacts/systemd/agent-subscription-kicker.service.in" \
        "$copied_template"
    chmod 0755 "$copied_wrapper"
    {
        printf '#!/usr/bin/env bash\n'
        printf 'printf "cwd=%%s\\n" "$PWD" >"$KICKER_WRAPPER_TEST_LOG"\n'
        printf 'printf "script=%%s\\n" "$0" >>"$KICKER_WRAPPER_TEST_LOG"\n'
        printf 'printf "arg=%%s\\n" "$@" >>"$KICKER_WRAPPER_TEST_LOG"\n'
    } >"$copied_repository/agent-subscription-kicker.sh"

    ln -s -- "$MOCK_COMMAND" "$mock_bin/systemctl"
    ln -s -- "$MOCK_COMMAND" "$mock_bin/cc-switch-cli"
    ln -s -- "$MOCK_COMMAND" "$mock_bin/codex"
    : >"$command_log"

    if ! (
        cd -- / &&
            env \
                PATH="$mock_bin:/usr/bin:/bin" \
                HOME="$test_home" \
                XDG_CONFIG_HOME="$test_config" \
                KICKER_TEST_COMMAND_LOG="$command_log" \
                "$copied_installer"
    ); then
        fail 'copied installer should support repository paths with spaces and percent signs'
        return
    fi

    escaped_repository=${copied_repository//%/%%}
    assert_contains "$service_file" "WorkingDirectory=$escaped_repository" \
        'WorkingDirectory escapes a copied repository path for systemd'
    assert_contains "$service_file" \
        "ExecStart=\"$escaped_repository/artifacts/agent-subscription-kicker.sh\"" \
        'ExecStart escapes a copied wrapper path for systemd'
    if [[ -x /usr/bin/systemd-analyze ]] &&
        ! /usr/bin/systemd-analyze verify "$service_file" >/dev/null 2>&1; then
        fail 'systemd-analyze should accept the rendered copied-repository unit'
    fi

    if ! (
        cd -- / &&
            env \
                HOME="$test_home" \
                KICKER_WRAPPER_TEST_LOG="$wrapper_log" \
                /usr/bin/bash "$copied_wrapper"
    ); then
        fail 'wrapper should execute from a copied repository and unrelated cwd'
        return
    fi

    assert_contains "$wrapper_log" "cwd=$copied_repository" \
        'wrapper changes to its resolved repository root'
    assert_contains "$wrapper_log" \
        "script=$copied_repository/agent-subscription-kicker.sh" \
        'wrapper executes the main script beside its artifact directory'
    assert_contains "$wrapper_log" \
        "arg=$test_home/.config/agent-subscription-kicker/message-pusher.token" \
        'wrapper derives the token path from HOME'
    assert_not_contains "$copied_wrapper" "$PROJECT_DIRECTORY" \
        'wrapper does not retain the source checkout path'
}

test_installer_renders_paths_from_any_cwd
test_wrapper_resolves_copied_repository

if ((failures > 0)); then
    printf '%s install-kicker tests failed\n' "$failures" >&2
    exit 1
fi

printf 'all install-kicker tests passed\n'
