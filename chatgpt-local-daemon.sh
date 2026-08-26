#!/bin/sh
set -eu

chatgpt_root=$HOME/.local/opt/chatgpt
chatgpt_bin="$chatgpt_root/ChatGPT"
codex_bin="$chatgpt_root/resources/codex"

if [ ! -x "$chatgpt_bin" ]; then
    printf '%s\n' "ChatGPT executable not found: $chatgpt_bin" >&2
    exit 127
fi

if [ ! -x "$codex_bin" ]; then
    printf '%s\n' "Bundled Codex executable not found: $codex_bin" >&2
    exit 127
fi

"$codex_bin" app-server daemon start

exec env \
    -u CODEX_CLI_PATH \
    -u CODEX_APP_SERVER_FORCE_CLI \
    CODEX_APP_SERVER_USE_LOCAL_DAEMON=1 \
    "$chatgpt_bin" "$@"
