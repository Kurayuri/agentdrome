#!/usr/bin/env bash
# Foreground lifecycle and polling; the helper keeps credential parsing out of shell.
set -u
set -o pipefail
umask 077

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
helper="$root/scripts/kicker_v2.py"
case "${1:-}" in
    install|uninstall)
        exec python3 "$helper" "$@" --entrypoint "$root/agent-subscription-kicker-v2.sh"
        ;;
    -h|--help) exec python3 "$helper" configure --help ;;
esac

runtime=$(mktemp -d "${TMPDIR:-/tmp}/agent-subscription-kicker-v2.XXXXXXXX") || exit 2
child=
cleanup() {
    if [[ -n "$child" ]]; then
        kill -TERM "$child" 2>/dev/null || true
        wait "$child" 2>/dev/null || true
    fi
    rm -rf -- "$runtime"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

if ! settings=$(python3 "$helper" configure --runtime-dir "$runtime" "$@"); then
    exit 2
fi
read -r interval once <<<"$settings"

# Same name and directory precedence as v1. Keep FD 9 in Bash only.
locked=0
for directory in "${XDG_RUNTIME_DIR:-}" "${TMPDIR:-}" /tmp; do
    [[ -n "$directory" && -d "$directory" && -w "$directory" ]] || continue
    if { exec 9>"$directory/agent-subscription-kicker.${UID}.lock"; } 2>/dev/null; then
        locked=1
        break
    fi
done
if ((locked == 0)) || ! flock -n 9; then
    printf '%s\n' 'kicker-v2: another kicker is running or the shared lock is unavailable' >&2
    exit 2
fi

while true; do
    python3 "$helper" cycle --runtime-dir "$runtime" 9>&- &
    child=$!
    status=0
    wait "$child" || status=$?
    child=
    if ((once == 1)); then exit "$status"; fi
    sleep "$interval" 9>&- &
    child=$!
    wait "$child" || true
    child=
done
