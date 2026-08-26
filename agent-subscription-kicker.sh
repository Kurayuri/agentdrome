#!/usr/bin/env bash

# Poll a Codex subscription quota and make one minimal request when a quota
# window changes to zero utilization. State is intentionally process-local:
# restarting this foreground monitor starts a fresh baseline.

set -u
set -o pipefail

readonly SCRIPT_NAME="$(basename "$0")"
readonly DEFAULT_INTERVAL_SECONDS=60
readonly DEFAULT_METHODS="local,global,cc-switch-cli"
readonly DEFAULT_PROVIDERS="codex-official"
readonly CC_SWITCH_CLI_COMMAND="cc-switch-cli"
readonly CODEX_MODEL="gpt-5.6-luna"
readonly CODEX_REASONING_EFFORT="low"
readonly KICK_PROMPT='Reply with exactly "OK". Do not use tools.'
readonly WHAM_USAGE_URL="https://chatgpt.com/backend-api/wham/usage"
readonly QUOTA_QUERY_FAILED=1
readonly PROVIDER_RESTORE_FAILED=2
readonly SERVICE_NAME="agent-subscription-kicker.service"
readonly SERVICE_RESTART_SECONDS=15
readonly SERVICE_TIMEOUT_STOP_SECONDS=30
readonly MESSAGE_PUSHER_TIMEOUT_SECONDS=10

action="run"
interval_seconds=$DEFAULT_INTERVAL_SECONDS
proxy_url=""
run_once=0
stop_requested=0
adapt_to_inactive_codex_official=0
adapt_to_inactive_codex_official_acceleration=0
method_setting=$DEFAULT_METHODS
provider_setting=$DEFAULT_PROVIDERS
local_auth_file_option_seen=0
reset_at_tolerance_setting="auto"
reset_at_tolerance_seconds=0
quota_method_has_local=0
quota_method_has_global=0
quota_method_has_cc_switch_cli=0
message_pusher_url=""
message_pusher_username=""
message_pusher_channel=""
message_pusher_token_file=""
message_pusher_option_seen=0
message_pusher_enabled=0

declare -A last_resets_at=()
declare -a quota_methods=()
declare -a codex_provider_ids=()
declare -a local_auth_files=()
declare -A cached_official_auth_json=()
declare -A cached_official_auth_source=()
declare -A kick_failure_notification_active=()
provider_check_result=""
declare -a service_exec_arguments=()

usage() {
    cat <<'EOF'
Usage:
  agent-subscription-kicker.sh [OPTIONS]
  agent-subscription-kicker.sh install [OPTIONS]
  agent-subscription-kicker.sh uninstall

Poll the Codex subscription quota in the foreground and kick a newly reset
quota window with one minimal, ephemeral Codex request.

Actions:
  install            Generate and start the user-systemd service.
  uninstall          Stop, disable, and remove the user-systemd service.

Options:
  --proxy URL       Set HTTP(S)/FTP/all proxy variables for child commands.
  --method LIST     Comma-separated auth methods (default: local,global,cc-switch-cli).
                    Supported methods: local, global, cc-switch-cli.
  --providers LIST  Comma-separated cc-switch-cli provider IDs
                    (default: codex-official). Multiple providers support
                    local and cc-switch-cli methods, but not global.
  --local-auth-file PATH
                    Override the local method's default ./auth.json. Repeat
                    once per provider, in --providers order, when monitoring
                    multiple providers with the local method.
  --interval SECS   Poll interval in seconds (default: 60).
  --reset-at-tolerance SECS|auto
                    Ignore resetAt fluctuations up to this many seconds.
                    auto uses interval / 4 (default: auto).
  --message-pusher-url URL
                    Base URL of a message-pusher service.
  --message-pusher-username USER
                    Target message-pusher username.
  --message-pusher-channel NAME
                    Configured message-pusher channel name.
  --message-pusher-token-file PATH
                    Absolute path containing the push token. The token is read
                    at send time and is never placed in service arguments.
  --once            Query and process one snapshot, then exit (foreground only).
  --adapt-to-cc-switch-cli-inactive-codex-official
                    Temporarily activate the monitored provider and retry when
                    its quota query fails while another provider is active.
  --adapt-to-cc-switch-cli-inactive-codex-official-acceleration
                    Cache each monitored provider's official auth after a
                    switch and try it directly before the cc-switch-cli method.
                    This also enables the inactive-official fallback.
  -h, --help        Show this help text.

The proxy is not configured when --proxy is omitted; inherited environment
variables are preserved. Multiple providers have independent auth caches,
quota state, and kicks. The generated user service always enables the
acceleration option.
EOF
}

die() {
    printf '%s: %s\n' "$SCRIPT_NAME" "$*" >&2
    exit 2
}

log() {
    printf '[%s] %s\n' "$(date '+%Y-%m-%dT%H:%M:%S%z')" "$*" >&2
}

require_command() {
    local command_name=$1
    command -v "$command_name" >/dev/null 2>&1 || die "required command not found: $command_name"
}

parse_positive_integer() {
    local option_name=$1
    local option_value=$2
    [[ "$option_value" =~ ^[1-9][0-9]*$ ]] || die "$option_name must be a positive integer: $option_value"
}

parse_nonnegative_integer() {
    local option_name=$1
    local option_value=$2
    [[ "$option_value" =~ ^[0-9]+$ ]] || die "$option_name must be a non-negative integer: $option_value"
}

parse_method_list() {
    local method_list=$1
    local method_name
    local -a parsed_methods=()

    [[ -n "$method_list" ]] || die "--method requires at least one method"
    IFS=',' read -r -a parsed_methods <<<"$method_list"
    ((${#parsed_methods[@]} > 0)) || die "--method requires at least one method"

    quota_methods=()
    quota_method_has_local=0
    quota_method_has_global=0
    quota_method_has_cc_switch_cli=0
    for method_name in "${parsed_methods[@]}"; do
        method_name=${method_name//[[:space:]]/}
        case "$method_name" in
            local|global|cc-switch-cli)
                quota_methods+=("$method_name")
                case "$method_name" in
                    local) quota_method_has_local=1 ;;
                    global) quota_method_has_global=1 ;;
                    cc-switch-cli) quota_method_has_cc_switch_cli=1 ;;
                esac
                ;;
            *)
                die "--method contains unsupported method: $method_name"
                ;;
        esac
    done
}

