#!/bin/bash

function sc_value() {
    local dictionary
    dictionary=$(printf 'show %s\nquit\n' "$1" | scutil) || return 1
    sed -n "s/^ *$2 : //p" <<<"$dictionary"
}

function valid_service_id() {
    [[ $1 =~ ^[[:alnum:]-]+$ ]]
}

function primary_service() {
    local service
    service=$(sc_value State:/Network/Global/IPv4 PrimaryService) || return 1
    if [ -z "$service" ]; then
        service=$(sc_value State:/Network/Global/IPv6 PrimaryService) || return 1
    fi
    valid_service_id "$service" || return 1
    printf '%s\n' "$service"
}

function dns_of() {
    local dns line ip='^[0-9A-Fa-f]*[.:][0-9A-Fa-f.:]*(%[[:alnum:]_.-]+)?$'
    dns=$(LC_ALL=C networksetup -getdnsservers "$1") || return 1
    if [ "$dns" = "There aren't any DNS Servers set on $1." ]; then
        printf '%s\n' empty
        return
    fi
    [ -n "$dns" ] || return 1
    while IFS= read -r line; do
        [[ $line =~ $ip ]] || return 1
    done <<<"$dns"
    printf '%s\n' "$dns"
}

function migrate_legacy_dns() {
    local service_id=$1 bundle_backup=${2:-}
    local backup=".original_dns/$service_id"
    mkdir -p .original_dns || return 1
    if [ -f .original_dns.txt ]; then
        if [ -f "$backup" ]; then
            rm -f .original_dns.txt || return 1
        else
            mv .original_dns.txt "$backup" || return 1
        fi
    fi
    # The application bundle can be read-only. Record the import in the data directory.
    if [ -f "$bundle_backup" ] && [ ! -f .original_dns_bundle_imported ]; then
        if [ ! -f "$backup" ]; then
            cp "$bundle_backup" ".original_dns/.$service_id" &&
                mv ".original_dns/.$service_id" "$backup" || return 1
        fi
        touch .original_dns_bundle_imported || return 1
    fi
}
