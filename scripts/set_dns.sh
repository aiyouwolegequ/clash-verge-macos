#!/bin/bash

# 验证IPv4地址格式
function is_valid_ipv4() {
    local ip=$1
    local IFS='.'
    local -a octets

    [[ ! $ip =~ ^([0-9]+\.){3}[0-9]+$ ]] && return 1
    read -r -a octets <<<"$ip"
    [ "${#octets[@]}" -ne 4 ] && return 1

    for octet in "${octets[@]}"; do
        if ! [[ "$octet" =~ ^[0-9]+$ ]] || ((octet < 0 || octet > 255)); then
            return 1
        fi
    done
    return 0
}

# 验证IPv6地址格式
function is_valid_ipv6() {
    local ip=$1
    if [[ ! $ip =~ ^([0-9a-fA-F]{0,4}:){1,7}[0-9a-fA-F]{0,4}$ ]] &&
        [[ ! $ip =~ ^(([0-9a-fA-F]{0,4}:){0,7}:|(:[0-9a-fA-F]{0,4}:){0,6}:[0-9a-fA-F]{0,4})$ ]]; then
        return 1
    fi
    return 0
}

# 验证IP地址是否为有效的IPv4或IPv6
function is_valid_ip() {
    is_valid_ipv4 "$1" || is_valid_ipv6 "$1"
}

# 检查参数
[ $# -lt 1 ] && echo "Usage: $0 <IP address>" && exit 1
! is_valid_ip "$1" && echo "$1 is not a valid IP address." && exit 1

source "$(dirname "$0")/dns_common.sh" || exit 1

service_id=$(primary_service) || { echo "No primary network service." >&2; exit 1; }
service_name=$(sc_value "Setup:/Network/Service/$service_id" UserDefinedName) || exit 1
[ -n "$service_name" ] || { echo "Cannot resolve the primary network service." >&2; exit 1; }
original_dns=$(dns_of "$service_name") || { echo "Cannot read DNS for $service_name." >&2; exit 1; }

# Reapplying the placeholder must preserve the original backup.
if [ "$original_dns" = "$1" ]; then
    if [ ! -f ".original_dns/$service_id" ]; then
        migrate_legacy_dns "$service_id" "${2:-}" || exit 1
    fi
    exit 0
fi

mkdir -p .original_dns || exit 1
printf '%s\n' "$original_dns" >".original_dns/.$service_id" &&
    mv ".original_dns/.$service_id" ".original_dns/$service_id" || exit 1
networksetup -setdnsservers "$service_name" "$1"
[ "$(dns_of "$service_name")" = "$1" ] ||
    { echo "Failed to set DNS for $service_name." >&2; exit 1; }