parse_provider_list() {
    local provider_list=$1
    local provider_id
    local -a parsed_providers=()
    local -A seen_provider_ids=()

    [[ -n "$provider_list" ]] || die "--providers requires at least one provider ID"
    [[ "$provider_list" != ,* && "$provider_list" != *, && "$provider_list" != *,,* ]] ||
        die "--providers contains an empty provider ID"
    IFS=',' read -r -a parsed_providers <<<"$provider_list"
    ((${#parsed_providers[@]} > 0)) || die "--providers requires at least one provider ID"

    codex_provider_ids=()
    for provider_id in "${parsed_providers[@]}"; do
        provider_id=${provider_id//[[:space:]]/}
        [[ -n "$provider_id" ]] || die "--providers contains an empty provider ID"
        [[ "$provider_id" =~ ^[A-Za-z0-9][A-Za-z0-9._:-]*$ ]] ||
            die "--providers contains an invalid provider ID: $provider_id"
        [[ -z "${seen_provider_ids[$provider_id]-}" ]] ||
            die "--providers contains a duplicate provider ID: $provider_id"
        seen_provider_ids["$provider_id"]=1
        codex_provider_ids+=("$provider_id")
    done

    provider_setting=$(IFS=,; printf '%s' "${codex_provider_ids[*]}")
}

if (($# > 0)); then
    case "$1" in
        install|uninstall)
            action=$1
            shift
            ;;
    esac
fi

while (($# > 0)); do
    case "$1" in
        --proxy)
            (($# >= 2)) || die "--proxy requires a URL"
            proxy_url=$2
            [[ -n "$proxy_url" ]] || die "--proxy requires a non-empty URL"
            shift 2
            ;;
        --method)
            (($# >= 2)) || die "--method requires a comma-separated method list"
            method_setting=$2
            shift 2
            ;;
        --providers)
            (($# >= 2)) || die "--providers requires a comma-separated provider list"
            provider_setting=$2
            shift 2
            ;;
        --local-auth-file)
            (($# >= 2)) || die "--local-auth-file requires a path"
            [[ -n "$2" ]] || die "--local-auth-file requires a non-empty path"
            local_auth_files+=("$2")
            local_auth_file_option_seen=1
            shift 2
            ;;
        --interval)
            (($# >= 2)) || die "--interval requires seconds"
            parse_positive_integer "--interval" "$2"
            interval_seconds=$2
            shift 2
            ;;
        --reset-at-tolerance)
            (($# >= 2)) || die "--reset-at-tolerance requires seconds or auto"
            if [[ "$2" != "auto" ]]; then
                parse_nonnegative_integer "--reset-at-tolerance" "$2"
            fi
            reset_at_tolerance_setting=$2
            shift 2
            ;;
        --message-pusher-url)
            (($# >= 2)) || die "--message-pusher-url requires a URL"
            [[ -n "$2" ]] || die "--message-pusher-url requires a non-empty URL"
            message_pusher_url=$2
            message_pusher_option_seen=1
            shift 2
            ;;
        --message-pusher-username)
            (($# >= 2)) || die "--message-pusher-username requires a username"
            [[ -n "$2" ]] || die "--message-pusher-username requires a non-empty username"
            message_pusher_username=$2
            message_pusher_option_seen=1
            shift 2
            ;;
        --message-pusher-channel)
            (($# >= 2)) || die "--message-pusher-channel requires a channel name"
            [[ -n "$2" ]] || die "--message-pusher-channel requires a non-empty channel name"
            message_pusher_channel=$2
            message_pusher_option_seen=1
            shift 2
            ;;
        --message-pusher-token-file)
            (($# >= 2)) || die "--message-pusher-token-file requires a path"
            [[ -n "$2" ]] || die "--message-pusher-token-file requires a non-empty path"
            message_pusher_token_file=$2
            message_pusher_option_seen=1
            shift 2
            ;;
        --once)
            run_once=1
            shift
            ;;
        --adapt-to-cc-switch-cli-inactive-codex-official)
            adapt_to_inactive_codex_official=1
            shift
            ;;
        --adapt-to-cc-switch-cli-inactive-codex-official-acceleration)
            adapt_to_inactive_codex_official_acceleration=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            die "unknown option: $1 (try --help)"
            ;;
    esac
done

parse_method_list "$method_setting"
parse_provider_list "$provider_setting"
if ((${#codex_provider_ids[@]} > 1)); then
    if ((quota_method_has_global == 1)); then
        die "multiple providers do not support the global auth method"
    fi
    if ((quota_method_has_local == 1)); then
        if ((${#local_auth_files[@]} != ${#codex_provider_ids[@]})); then
            die "multiple providers with the local method require exactly one --local-auth-file per provider"
        fi
    elif ((local_auth_file_option_seen == 1)); then
        die "multiple providers accept --local-auth-file only when --method includes local"
    fi
    if ((quota_method_has_cc_switch_cli == 1)); then
        # Multi-provider cc-switch-cli correctness depends on activating each
        # provider long enough to capture its distinct global OAuth state.
        adapt_to_inactive_codex_official=1
        adapt_to_inactive_codex_official_acceleration=1
    fi
else
    if ((${#local_auth_files[@]} == 0)); then
        local_auth_files=("auth.json")
    elif ((${#local_auth_files[@]} > 1)); then
        die "a single provider accepts at most one --local-auth-file"
    fi
fi
if ((adapt_to_inactive_codex_official_acceleration == 1)); then
    # Acceleration is the fast path for the existing adaptation behavior; a
    # cache miss must still be able to switch once and populate the cache.
    adapt_to_inactive_codex_official=1
fi

if [[ "$action" == "install" && $run_once -eq 1 ]]; then
    die "--once cannot be used with install"
fi
if [[ "$action" == "uninstall" ]] &&
    { [[ -n "$proxy_url" ]] || ((run_once == 1)) ||
      ((adapt_to_inactive_codex_official == 1)) ||
      ((adapt_to_inactive_codex_official_acceleration == 1)) ||
      ((interval_seconds != DEFAULT_INTERVAL_SECONDS)) ||
      [[ "$reset_at_tolerance_setting" != "auto" ]] ||
      [[ "$method_setting" != "$DEFAULT_METHODS" ]] ||
      [[ "$provider_setting" != "$DEFAULT_PROVIDERS" ]] ||
      ((local_auth_file_option_seen == 1)) ||
      ((message_pusher_option_seen == 1)); }; then
    die "uninstall does not accept runtime options"
fi

if ((message_pusher_option_seen == 1)); then
    if [[ -z "$message_pusher_url" || -z "$message_pusher_username" ||
          -z "$message_pusher_channel" || -z "$message_pusher_token_file" ]]; then
        die "message-pusher notifications require --message-pusher-url, --message-pusher-username, --message-pusher-channel, and --message-pusher-token-file"
    fi
    while [[ "$message_pusher_url" == */ ]]; do
        message_pusher_url=${message_pusher_url%/}
    done
    [[ "$message_pusher_url" =~ ^https?://[^/[:space:]]+(/[^[:space:]]*)?$ ]] ||
        die "--message-pusher-url must be an HTTP(S) base URL: $message_pusher_url"
    [[ "$message_pusher_username" =~ ^[A-Za-z0-9._~-]+$ ]] ||
        die "--message-pusher-username contains unsupported URL-path characters"
    [[ "$message_pusher_token_file" == /* ]] ||
        die "--message-pusher-token-file must be an absolute path"
    [[ -f "$message_pusher_token_file" ]] ||
        die "message-pusher token file does not exist: $message_pusher_token_file"
    [[ -r "$message_pusher_token_file" ]] ||
        die "message-pusher token file is not readable: $message_pusher_token_file"
    message_pusher_enabled=1
fi

if [[ "$reset_at_tolerance_setting" == "auto" ]]; then
    reset_at_tolerance_seconds=$((10#$interval_seconds / 4))
else
    reset_at_tolerance_seconds=$((10#$reset_at_tolerance_setting))
fi

systemd_user_service_path() {
    local user_config_dir

    if [[ -n "${XDG_CONFIG_HOME:-}" ]]; then
        user_config_dir=$XDG_CONFIG_HOME
    else
        user_config_dir=${HOME:-}/.config
    fi
    [[ -n "$user_config_dir" ]] || die "HOME or XDG_CONFIG_HOME is required"
    [[ "$user_config_dir" == /* ]] || die "XDG_CONFIG_HOME must be an absolute path"
    printf '%s/systemd/user/%s\n' "$user_config_dir" "$SERVICE_NAME"
}

resolve_script_path() {
    local script_path=$0
    local resolved_path

    if [[ "$script_path" != /* ]]; then
        script_path="$PWD/$script_path"
    fi
    if resolved_path=$(readlink -f -- "$script_path" 2>/dev/null); then
        script_path=$resolved_path
    else
        script_path=$(cd -- "$(dirname -- "$script_path")" && pwd -P)/$(basename -- "$script_path") || return 1
    fi
    printf '%s\n' "$script_path"
}

systemd_quote_arg() {
    local value=$1

    value=${value//\\/\\\\}
    value=${value//\"/\\\"}
    value=${value//%/%%}
    printf '"%s"' "$value"
}

shell_quote_arg() {
    local value=$1

    value=${value//\'/\'\\\'\'}
    printf "'%s'" "$value"
}

build_service_arguments() {
    local bash_path=$1
    local script_path=$2
    local local_auth_file

    service_exec_arguments=(
        "$bash_path"
        "$script_path"
        --method
        "$method_setting"
        --providers
        "$provider_setting"
        --interval
        "$interval_seconds"
        --reset-at-tolerance
        "$reset_at_tolerance_setting"
    )
    if ((local_auth_file_option_seen == 1)); then
        for local_auth_file in "${local_auth_files[@]}"; do
            service_exec_arguments+=(--local-auth-file "$local_auth_file")
        done
    fi
    if ((message_pusher_enabled == 1)); then
        service_exec_arguments+=(
            --message-pusher-url "$message_pusher_url"
            --message-pusher-username "$message_pusher_username"
            --message-pusher-channel "$message_pusher_channel"
            --message-pusher-token-file "$message_pusher_token_file"
        )
    fi
    if [[ -n "$proxy_url" ]]; then
        service_exec_arguments+=(--proxy "$proxy_url")
    fi
    if ((adapt_to_inactive_codex_official == 1)); then
        service_exec_arguments+=(--adapt-to-cc-switch-cli-inactive-codex-official)
    fi
    # The installed resident service uses the direct-auth cache fast path by
    # default. The option also enables the existing switch-on-cache-miss path.
    service_exec_arguments+=(--adapt-to-cc-switch-cli-inactive-codex-official-acceleration)
}

write_service_wrapper() {
    local wrapper_file=$1
    local temporary_file
    local argument
    local -a quoted_arguments

    quoted_arguments=()
    for argument in "${service_exec_arguments[@]}"; do
        quoted_arguments+=("$(shell_quote_arg "$argument")")
    done

    if ! temporary_file=$(mktemp "${wrapper_file}.XXXXXX"); then
        die "cannot create temporary service wrapper: $wrapper_file"
    fi
    if ! {
        printf '#!/usr/bin/env bash\n'
        printf 'set -u\n'
        printf 'set -o pipefail\n\n'
        printf 'exec %s\n' "${quoted_arguments[*]}"
    } >"$temporary_file"; then
        rm -f -- "$temporary_file"
        die "cannot write service wrapper: $wrapper_file"
    fi
    chmod 0755 "$temporary_file" || {
        rm -f -- "$temporary_file"
        die "cannot set service wrapper permissions: $wrapper_file"
    }
    if ! mv -f -- "$temporary_file" "$wrapper_file"; then
        rm -f -- "$temporary_file"
        die "cannot install service wrapper: $wrapper_file"
    fi
}

write_service_unit() {
    local service_file=$1
    local wrapper_path=$2
    local script_dir=$3
    local user_home=$4
    local path_value=$5
    local temporary_file
    local -a quoted_arguments

    quoted_arguments=("$(systemd_quote_arg "$wrapper_path")")

    if ! temporary_file=$(mktemp "${service_file}.XXXXXX"); then
        die "cannot create temporary service file: $service_file"
    fi
    if ! {
        printf '[Unit]\n'
        printf 'Description=Agent subscription quota kicker\n'
        printf 'Wants=network-online.target\n'
        printf 'After=network-online.target\n\n'
        printf '[Service]\n'
        printf 'Type=simple\n'
        printf 'WorkingDirectory=%s\n' "$script_dir"
        printf 'Environment=HOME=%s\n' "$user_home"
        printf 'Environment=PATH=%s\n' "$path_value"
        printf 'ExecStart=%s\n' "${quoted_arguments[*]}"
        printf 'Restart=on-failure\n'
        printf 'RestartSec=%ss\n' "$SERVICE_RESTART_SECONDS"
        printf 'KillSignal=SIGTERM\n'
        printf 'TimeoutStopSec=%ss\n\n' "$SERVICE_TIMEOUT_STOP_SECONDS"
        printf '[Install]\n'
        printf 'WantedBy=default.target\n'
    } >"$temporary_file"; then
        rm -f -- "$temporary_file"
        die "cannot write service file: $service_file"
    fi
    chmod 0644 "$temporary_file" || {
        rm -f -- "$temporary_file"
        die "cannot set service file permissions: $service_file"
    }
    if ! mv -f -- "$temporary_file" "$service_file"; then
        rm -f -- "$temporary_file"
        die "cannot install service file: $service_file"
    fi
}

install_service() {
    local service_file
    local service_dir
    local script_path
    local script_dir
    local wrapper_path
    local bash_path
    local user_home
    local path_value

    require_command systemctl
    require_command mkdir
    require_command mktemp
    require_command mv
    require_command readlink

    user_home=${HOME:-}
    [[ -n "$user_home" && "$user_home" == /* ]] || die "HOME must be an absolute path for install"
    service_file=$(systemd_user_service_path)
    service_dir=${service_file%/*}
    script_path=$(resolve_script_path) || die "cannot resolve script path"
    script_dir=${script_path%/*}
    wrapper_path="$script_dir/commands/service.sh"
    bash_path=$(command -v bash) || die "cannot resolve bash path"
    path_value=${PATH:-/usr/local/bin:/usr/bin:/bin}

    mkdir -p -- "$service_dir" "$script_dir/commands" ||
        die "cannot create service directories"
    build_service_arguments "$bash_path" "$script_path"
    write_service_wrapper "$wrapper_path"
    write_service_unit "$service_file" "$wrapper_path" "$script_dir" "$user_home" "$path_value"
    systemctl --user daemon-reload || die "user systemd daemon-reload failed"
    systemctl --user enable "$SERVICE_NAME" || die "cannot enable $SERVICE_NAME"
    systemctl --user restart "$SERVICE_NAME" || die "cannot start $SERVICE_NAME"
    if ! systemctl --user is-active --quiet "$SERVICE_NAME"; then
        die "$SERVICE_NAME did not become active"
    fi
    log "installed and started $SERVICE_NAME at $service_file"
}

uninstall_service() {
    local service_file

    require_command systemctl
    service_file=$(systemd_user_service_path)

    if [[ -e "$service_file" ]]; then
        systemctl --user disable --now "$SERVICE_NAME" || die "cannot stop and disable $SERVICE_NAME"
    else
        systemctl --user stop "$SERVICE_NAME" >/dev/null 2>&1 || true
        systemctl --user disable "$SERVICE_NAME" >/dev/null 2>&1 || true
    fi
    rm -f -- "$service_file" || die "cannot remove service file: $service_file"
    systemctl --user daemon-reload || die "user systemd daemon-reload failed"
    log "uninstalled $SERVICE_NAME from $service_file"
}

if [[ "$action" == "install" ]]; then
    install_service
    exit 0
fi
if [[ "$action" == "uninstall" ]]; then
    uninstall_service
    exit 0
fi

require_command "$CC_SWITCH_CLI_COMMAND"
require_command codex
require_command curl
require_command jq
require_command flock
require_command date
require_command mktemp

open_lock_file() {
    exec 9>"$1"
}

lock_opened=0
lock_path=""
for runtime_dir in "${XDG_RUNTIME_DIR:-}" "${TMPDIR:-}" "/tmp"; do
    [[ -n "$runtime_dir" && -d "$runtime_dir" && -w "$runtime_dir" ]] || continue
    lock_path="$runtime_dir/agent-subscription-kicker.${UID}.lock"
    if open_lock_file "$lock_path" 2>/dev/null; then
        lock_opened=1
        break
    fi
done
((lock_opened == 1)) || die "cannot open a writable runtime lock directory"
flock -n 9 || die "another $SCRIPT_NAME instance is already running"

run_with_proxy() {
    if [[ -n "$proxy_url" ]]; then
        env \
            "http_proxy=$proxy_url" \
            "https_proxy=$proxy_url" \
            "ftp_proxy=$proxy_url" \
            "all_proxy=$proxy_url" \
            "HTTP_PROXY=$proxy_url" \
            "HTTPS_PROXY=$proxy_url" \
            "FTP_PROXY=$proxy_url" \
            "ALL_PROXY=$proxy_url" \
            "no_proxy=localhost,127.0.0.1,::1" \
            "NO_PROXY=localhost,127.0.0.1,::1" \
            "$@"
    else
        "$@"
    fi
}

global_auth_file_path() {
    local codex_home=${CODEX_HOME:-}

    if [[ -n "$codex_home" ]]; then
        printf '%s/auth.json\n' "$codex_home"
    else
        printf '%s/.codex/auth.json\n' "${HOME:-}"
    fi
}

auth_json_is_valid() {
    local auth_json=$1

    jq -e '
        type == "object"
        and .auth_mode == "chatgpt"
        and (.tokens | type == "object")
        and (.tokens.access_token | type == "string" and length > 0)
    ' <<<"$auth_json" >/dev/null 2>&1
}

read_auth_file() {
    local auth_file=$1
    local method_name=$2
    local auth_json

    if [[ ! -f "$auth_file" ]]; then
        log "auth method=$method_name unavailable: auth file does not exist: $auth_file"
        return 1
    fi
    if [[ ! -r "$auth_file" ]]; then
        log "auth method=$method_name unavailable: auth file is not readable: $auth_file"
        return 1
    fi
    if ! auth_json=$(<"$auth_file"); then
        log "auth method=$method_name unavailable: cannot read auth file: $auth_file"
        return 1
    fi
    if ! auth_json_is_valid "$auth_json"; then
        log "auth method=$method_name unavailable: malformed or unsupported auth.json: $auth_file"
        return 1
    fi

    printf '%s\n' "$auth_json"
}

cache_official_auth_json() {
    local provider_id=$1
    local auth_json=$2
    local source=$3

    if ! auth_json_is_valid "$auth_json"; then
        log "provider=$provider_id official auth cache skipped: malformed auth.json from $source"
        return 1
    fi
    cached_official_auth_json["$provider_id"]=$auth_json
    cached_official_auth_source["$provider_id"]=$source
    log "provider=$provider_id cached official auth from $source (process-local)"
}

cache_official_auth_from_global_file() {
    local provider_id=$1
    local auth_file
    local auth_json

    auth_file=$(global_auth_file_path)
    if ! auth_json=$(read_auth_file "$auth_file" "official-cache:$provider_id"); then
        log "provider=$provider_id official auth cache unavailable after switching: $auth_file"
        return 1
    fi
    cache_official_auth_json "$provider_id" "$auth_json" "$auth_file"
}

invalidate_official_auth_cache() {
    local provider_id=$1

    cached_official_auth_json["$provider_id"]=""
    cached_official_auth_source["$provider_id"]=""
    log "provider=$provider_id invalidated cached official auth after direct query failure"
}

normalize_wham_usage() {
    local usage_json=$1

    jq -e -c '
        def as_number: try tonumber catch null;
        [
            .rate_limit.primary_window?,
            .rate_limit.secondary_window?
        ]
        | map(select(type == "object"))
        | map(
            (.used_percent | as_number) as $utilization
            | (.reset_at | as_number) as $reset_at
            | (.limit_window_seconds | as_number) as $window_seconds
            | select(
                $utilization != null
                and $reset_at != null
                and $window_seconds != null
                and $window_seconds > 0
              )
            | {
                name: (if $window_seconds >= 86400 then "seven_day" else "five_hour" end),
                utilization: $utilization,
                resetsAt: ($reset_at | floor | tostring)
              }
          )
        | if length == 0 then
            error("no usable rate-limit windows")
          else
            {
                status: "ok",
                available: true,
                result: {
                    type: "subscription",
                    quota: {
                        success: true,
                        credentialStatus: "valid",
                        tiers: .
                    }
                }
            }
          end
    ' <<<"$usage_json"
}

fetch_direct_quota_from_auth_json() {
    local auth_json=$1
    local method_name=$2
    local access_token
    local account_id
    local usage_output
    local usage_status
    local usage_stderr_file
    local normalized_usage
    local -a curl_headers

    if ! auth_json_is_valid "$auth_json"; then
        log "auth method=$method_name unavailable: malformed or unsupported auth.json"
        return "$QUOTA_QUERY_FAILED"
    fi
    if ! access_token=$(jq -er '.tokens.access_token' <<<"$auth_json" 2>/dev/null); then
        log "auth method=$method_name unavailable: auth.json has no access token"
        return "$QUOTA_QUERY_FAILED"
    fi
    account_id=$(jq -r '.tokens.account_id // empty | select(type == "string" and length > 0)' \
        <<<"$auth_json" 2>/dev/null) || account_id=""

    if ! usage_stderr_file=$(mktemp "${TMPDIR:-/tmp}/agent-subscription-kicker.XXXXXX"); then
        log "direct quota query failed (method=$method_name): cannot create temporary stderr file"
        return "$QUOTA_QUERY_FAILED"
    fi

    curl_headers=(
        -H "Authorization: Bearer $access_token"
        -H "User-Agent: codex-cli"
        -H "Accept: application/json"
    )
    if [[ -n "$account_id" ]]; then
        curl_headers+=(-H "ChatGPT-Account-Id: $account_id")
    fi

    usage_output=$(run_with_proxy curl \
        --fail-with-body \
        --silent \
        --show-error \
        --max-time 10 \
        "${curl_headers[@]}" \
        "$WHAM_USAGE_URL" 2>"$usage_stderr_file")
    usage_status=$?
    if ((usage_status != 0)); then
        log "direct quota query failed (method=$method_name exit=$usage_status)"
        log_quota_response "$usage_output"
        log_command_stderr "direct quota command" "$usage_stderr_file"
        rm -f -- "$usage_stderr_file"
        return "$QUOTA_QUERY_FAILED"
    fi

    if ! normalized_usage=$(normalize_wham_usage "$usage_output"); then
        log "direct quota response was unavailable or malformed (method=$method_name)"
        log_quota_response "$usage_output"
        log_command_stderr "direct quota command" "$usage_stderr_file"
        rm -f -- "$usage_stderr_file"
        return "$QUOTA_QUERY_FAILED"
    fi

    rm -f -- "$usage_stderr_file"
    printf '%s\n' "$normalized_usage"
}

fetch_direct_quota_from_auth_file() {
    local auth_file=$1
    local method_name=$2
    local auth_json
    local normalized_usage

    if ! auth_json=$(read_auth_file "$auth_file" "$method_name"); then
        return "$QUOTA_QUERY_FAILED"
    fi
    if ! normalized_usage=$(fetch_direct_quota_from_auth_json "$auth_json" "$method_name"); then
        return "$QUOTA_QUERY_FAILED"
    fi

    if [[ "$method_name" == "global" ]] &&
        ((adapt_to_inactive_codex_official_acceleration == 1)); then
        cache_official_auth_json "${codex_provider_ids[0]}" "$auth_json" "$auth_file" || true
    fi
    printf '%s\n' "$normalized_usage"
}

log_quota_response() {
    local response=$1
    local compact_response

    if [[ -z "$response" ]]; then
        log "quota response: <empty>"
    elif compact_response=$(jq -c . <<<"$response" 2>/dev/null); then
        log "quota response: $compact_response"
    else
        log "quota response (non-JSON): $response"
    fi
}

log_command_stderr() {
    local command_label=$1
    local stderr_file=$2
    local stderr_line

    [[ -s "$stderr_file" ]] || return 0
    while IFS= read -r stderr_line || [[ -n "$stderr_line" ]]; do
        log "$command_label stderr: $stderr_line"
    done <"$stderr_file"
}

fetch_quota_json() {
    local provider_id=$1
    local query_output
    local query_status
    local query_stderr_file

    if ! query_stderr_file=$(mktemp "${TMPDIR:-/tmp}/agent-subscription-kicker.XXXXXX"); then
        log "quota query failed: cannot create temporary stderr file"
        return 1
    fi

    query_output=$(run_with_proxy \
        "$CC_SWITCH_CLI_COMMAND" --app codex provider quota "$provider_id" --json 2>"$query_stderr_file")
    query_status=$?
    if ((query_status != 0)); then
        log "quota query command failed (exit=$query_status)"
        log_quota_response "$query_output"
        log_command_stderr "quota command" "$query_stderr_file"
        rm -f "$query_stderr_file"
        return "$QUOTA_QUERY_FAILED"
    fi

    if ! jq -e \
        '(.status == "ok") and
         (.available == true) and
         (.result.type == "subscription") and
         (.result.quota.success == true) and
         (.result.quota.credentialStatus == "valid") and
         (.result.quota.tiers | type == "array")' \
        <<<"$query_output" >/dev/null 2>&1; then
        log "quota query returned unavailable or malformed subscription data"
        log_quota_response "$query_output"
        log_command_stderr "quota command" "$query_stderr_file"
        rm -f "$query_stderr_file"
        return "$QUOTA_QUERY_FAILED"
    fi

    rm -f "$query_stderr_file"
    printf '%s\n' "$query_output"
}

get_current_codex_provider_id() {
    local current_output
    local current_status
    local current_stderr_file
    local current_line
    local current_provider_id=""

    if ! current_stderr_file=$(mktemp "${TMPDIR:-/tmp}/agent-subscription-kicker.XXXXXX"); then
        log "current provider query failed: cannot create temporary stderr file"
        return 1
    fi

    current_output=$(run_with_proxy \
        "$CC_SWITCH_CLI_COMMAND" --app codex provider current 2>"$current_stderr_file")
    current_status=$?
    if ((current_status != 0)); then
        log "current provider query failed (exit=$current_status)"
        log_command_stderr "current provider command" "$current_stderr_file"
        rm -f "$current_stderr_file"
        return 1
    fi
    rm -f "$current_stderr_file"

    while IFS= read -r current_line || [[ -n "$current_line" ]]; do
        if [[ "$current_line" =~ ^[[:space:]]*ID:[[:space:]]*(.+)$ ]]; then
            current_provider_id=${BASH_REMATCH[1]}
            break
        fi
    done <<<"$current_output"

    if [[ -z "$current_provider_id" ]]; then
        log "current provider query failed: could not parse provider ID"
        return 1
    fi

    printf '%s\n' "$current_provider_id"
}

switch_codex_provider() {
    local provider_id=$1
    local switch_status
    local switch_stderr_file

    if ! switch_stderr_file=$(mktemp "${TMPDIR:-/tmp}/agent-subscription-kicker.XXXXXX"); then
        log "provider switch failed: cannot create temporary stderr file"
        return 1
    fi

    run_with_proxy "$CC_SWITCH_CLI_COMMAND" --app codex use "$provider_id" \
        >/dev/null 2>"$switch_stderr_file"
    switch_status=$?
    if ((switch_status != 0)); then
        log "provider switch to $provider_id failed (exit=$switch_status)"
        log_command_stderr "provider switch command" "$switch_stderr_file"
        rm -f "$switch_stderr_file"
        return 1
    fi

    rm -f "$switch_stderr_file"
}

log_check_result() {
    local result=$1

    log "check result: $result"
}

try_cached_official_quota() {
    local provider_id=$1
    local cached_auth
    local cached_source
    local direct_output

    ((adapt_to_inactive_codex_official_acceleration == 1)) || return 1
    cached_auth=${cached_official_auth_json["$provider_id"]-}
    [[ -n "$cached_auth" ]] || return 1
    cached_source=${cached_official_auth_source["$provider_id"]-}

    log "provider=$provider_id trying cached official auth before cc-switch-cli method: $cached_source"
    if direct_output=$(fetch_direct_quota_from_auth_json \
        "$cached_auth" "cached-official:$provider_id"); then
        log "provider=$provider_id quota query method=cc-switch-cli used cached official auth"
        process_quota "$provider_id" "$direct_output"
        return $?
    fi

    invalidate_official_auth_cache "$provider_id"
    return 1
}

query_single_provider_quota() {
    local provider_id=$1
    local method
    local query_output
    local query_status
    local direct_output
    local current_provider_id
    local retry_output
    local retry_status
    local restore_status

    for method in "${quota_methods[@]}"; do
        case "$method" in
            local)
                if direct_output=$(fetch_direct_quota_from_auth_file "${local_auth_files[0]}" "local"); then
                    log "quota query method=local succeeded"
                    process_quota "$provider_id" "$direct_output"
                    return $?
                fi
                ;;
            global)
                if direct_output=$(fetch_direct_quota_from_auth_file "$(global_auth_file_path)" "global"); then
                    log "quota query method=global succeeded"
                    process_quota "$provider_id" "$direct_output"
                    return $?
                fi
                ;;
            cc-switch-cli)
                if try_cached_official_quota "$provider_id"; then
                    return 0
                fi

                query_output=$(fetch_quota_json "$provider_id")
                query_status=$?
                if ((query_status == 0)); then
                    log "quota query method=cc-switch-cli succeeded"
                    process_quota "$provider_id" "$query_output"
                    return $?
                fi

                if ((adapt_to_inactive_codex_official == 0)); then
                    continue
                fi

                if ! current_provider_id=$(get_current_codex_provider_id); then
                    continue
                fi
                if [[ "$current_provider_id" == "$provider_id" ]]; then
                    log "quota query failed while $provider_id is already current; no adaptation"
                    continue
                fi

                log "quota query failed while current provider=$current_provider_id; temporarily switching to $provider_id"
                if ! switch_codex_provider "$provider_id"; then
                    continue
                fi
                if ((adapt_to_inactive_codex_official_acceleration == 1)); then
                    cache_official_auth_from_global_file "$provider_id" || true
                fi

                retry_output=$(fetch_quota_json "$provider_id")
                retry_status=$?

                log "restoring Codex provider=$current_provider_id"
                switch_codex_provider "$current_provider_id"
                restore_status=$?
                if ((restore_status != 0)); then
                    log "failed to restore Codex provider=$current_provider_id; quota result will not be processed"
                    provider_check_result="quota query failed; provider restoration failed; poll aborted"
                    return "$PROVIDER_RESTORE_FAILED"
                fi

                if ((retry_status == 0)); then
                    log "quota query method=cc-switch-cli succeeded after provider adaptation"
                    process_quota "$provider_id" "$retry_output"
                    return $?
                fi
                ;;
        esac
    done

    provider_check_result="quota query failed; no kick"
    return "$QUOTA_QUERY_FAILED"
}

query_multi_provider_cc_switch_cli_quota() {
    local provider_id=$1
    local original_provider_id=$2
    local switched_provider=0
    local query_output
    local query_status
    local restore_status

    if try_cached_official_quota "$provider_id"; then
        return 0
    fi

    if [[ "$original_provider_id" != "$provider_id" ]]; then
        log "provider=$provider_id activating provider for quota/cache refresh; original provider=$original_provider_id"
        if ! switch_codex_provider "$provider_id"; then
            log "provider=$provider_id activation failed; ensuring original provider=$original_provider_id"
            switch_codex_provider "$original_provider_id"
            restore_status=$?
            if ((restore_status != 0)); then
                log "failed to restore Codex provider=$original_provider_id after activation failure"
                provider_check_result="quota query failed; provider restoration failed; poll aborted"
                return "$PROVIDER_RESTORE_FAILED"
            fi
            provider_check_result="quota query failed; no kick"
            return "$QUOTA_QUERY_FAILED"
        fi
        switched_provider=1
    fi

    cache_official_auth_from_global_file "$provider_id" || true
    query_output=$(fetch_quota_json "$provider_id")
    query_status=$?

    if ((switched_provider == 1)); then
        log "provider=$provider_id restoring Codex provider=$original_provider_id"
        switch_codex_provider "$original_provider_id"
        restore_status=$?
        if ((restore_status != 0)); then
            log "provider=$provider_id failed to restore Codex provider=$original_provider_id; quota result will not be processed"
            provider_check_result="quota query failed; provider restoration failed; poll aborted"
            return "$PROVIDER_RESTORE_FAILED"
        fi
    fi

    if ((query_status == 0)); then
        log "provider=$provider_id quota query method=cc-switch-cli succeeded after provider activation"
        process_quota "$provider_id" "$query_output"
        return $?
    fi

    provider_check_result="quota query failed; no kick"
    return "$QUOTA_QUERY_FAILED"
}

query_multi_provider_quota() {
    local provider_id=$1
    local provider_index=$2
    local original_provider_id=$3
    local method
    local direct_output
    local method_status
    local local_auth_file

    for method in "${quota_methods[@]}"; do
        case "$method" in
            local)
                local_auth_file=${local_auth_files[$provider_index]}
                if direct_output=$(fetch_direct_quota_from_auth_file \
                    "$local_auth_file" "local:$provider_id"); then
                    log "provider=$provider_id quota query method=local succeeded"
                    process_quota "$provider_id" "$direct_output"
                    return $?
                fi
                ;;
            cc-switch-cli)
                query_multi_provider_cc_switch_cli_quota "$provider_id" "$original_provider_id"
                method_status=$?
                if ((method_status == 0 || method_status == PROVIDER_RESTORE_FAILED)); then
                    return "$method_status"
                fi
                ;;
        esac
    done

    provider_check_result="quota query failed; no kick"
    return "$QUOTA_QUERY_FAILED"
}

query_quota() {
    local provider_id
    local original_provider_id=""
    local query_status
    local overall_status=0
    local combined_summary=""
    local summary
    local provider_index=0

    if ((${#codex_provider_ids[@]} == 1)); then
        provider_id=${codex_provider_ids[0]}
        provider_check_result=""
        query_single_provider_quota "$provider_id"
        query_status=$?
        log_check_result "${provider_check_result:-quota query failed; no kick}"
        return "$query_status"
    fi

    if ((quota_method_has_cc_switch_cli == 1)); then
        if ! original_provider_id=$(get_current_codex_provider_id); then
            log_check_result "provider state query failed; no providers checked; no kick"
            return "$QUOTA_QUERY_FAILED"
        fi
    fi

    for provider_id in "${codex_provider_ids[@]}"; do
        provider_check_result=""
        query_multi_provider_quota "$provider_id" "$provider_index" "$original_provider_id"
        query_status=$?
        summary="provider $provider_id: ${provider_check_result:-quota query failed; no kick}"
        if [[ -n "$combined_summary" ]]; then
            combined_summary+=' | '
        fi
        combined_summary+="$summary"
        provider_index=$((provider_index + 1))

        if ((query_status == PROVIDER_RESTORE_FAILED)); then
            overall_status=$PROVIDER_RESTORE_FAILED
            if ((provider_index < ${#codex_provider_ids[@]})); then
                combined_summary+=' | poll aborted; remaining providers not checked'
            fi
            break
        fi
        if ((query_status != 0)); then
            overall_status=$QUOTA_QUERY_FAILED
        fi
    done

    log_check_result "$combined_summary"
    return "$overall_status"
}

read_message_pusher_token() {
    local token

    if [[ ! -f "$message_pusher_token_file" ]]; then
        log "message-pusher notification failed: token file does not exist: $message_pusher_token_file"
        return 1
    fi
    if [[ ! -r "$message_pusher_token_file" ]]; then
        log "message-pusher notification failed: token file is not readable: $message_pusher_token_file"
        return 1
    fi
    if ! token=$(<"$message_pusher_token_file"); then
        log "message-pusher notification failed: cannot read token file: $message_pusher_token_file"
        return 1
    fi
    token=${token%$'\r'}
    if [[ -z "$token" ]]; then
        log "message-pusher notification failed: token file is empty: $message_pusher_token_file"
        return 1
    fi
    if [[ "$token" == *$'\n'* || ! "$token" =~ ^[A-Za-z0-9._~-]+$ ]]; then
        log "message-pusher notification failed: token file must contain one URL-safe token"
        return 1
    fi

    printf '%s\n' "$token"
}

notify_kick_event() {
    local provider_id=$1
    local notification_title=$2
    local notification_content=$3
    local event_name=$4
    local token
    local notification_output
    local notification_status
    local notification_stderr_file

    ((message_pusher_enabled == 1)) || return 0
    if ! token=$(read_message_pusher_token); then
        return 1
    fi
    if ! notification_stderr_file=$(mktemp "${TMPDIR:-/tmp}/agent-subscription-kicker.XXXXXX"); then
        log "provider=$provider_id message-pusher notification failed: cannot create temporary stderr file"
        return 1
    fi

    notification_output=$(
        printf 'header = "Authorization: Bearer %s"\n' "$token" |
            curl \
                --config - \
                --noproxy '*' \
                --fail-with-body \
                --silent \
                --show-error \
                --max-time "$MESSAGE_PUSHER_TIMEOUT_SECONDS" \
                --request POST \
                --data-urlencode "title=$notification_title" \
                --data-urlencode "description=$provider_id" \
                --data-urlencode "content=$notification_content" \
                --data-urlencode "channel=$message_pusher_channel" \
                "$message_pusher_url/push/$message_pusher_username" \
                2>"$notification_stderr_file"
    )
    notification_status=$?
    if ((notification_status != 0)); then
        log "provider=$provider_id message-pusher notification failed (exit=$notification_status; event=$event_name)"
        log_command_stderr "message-pusher command" "$notification_stderr_file"
        rm -f -- "$notification_stderr_file"
        return 1
    fi
    if ! jq -e 'type == "object" and .success == true' \
        <<<"$notification_output" >/dev/null 2>&1; then
        log "provider=$provider_id message-pusher notification failed: response did not report success (event=$event_name)"
        log_command_stderr "message-pusher command" "$notification_stderr_file"
        rm -f -- "$notification_stderr_file"
        return 1
    fi

    rm -f -- "$notification_stderr_file"
    log "provider=$provider_id message-pusher notification succeeded (event=$event_name)"
}

notify_kick_required() {
    local provider_id=$1
    local candidate_summary=$2

    notify_kick_event \
        "$provider_id" \
        "Agent Sub Kicker: Codex Quota Kick Required" \
        "Detected a new 0 util quota window ($candidate_summary 本地时间)" \
        "kick-required"
}

notify_kick_succeeded() {
    local provider_id=$1
    local candidate_summary=$2

    notify_kick_event \
        "$provider_id" \
        "Agent Sub Kicker: Codex Quota Kick Succeeded" \
        "Codex quota kick succeeded ($candidate_summary 本地时间)" \
        "kick-succeeded"
}

notify_kick_failed() {
    local provider_id=$1
    local candidate_summary=$2

    notify_kick_event \
        "$provider_id" \
        "Agent Sub Kicker: Codex Quota Kick Failed" \
        "Codex quota kick failed ($candidate_summary 本地时间)" \
        "kick-failed"
}

kick_codex() {
    local provider_id=$1
    local kick_status
    local kick_stderr_file

    if ! kick_stderr_file=$(mktemp "${TMPDIR:-/tmp}/agent-subscription-kicker.XXXXXX"); then
        log "Codex kick failed: cannot create temporary stderr file"
        return 1
    fi

    # cc-switch-cli's provider selector keeps this request on the monitored
    # provider without changing the user's global Codex provider selection.
    run_with_proxy "$CC_SWITCH_CLI_COMMAND" start codex "$provider_id" -- \
        exec \
        --ephemeral \
        --ignore-user-config \
        --ignore-rules \
        --skip-git-repo-check \
        --sandbox read-only \
        --cd /tmp \
        --color never \
        --model "$CODEX_MODEL" \
        -c "model_reasoning_effort=\"$CODEX_REASONING_EFFORT\"" \
        -c 'model_verbosity="low"' \
        "$KICK_PROMPT" >/dev/null 2>"$kick_stderr_file"
    kick_status=$?

    if ((kick_status != 0)); then
        log "Codex kick command failed (exit=$kick_status)"
        log_command_stderr "kick command" "$kick_stderr_file"
        rm -f "$kick_stderr_file"
        return 1
    fi

    rm -f "$kick_stderr_file"
}

normalize_reset_at() {
    local value=$1

    if [[ "$value" =~ ^[0-9]+$ ]]; then
        printf '%s\n' "$value"
    else
        date --date="$value" +%s 2>/dev/null
    fi
}

format_notification_reset_at() {
    local reset_at=$1

    if [[ "$reset_at" =~ ^[0-9]+$ ]]; then
        date --date="@$reset_at" '+%Y-%m-%d %H:%M:%S' 2>/dev/null ||
            printf '%s\n' "$reset_at"
    else
        printf '%s\n' "$reset_at"
    fi
}

reset_at_is_new_window() {
    local current_reset_at=$1
    local prior_reset_at=$2
    local current_epoch
    local prior_epoch
    local difference_seconds

    [[ -n "$prior_reset_at" ]] || return 0
    [[ "$current_reset_at" != "$prior_reset_at" ]] || return 1

    if [[ "$current_reset_at" =~ ^[0-9]+$ ]]; then
        current_epoch=$current_reset_at
    elif ! current_epoch=$(date --date="$current_reset_at" +%s 2>/dev/null); then
        return 0
    fi
    if [[ "$prior_reset_at" =~ ^[0-9]+$ ]]; then
        prior_epoch=$prior_reset_at
    elif ! prior_epoch=$(date --date="$prior_reset_at" +%s 2>/dev/null); then
        return 0
    fi

    difference_seconds=$((current_epoch - prior_epoch))
    if ((difference_seconds < 0)); then
        difference_seconds=$((-difference_seconds))
    fi

    ((difference_seconds > reset_at_tolerance_seconds))
}

process_quota() {
    local provider_id=$1
    local quota_json=$2
    local tier_name
    local raw_reset_at
    local reset_at
    local utilization
    local utilization_is_zero
    local prior_reset_at
    local state_key
    local reset_changed
    local change_description
    local tier_rows=0
    local candidate_count=0
    local candidate_summary=""
    local notification_candidate_summary=""
    local notification_reset_at
    local tier_index=0
    local combined_summary=""
    local summary
    local index
    local -a candidate_names=()
    local -a candidate_resets_at=()
    local -a candidate_state_keys=()
    local -a candidate_indexes=()
    local -a tier_summaries=()

    while IFS=$'\t' read -r tier_name raw_reset_at utilization utilization_is_zero; do
        [[ -n "$tier_name" && -n "$raw_reset_at" ]] || continue
        tier_rows=$((tier_rows + 1))
        if ! reset_at=$(normalize_reset_at "$raw_reset_at"); then
            # Keep malformed values on the old conservative path. Valid
            # ISO and epoch values always reach the state machine as seconds.
            reset_at=$raw_reset_at
            log "tier $tier_name has unparseable resetsAt; preserving raw value"
        fi
        state_key="$provider_id"$'\034'"$tier_name"
        prior_reset_at=${last_resets_at["$state_key"]-}
        if [[ -z "$prior_reset_at" ]]; then
            reset_changed=1
            change_description="initialized (none -> $reset_at)"
        elif [[ "$reset_at" == "$prior_reset_at" ]]; then
            reset_changed=0
            change_description="unchanged ($prior_reset_at -> $reset_at)"
        else
            change_description="changed ($prior_reset_at -> $reset_at)"
            if reset_at_is_new_window "$reset_at" "$prior_reset_at"; then
                reset_changed=1
            else
                reset_changed=0
                # Keep the comparison anchored to the latest observation so
                # small back-and-forth timestamp jitter cannot accumulate.
                last_resets_at["$state_key"]=$reset_at
            fi
        fi

        if ((reset_changed == 1)); then
            if [[ "$utilization_is_zero" == "true" ]]; then
                candidate_names+=("$tier_name")
                candidate_resets_at+=("$reset_at")
                candidate_state_keys+=("$state_key")
                candidate_indexes+=("$tier_index")
                candidate_count=$((candidate_count + 1))
                if [[ -n "$candidate_summary" ]]; then
                    candidate_summary+=", "
                fi
                candidate_summary+="$tier_name=$reset_at"
                notification_reset_at=$(format_notification_reset_at "$reset_at")
                if [[ -n "$notification_candidate_summary" ]]; then
                    notification_candidate_summary+=", "
                fi
                notification_candidate_summary+="$tier_name=$notification_reset_at"
                tier_summaries[$tier_index]="tier $tier_name $change_description; utilization=$utilization; pending kick"
            else
                # A changed window with nonzero usage was already activated by
                # another request, so it must not cause our own kick.
                last_resets_at["$state_key"]=$reset_at
                tier_summaries[$tier_index]="tier $tier_name $change_description; utilization=$utilization; no kick"
            fi
        else
            tier_summaries[$tier_index]="tier $tier_name $change_description; utilization=$utilization; no kick"
        fi
        tier_index=$((tier_index + 1))
    done < <(
        jq -r '
            def reset_at_text:
                if type == "string" and . != "" then .
                elif type == "number" then tostring
                else null
                end;
            .result.quota.tiers[]? as $tier
            | ($tier.utilization | try tonumber catch null) as $utilization
            | ($tier.resetsAt | reset_at_text) as $reset_at
            | select(
                ($tier.name | type) == "string"
                and ($reset_at != null)
                and ($utilization != null)
              )
            | [
                $tier.name,
                $reset_at,
                ($utilization | tostring),
                (($utilization == 0) | tostring)
              ]
            | @tsv
        ' <<<"$quota_json"
    )

    if ((tier_rows == 0)); then
        provider_check_result="no usable tiers; no kick"
        return 0
    fi

    if ((candidate_count > 0)); then
        log "provider=$provider_id quota reset detected for $candidate_summary; sending one kick"
        if ((message_pusher_enabled == 1)); then
            notify_kick_required "$provider_id" "$notification_candidate_summary" ||
                log "provider=$provider_id continuing with kick after message-pusher notification failure"
        fi
        if kick_codex "$provider_id"; then
            for index in "${!candidate_names[@]}"; do
                last_resets_at["${candidate_state_keys[$index]}"]=${candidate_resets_at[$index]}
            done
            for index in "${candidate_indexes[@]}"; do
                tier_summaries[$index]="${tier_summaries[$index]/; pending kick/; kicked}"
            done
            log "provider=$provider_id Codex kick succeeded"
            kick_failure_notification_active["$provider_id"]=0
            if ((message_pusher_enabled == 1)); then
                notify_kick_succeeded "$provider_id" "$notification_candidate_summary" ||
                    log "provider=$provider_id kick succeeded; message-pusher outcome notification failed"
            fi
        else
            for index in "${candidate_indexes[@]}"; do
                tier_summaries[$index]="${tier_summaries[$index]/; pending kick/; failed to kick}"
            done
            log "provider=$provider_id Codex kick failed; matching tier state was not advanced"
            if ((message_pusher_enabled == 1)); then
                if [[ ${kick_failure_notification_active["$provider_id"]-0} == 0 ]]; then
                    kick_failure_notification_active["$provider_id"]=1
                    notify_kick_failed "$provider_id" "$notification_candidate_summary" ||
                        log "provider=$provider_id kick failed; message-pusher outcome notification failed"
                else
                    log "provider=$provider_id consecutive kick failure notification suppressed"
                fi
            fi
        fi
    fi

    for summary in "${tier_summaries[@]}"; do
        if [[ -n "$combined_summary" ]]; then
            combined_summary+=' | '
        fi
        combined_summary+="$summary"
    done
    provider_check_result=$combined_summary
}

on_stop() {
    stop_requested=1
}

sleep_until_next_poll() {
    local elapsed=0
    local sleeper_pid

    while ((elapsed < interval_seconds && stop_requested == 0)); do
        sleep 1 &
        sleeper_pid=$!
        wait "$sleeper_pid" || true
        if ((stop_requested != 0)); then
            kill "$sleeper_pid" 2>/dev/null || true
            wait "$sleeper_pid" 2>/dev/null || true
            break
        fi
        elapsed=$((elapsed + 1))
    done
}

trap on_stop INT TERM

if ((${#codex_provider_ids[@]} == 1)); then
    log "started; interval=${interval_seconds}s provider=${codex_provider_ids[0]}"
else
    log "started; interval=${interval_seconds}s providers=$provider_setting"
fi
log "quota methods=$method_setting"
if [[ "$reset_at_tolerance_setting" == "auto" ]]; then
    log "resetAt tolerance=${reset_at_tolerance_seconds}s (auto=interval/4)"
else
    log "resetAt tolerance=${reset_at_tolerance_seconds}s"
fi
if [[ -n "$proxy_url" ]]; then
    log "proxy enabled for child commands"
fi
if ((adapt_to_inactive_codex_official == 1)); then
    log "inactive codex-official adaptation enabled"
else
    log "inactive codex-official adaptation disabled"
fi
if ((adapt_to_inactive_codex_official_acceleration == 1)); then
    log "inactive codex-official acceleration enabled"
else
    log "inactive codex-official acceleration disabled"
fi
if ((message_pusher_enabled == 1)); then
    log "message-pusher notifications enabled (channel=$message_pusher_channel)"
else
    log "message-pusher notifications disabled"
fi

while ((stop_requested == 0)); do
    query_quota || true

    if ((run_once == 1)); then
        break
    fi

    sleep_until_next_poll
done

log "stopped"
