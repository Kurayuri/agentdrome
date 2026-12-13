#!/bin/sh
set -eu
SCRIPT_DIRECTORY=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
exec python3 -B "$SCRIPT_DIRECTORY/scripts/codex_provider_switch.py" "$@"
