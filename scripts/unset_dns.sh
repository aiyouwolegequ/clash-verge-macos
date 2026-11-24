#!/bin/bash

[ $# -ge 1 ] || { echo "Usage: $0 <placeholder DNS address> [legacy bundle backup]" >&2; exit 1; }
source "$(dirname "$0")/dns_common.sh" || exit 1

result=0
if [ -f .original_dns.txt ] || { [ -f "${2:-}" ] && [ ! -f .original_dns_bundle_imported ]; }; then
    # The old backup has no service ID. Keep it if the primary service no longer matches.
    if service_id=$(primary_service) && [ ! -f ".original_dns/$service_id" ] &&
        service_name=$(sc_value "Setup:/Network/Service/$service_id" UserDefinedName) &&
        [ -n "$service_name" ] && [ "$(dns_of "$service_name")" = "$1" ]; then
        migrate_legacy_dns "$service_id" "${2:-}" || result=1
    else
        echo "Cannot identify the original network service for the legacy DNS backup." >&2
        result=1
    fi
fi

for backup in .original_dns/*; do
    [ -f "$backup" ] || continue
    service_id=${backup##*/}
    valid_service_id "$service_id" || continue
    service_name=$(sc_value "Setup:/Network/Service/$service_id" UserDefinedName) || { result=1; continue; }
    [ -n "$service_name" ] || continue
    current_dns=$(dns_of "$service_name") || {
        echo "Cannot read DNS for $service_name." >&2
        result=1
        continue
    }

    # Respect changes made outside the app while TUN was active.
    if [ "$current_dns" = "$1" ]; then
        original_dns=$(cat "$backup") || { result=1; continue; }
        # The old single-slot script could accidentally back up the placeholder itself.
        [ "$original_dns" = "$1" ] && original_dns=empty
        servers=()
        while IFS= read -r server; do
            servers+=("$server")
        done <<<"$original_dns"
        networksetup -setdnsservers "$service_name" "${servers[@]}"
        if [ "$(dns_of "$service_name")" != "$original_dns" ]; then
            echo "Failed to restore DNS for $service_name." >&2
            result=1
            continue
        fi
    fi
    rm -f "$backup" || result=1
done

exit "$result"
