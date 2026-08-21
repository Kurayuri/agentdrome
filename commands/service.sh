#!/usr/bin/env bash
set -u
set -o pipefail

exec '/usr/bin/bash' '/home/kurayuri/codelib/codex-helper/agent-subscription-kicker.sh' \
 '--method' 'cc-switch' '--providers' 'codex-official,00598e61-e23a-4a3a-9e86-b532885556a9' \
 '--interval' '60' '--reset-at-tolerance' 'auto' '--message-pusher-url' 'http://127.0.0.1:36699' \
 '--message-pusher-username' 'root' '--message-pusher-channel' 'WeChat Test' \
 '--message-pusher-token-file' '/home/kurayuri/.config/agent-subscription-kicker/message-pusher.token' \
 '--proxy' 'http://localhost:7890' '--adapt-to-cc-switch-inactive-codex-official' \
 '--adapt-to-cc-switch-inactive-codex-official-acceleration'
