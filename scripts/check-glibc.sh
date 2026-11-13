#!/usr/bin/env bash
# Fails on too-new glibc symbols.
set -euo pipefail
so="${1:-target/release/libsteamclient.so}"
max="${2:-2.31}"
status=0
while read -r version symbol; do
    if [ "$(printf '%s\n%s\n' "$version" "$max" | sort -V | tail -n1)" != "$max" ]; then
        echo "too new: $symbol@GLIBC_$version"
        status=1
    fi
done < <(objdump -T "$so" | sed -nE 's/.*\(GLIBC_([0-9.]+)\)[[:space:]]+(\S+)$/\1 \2/p' | sort -u)
echo "$so: glibc limit $max $([ $status = 0 ] && echo ok || echo exceeded)"
exit $status
