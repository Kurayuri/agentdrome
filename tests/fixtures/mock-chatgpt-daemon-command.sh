#!/bin/sh

set -u

: "${CHATGPT_DAEMON_TEST_LOG:?}"
: "${MOCK_STATE_DIR:?}"

case $0 in
    */ChatGPT)
        printf 'chatgpt use_local=%s cli_path=%s force_cli=%s\n' \
            "${CODEX_APP_SERVER_USE_LOCAL_DAEMON-unset}" \
            "${CODEX_CLI_PATH-unset}" \
            "${CODEX_APP_SERVER_FORCE_CLI-unset}" >>"$CHATGPT_DAEMON_TEST_LOG"
        for mock_argument in "$@"; do
            printf 'chatgpt arg=%s\n' "$mock_argument" >>"$CHATGPT_DAEMON_TEST_LOG"
        done
        exit "${MOCK_CHATGPT_STATUS:-0}"
        ;;
    */resources/codex)
        mock_codex_source=bundled
        mock_probe_mode=${MOCK_BUNDLED_PROBE_MODE:-fail}
        mock_start_status=${MOCK_BUNDLED_START_STATUS:-1}
        mock_version_status=${MOCK_BUNDLED_VERSION_STATUS:-0}
        ;;
    */codex)
        mock_codex_source=path
        mock_probe_mode=${MOCK_PATH_PROBE_MODE:-fail}
        mock_start_status=${MOCK_PATH_START_STATUS:-1}
        mock_version_status=${MOCK_PATH_VERSION_STATUS:-0}
        ;;
    *)
        printf 'unexpected mock invocation: %s\n' "$0" >&2
        exit 64
        ;;
esac

printf '%s %s\n' "$mock_codex_source" "$*" >>"$CHATGPT_DAEMON_TEST_LOG"

if [ "$#" -eq 1 ] && [ "$1" = '--version' ]; then
    if [ "$mock_version_status" -ne 0 ]; then
        printf 'mock %s version failed\n' "$mock_codex_source" >&2
        exit "$mock_version_status"
    fi
    printf 'codex-cli mock-%s\n' "$mock_codex_source"
    exit 0
fi

if [ "$#" -eq 3 ] &&
    [ "$1" = 'app-server' ] &&
    [ "$2" = 'daemon' ] &&
    [ "$3" = 'version' ]; then
    if [ "$mock_probe_mode" = 'running' ] ||
        { [ "$mock_probe_mode" = 'after-start' ] &&
            [ -f "$MOCK_STATE_DIR/$mock_codex_source.started" ]; }; then
        printf '{"status":"running","socketPath":"/mock/app-server-control.sock","cliVersion":"mock-%s","appServerVersion":"mock-server"}\n' \
            "$mock_codex_source"
        exit 0
    fi
    printf 'mock %s daemon unavailable\n' "$mock_codex_source" >&2
    exit 1
fi

if [ "$#" -eq 3 ] &&
    [ "$1" = 'app-server' ] &&
    [ "$2" = 'daemon' ] &&
    [ "$3" = 'start' ]; then
    if [ "$mock_start_status" -ne 0 ]; then
        printf 'mock %s daemon start failed\n' "$mock_codex_source" >&2
        exit "$mock_start_status"
    fi
    : >"$MOCK_STATE_DIR/$mock_codex_source.started"
    printf 'mock %s daemon started\n' "$mock_codex_source"
    exit 0
fi

printf 'unexpected mock arguments: %s\n' "$*" >&2
exit 64
