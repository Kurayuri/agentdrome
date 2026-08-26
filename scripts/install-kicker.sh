#!/bin/sh
set -eu

SERVICE_NAME=agent-subscription-kicker.service
TEMPORARY_UNIT=
SERVICE_PATH=

die() {
    printf 'install-kicker.sh: %s\n' "$*" >&2
    exit 1
}

require_command() {
    command -v "$1" >/dev/null 2>&1 || die "required command not found: $1"
}

append_service_directory() {
    service_directory=$1

    case ":$SERVICE_PATH:" in
        *":$service_directory:"*)
            return
            ;;
    esac
    if [ -n "$SERVICE_PATH" ]; then
        SERVICE_PATH="$SERVICE_PATH:$service_directory"
    else
        SERVICE_PATH=$service_directory
    fi
}

append_command_directory() {
    service_command=$1
    resolved_command=$(command -v "$service_command") ||
        die "required service command not found: $service_command"
    case "$resolved_command" in
        /*) ;;
        *) die "service command did not resolve to an absolute path: $service_command" ;;
    esac
    append_service_directory "${resolved_command%/*}"
}

systemd_escape_value() {
    printf '%s' "$1" | sed \
        -e 's/\\/\\\\/g' \
        -e 's/"/\\"/g' \
        -e 's/%/%%/g'
}

systemd_quote_value() {
    printf '"'
    systemd_escape_value "$1"
    printf '"'
}

render_service_unit() {
    working_directory_markers=0
    service_path_markers=0
    exec_start_markers=0

    while IFS= read -r template_line || [ -n "$template_line" ]; do
        case "$template_line" in
            '@WORKING_DIRECTORY@')
                printf 'WorkingDirectory='
                systemd_escape_value "$REPOSITORY_ROOT"
                printf '\n'
                working_directory_markers=$((working_directory_markers + 1))
                ;;
            '@SERVICE_PATH@')
                printf 'Environment='
                systemd_quote_value "PATH=$SERVICE_PATH"
                printf '\n'
                service_path_markers=$((service_path_markers + 1))
                ;;
            '@EXEC_START@')
                printf 'ExecStart='
                systemd_quote_value "$SERVICE_WRAPPER"
                printf '\n'
                exec_start_markers=$((exec_start_markers + 1))
                ;;
            *)
                printf '%s\n' "$template_line"
                ;;
        esac
    done <"$SERVICE_TEMPLATE"

    [ "$working_directory_markers" -eq 1 ] ||
        die "service template must contain one @WORKING_DIRECTORY@ marker"
    [ "$service_path_markers" -eq 1 ] ||
        die "service template must contain one @SERVICE_PATH@ marker"
    [ "$exec_start_markers" -eq 1 ] ||
        die "service template must contain one @EXEC_START@ marker"
}

cleanup() {
    if [ -n "$TEMPORARY_UNIT" ] && [ -e "$TEMPORARY_UNIT" ]; then
        rm -f -- "$TEMPORARY_UNIT"
    fi
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

for installer_command in readlink dirname mkdir mktemp chmod mv rm sed systemctl; do
    require_command "$installer_command"
done

SCRIPT_PATH=$(readlink -f -- "$0") || die "cannot resolve installer path: $0"
SCRIPT_DIRECTORY=$(CDPATH= cd -- "$(dirname -- "$SCRIPT_PATH")" && pwd -P)
REPOSITORY_ROOT=$(CDPATH= cd -- "$SCRIPT_DIRECTORY/.." && pwd -P)
SERVICE_TEMPLATE="$REPOSITORY_ROOT/artifacts/systemd/$SERVICE_NAME.in"
SERVICE_WRAPPER="$REPOSITORY_ROOT/artifacts/agent-subscription-kicker.sh"

[ -f "$SERVICE_TEMPLATE" ] || die "service template not found: $SERVICE_TEMPLATE"
[ -x "$SERVICE_WRAPPER" ] || die "service wrapper is not executable: $SERVICE_WRAPPER"
[ -f "$REPOSITORY_ROOT/agent-subscription-kicker.sh" ] ||
    die "kicker script not found: $REPOSITORY_ROOT/agent-subscription-kicker.sh"

USER_HOME=${HOME:-}
case "$USER_HOME" in
    /*) ;;
    *) die "HOME must be an absolute path" ;;
esac
if [ -n "${XDG_CONFIG_HOME:-}" ]; then
    USER_CONFIG_DIRECTORY=$XDG_CONFIG_HOME
else
    USER_CONFIG_DIRECTORY="$USER_HOME/.config"
fi
case "$USER_CONFIG_DIRECTORY" in
    /*) ;;
    *) die "XDG_CONFIG_HOME must be an absolute path" ;;
esac

for service_command in cc-switch-cli codex curl jq flock date mktemp; do
    append_command_directory "$service_command"
done
for standard_directory in /usr/local/bin /usr/bin /bin; do
    [ -d "$standard_directory" ] && append_service_directory "$standard_directory"
done

SERVICE_DIRECTORY="$USER_CONFIG_DIRECTORY/systemd/user"
SERVICE_FILE="$SERVICE_DIRECTORY/$SERVICE_NAME"
mkdir -p -- "$SERVICE_DIRECTORY" || die "cannot create service directory: $SERVICE_DIRECTORY"
TEMPORARY_UNIT=$(mktemp "$SERVICE_DIRECTORY/.${SERVICE_NAME}.XXXXXX") ||
    die "cannot create temporary unit in $SERVICE_DIRECTORY"
render_service_unit >"$TEMPORARY_UNIT"
chmod 0644 "$TEMPORARY_UNIT" || die "cannot set unit permissions: $TEMPORARY_UNIT"
mv -f -- "$TEMPORARY_UNIT" "$SERVICE_FILE" || die "cannot install unit: $SERVICE_FILE"
TEMPORARY_UNIT=

systemctl --user daemon-reload || die "user systemd daemon-reload failed"
systemctl --user enable "$SERVICE_NAME" || die "cannot enable $SERVICE_NAME"
systemctl --user restart "$SERVICE_NAME" || die "cannot restart $SERVICE_NAME"
systemctl --user is-active --quiet "$SERVICE_NAME" ||
    die "$SERVICE_NAME did not become active"

printf 'installed and started %s at %s\n' "$SERVICE_NAME" "$SERVICE_FILE"
