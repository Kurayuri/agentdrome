#!/usr/bin/env bash
set -u
set -o pipefail

readonly ARTIFACT_DIRECTORY=$(
    CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P
)
readonly REPOSITORY_ROOT=$(CDPATH= cd -- "$ARTIFACT_DIRECTORY/.." && pwd -P)
readonly KICKER_SCRIPT="$REPOSITORY_ROOT/agent-subscription-kicker.sh"
readonly USER_HOME=${HOME:?HOME is required}

if [[ ! -f "$KICKER_SCRIPT" ]]; then
    printf 'agent-subscription-kicker wrapper: script not found: %s\n' \
        "$KICKER_SCRIPT" >&2
    exit 1
fi

cd -- "$REPOSITORY_ROOT" || exit 1
exec /usr/bin/bash "$KICKER_SCRIPT" \
    '--method' 'cc-switch-cli' \
    '--providers' 'codex-official,00598e61-e23a-4a3a-9e86-b532885556a9' \
    '--interval' '60' \
    '--reset-at-tolerance' 'auto' \
    '--message-pusher-url' 'http://127.0.0.1:36699' \
    '--message-pusher-username' 'root' \
    '--message-pusher-channel' 'WeChat Test' \
    '--message-pusher-token-file' "$USER_HOME/.config/agent-subscription-kicker/message-pusher.token" \
    '--proxy' 'http://localhost:7890' \
    '--adapt-to-cc-switch-cli-inactive-codex-official' \
    '--adapt-to-cc-switch-cli-inactive-codex-official-acceleration'
