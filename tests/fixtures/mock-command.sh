#!/usr/bin/env bash

set -u

command_name=$(basename "$0")

read_current_provider() {
    if [[ -f "$KICKER_TEST_CURRENT_FILE" ]]; then
        command cat -- "$KICKER_TEST_CURRENT_FILE"
    else
        printf '%s\n' "${KICKER_TEST_INITIAL_PROVIDER:-original-provider}"
    fi
}

write_current_provider() {
    local provider_id=$1
    local auth_source="$KICKER_TEST_AUTH_DIR/$provider_id.json"

    printf '%s\n' "$provider_id" >"$KICKER_TEST_CURRENT_FILE"
    if [[ -f "$auth_source" ]]; then
        cp -- "$auth_source" "$CODEX_HOME/auth.json"
    else
        printf '%s\n' '{"auth_mode":"apikey"}' >"$CODEX_HOME/auth.json"
    fi
}

case "$command_name" in
    cc-switch-cli)
        if [[ "${1:-}" == "--app" && "${2:-}" == "codex" &&
              "${3:-}" == "provider" && "${4:-}" == "current" ]]; then
            printf '%s\n' "current" >>"$KICKER_TEST_COMMAND_LOG"
            printf 'ID: %s\n' "$(read_current_provider)"
            exit 0
        fi

        if [[ "${1:-}" == "--app" && "${2:-}" == "codex" &&
              "${3:-}" == "use" ]]; then
            provider_id=${4:-}
            printf 'use %s\n' "$provider_id" >>"$KICKER_TEST_COMMAND_LOG"
            if [[ "${KICKER_TEST_FAIL_USE_ID:-}" == "$provider_id" ]]; then
                printf 'mock provider switch failure for %s\n' "$provider_id" >&2
                exit 42
            fi
            write_current_provider "$provider_id"
            exit 0
        fi

        if [[ "${1:-}" == "--app" && "${2:-}" == "codex" &&
              "${3:-}" == "provider" && "${4:-}" == "quota" ]]; then
            requested_provider=${5:-}
            current_provider=$(read_current_provider)
            printf 'quota %s current=%s\n' "$requested_provider" "$current_provider" \
                >>"$KICKER_TEST_COMMAND_LOG"
            if [[ "${KICKER_TEST_FAIL_QUOTA_PROVIDER:-}" == "$requested_provider" ]]; then
                printf 'mock quota failure for %s\n' "$requested_provider" >&2
                exit 43
            fi
            quota_file="$KICKER_TEST_FIXTURE_DIR/quota.$current_provider.json"
            [[ -f "$quota_file" ]] || {
                printf 'missing mock quota fixture for %s\n' "$current_provider" >&2
                exit 44
            }
            command cat -- "$quota_file"
            exit 0
        fi

        if [[ "${1:-}" == "start" && "${2:-}" == "codex" ]]; then
            provider_id=${3:-}
            kick_count_file="$KICKER_TEST_STATE_DIR/kick.$provider_id.count"
            kick_call_count=0
            if [[ -f "$kick_count_file" ]]; then
                read -r kick_call_count <"$kick_count_file"
            fi
            kick_call_count=$((kick_call_count + 1))
            printf '%s\n' "$kick_call_count" >"$kick_count_file"
            printf 'kick %s\n' "$provider_id" >>"$KICKER_TEST_COMMAND_LOG"
            if [[ "${KICKER_TEST_FAIL_KICK_PROVIDER:-}" == "$provider_id" ]]; then
                fail_kick_calls=${KICKER_TEST_FAIL_KICK_CALLS:-}
                if [[ -z "$fail_kick_calls" || ",${fail_kick_calls}," == *",${kick_call_count},"* ]]; then
                    printf 'mock kick failure for %s on call %s\n' "$provider_id" "$kick_call_count" >&2
                    exit 45
                fi
            fi
            exit 0
        fi

        printf 'unsupported cc-switch-cli mock invocation\n' >&2
        exit 46
        ;;

    curl)
        push_url=""
        channel_name=""
        notification_title=""
        notification_description=""
        notification_content=""
        for argument in "$@"; do
            case "$argument" in
                */push/*)
                    push_url=$argument
                    ;;
                title=*)
                    notification_title=${argument#title=}
                    ;;
                description=*)
                    notification_description=${argument#description=}
                    ;;
                content=*)
                    notification_content=${argument#content=}
                    ;;
                channel=*)
                    channel_name=${argument#channel=}
                    ;;
            esac
        done
        if [[ -n "$push_url" ]]; then
            notification_config=$(command cat)
            header_prefix='header = "Authorization: Bearer '
            header_suffix='"'
            if [[ "$notification_config" != "$header_prefix"*"$header_suffix" ]]; then
                printf 'mock notification did not receive Authorization through curl config stdin\n' >&2
                exit 51
            fi
            notification_token=${notification_config#"$header_prefix"}
            notification_token=${notification_token%"$header_suffix"}
            expected_token_file=${KICKER_TEST_MESSAGE_PUSHER_TOKEN_FILE:-}
            if [[ -z "$expected_token_file" || ! -f "$expected_token_file" ]]; then
                printf 'mock notification expected-token file is unavailable\n' >&2
                exit 52
            fi
            expected_token=$(<"$expected_token_file")
            if [[ "$notification_token" != "$expected_token" ]]; then
                printf 'mock notification received the wrong token\n' >&2
                exit 53
            fi
            for argument in "$@"; do
                if [[ "$argument" == *"$notification_token"* ]]; then
                    printf 'mock notification token leaked into curl argv\n' >&2
                    exit 54
                fi
            done
            push_username=${push_url##*/}
            printf 'notify %s channel=%s\n' "$push_username" "$channel_name" \
                >>"$KICKER_TEST_COMMAND_LOG"
            printf 'notify-payload title=%s description=%s content=%s\n' \
                "$notification_title" "$notification_description" "$notification_content" \
                >>"$KICKER_TEST_COMMAND_LOG"
            if [[ "${KICKER_TEST_FAIL_NOTIFICATION:-}" == "1" ]]; then
                printf 'mock message-pusher notification failure\n' >&2
                exit 55
            fi
            printf '%s\n' '{"success":true,"message":"","uuid":"mock-notification"}'
            exit 0
        fi

        access_token=""
        for argument in "$@"; do
            case "$argument" in
                'Authorization: Bearer '*)
                    access_token=${argument#Authorization: Bearer }
                    ;;
            esac
        done
        [[ -n "$access_token" ]] || {
            printf 'mock curl did not receive an access token\n' >&2
            exit 47
        }
        token_key=${access_token#token-}
        count_file="$KICKER_TEST_STATE_DIR/curl.$token_key.count"
        curl_count=0
        if [[ -f "$count_file" ]]; then
            read -r curl_count <"$count_file"
        fi
        curl_count=$((curl_count + 1))
        printf '%s\n' "$curl_count" >"$count_file"
        printf 'curl %s count=%s\n' "$token_key" "$curl_count" >>"$KICKER_TEST_COMMAND_LOG"

        if [[ "${KICKER_TEST_FAIL_CURL_KEY:-}" == "$token_key" &&
              "${KICKER_TEST_FAIL_CURL_COUNT:-1}" == "$curl_count" ]]; then
            printf 'mock stale cached credential\n' >&2
            exit 48
        fi

        usage_file="$KICKER_TEST_FIXTURE_DIR/usage.$token_key.$curl_count.json"
        if [[ ! -f "$usage_file" ]]; then
            usage_file="$KICKER_TEST_FIXTURE_DIR/usage.$token_key.latest.json"
        fi
        [[ -f "$usage_file" ]] || {
            printf 'missing mock usage fixture for %s call %s\n' "$token_key" "$curl_count" >&2
            exit 49
        }
        command cat -- "$usage_file"
        ;;

    systemctl)
        printf 'systemctl %s\n' "$*" >>"$KICKER_TEST_COMMAND_LOG"
        exit 0
        ;;

    codex)
        exit 0
        ;;

    *)
        printf 'unsupported mock command name: %s\n' "$command_name" >&2
        exit 50
        ;;
esac
