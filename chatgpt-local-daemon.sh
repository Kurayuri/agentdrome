#!/bin/sh
set -eu

if ! chatgpt_launcher=$(which chatgpt 2>/dev/null); then
    printf '%s\n' 'chatgpt command not found in PATH' >&2
    exit 127
fi

if ! chatgpt_launcher=$(readlink -f "$chatgpt_launcher"); then
    printf '%s\n' 'Unable to resolve chatgpt installation path' >&2
    exit 127
fi

chatgpt_root=$(dirname "$chatgpt_launcher")
chatgpt_bin="$chatgpt_root/ChatGPT"
bundled_codex_bin="$chatgpt_root/resources/codex"

if [ ! -x "$chatgpt_bin" ]; then
    printf '%s\n' "ChatGPT executable not found: $chatgpt_bin" >&2
    exit 127
fi

probe_daemon() {
    probe_codex_bin=$1
    probe_codex_label=$2

    printf '%s\n' "Checking for a running Unix-socket app-server with $probe_codex_label: $probe_codex_bin" >&2
    if probe_output=$("$probe_codex_bin" app-server daemon version 2>&1); then
        printf '%s\n' 'Running Unix-socket app-server found:' "$probe_output" >&2
        return 0
    else
        probe_status=$?
    fi

    printf '%s\n' \
        "No reusable Unix-socket app-server was found with $probe_codex_label (exit $probe_status):" \
        "$probe_output" >&2
    return 1
}

start_daemon() {
    start_codex_bin=$1
    start_codex_label=$2

    printf '%s\n' "Starting the local app-server daemon with $start_codex_label: $start_codex_bin" >&2
    if start_output=$("$start_codex_bin" app-server daemon start 2>&1); then
        if [ -n "$start_output" ]; then
            printf '%s\n' "$start_output" >&2
        fi
    else
        start_status=$?
        printf '%s\n' \
            "Failed to start the local app-server daemon with $start_codex_label (exit $start_status):" \
            "$start_output" >&2
        return 1
    fi

    if probe_daemon "$start_codex_bin" "$start_codex_label"; then
        return 0
    fi

    printf '%s\n' "The daemon start command succeeded, but its Unix socket is not usable with $start_codex_label." >&2
    return 1
}

confirm_path_codex() {
    confirmed_codex_bin=$1

    if confirmed_codex_version=$("$confirmed_codex_bin" --version 2>&1); then
        :
    else
        confirmed_codex_status=$?
        printf '%s\n' \
            "Unable to read the PATH Codex version (exit $confirmed_codex_status): $confirmed_codex_bin" \
            "$confirmed_codex_version" >&2
        return 1
    fi

    printf '%s\n' \
        'Bundled Codex is unavailable or could not provide a usable daemon.' \
        "Codex found in PATH: $confirmed_codex_bin" \
        "Codex version: $confirmed_codex_version" >&2

    if [ ! -t 0 ]; then
        printf '%s\n' 'Cannot confirm PATH Codex without an interactive terminal; refusing to continue.' >&2
        return 1
    fi

    printf '%s' 'Use this PATH Codex to connect to or start the local app-server daemon? [y/N] ' >&2
    if ! IFS= read -r confirmed_codex_answer; then
        printf '\n%s\n' 'Unable to read confirmation; refusing to continue.' >&2
        return 1
    fi

    case $confirmed_codex_answer in
        y | Y)
            return 0
            ;;
        *)
            printf '%s\n' 'PATH Codex was not confirmed; refusing to continue.' >&2
            return 1
            ;;
    esac
}

daemon_ready=0

if [ -x "$bundled_codex_bin" ]; then
    if probe_daemon "$bundled_codex_bin" 'bundled Codex'; then
        daemon_ready=1
    elif start_daemon "$bundled_codex_bin" 'bundled Codex'; then
        daemon_ready=1
    else
        printf '%s\n' 'Bundled Codex could not make a reusable local daemon available; trying PATH Codex.' >&2
    fi
else
    printf '%s\n' "Bundled Codex executable not found: $bundled_codex_bin" >&2
fi

if [ "$daemon_ready" -ne 1 ]; then
    if ! path_codex_bin=$(which codex 2>/dev/null); then
        printf '%s\n' 'codex command not found in PATH' >&2
        exit 127
    fi

    if ! path_codex_bin=$(readlink -f "$path_codex_bin"); then
        printf '%s\n' 'Unable to resolve the PATH Codex executable' >&2
        exit 127
    fi

    if [ ! -x "$path_codex_bin" ]; then
        printf '%s\n' "PATH Codex executable is not executable: $path_codex_bin" >&2
        exit 127
    fi

    if [ -x "$bundled_codex_bin" ]; then
        if bundled_codex_real=$(readlink -f "$bundled_codex_bin" 2>/dev/null) &&
            [ "$path_codex_bin" = "$bundled_codex_real" ]; then
            printf '%s\n' "PATH Codex resolves to the same failed bundled executable: $path_codex_bin" >&2
            exit 1
        fi
    fi

    if ! confirm_path_codex "$path_codex_bin"; then
        exit 1
    fi

    if probe_daemon "$path_codex_bin" 'PATH Codex'; then
        daemon_ready=1
    elif start_daemon "$path_codex_bin" 'PATH Codex'; then
        daemon_ready=1
    else
        printf '%s\n' 'PATH Codex could not make a reusable local daemon available.' >&2
        exit 1
    fi
fi

printf '%s\n' 'Launching ChatGPT with the verified local app-server daemon.' >&2

exec env \
    -u CODEX_CLI_PATH \
    -u CODEX_APP_SERVER_FORCE_CLI \
    CODEX_APP_SERVER_USE_LOCAL_DAEMON=1 \
    "$chatgpt_bin" "$@"
