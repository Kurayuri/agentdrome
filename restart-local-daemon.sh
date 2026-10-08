#!/bin/sh
set -eu

if ! command -v codex >/dev/null 2>&1; then
    printf '%s\n' 'codex command not found in PATH' >&2
    exit 127
fi

printf '%s\n' 'Stopping the local app-server daemon...' >&2
codex app-server daemon stop

printf '%s\n' 'Enabling remote control...' >&2
codex app-server daemon enable-remote-control

printf '%s\n' 'Starting the local app-server daemon...' >&2
codex app-server daemon restart
