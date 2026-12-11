#!/bin/sh
set -eu

cd "$(dirname "$0")/.."

tree=$(cargo tree --locked -e normal,build -f '{p} {f}' -p t3-server-host --features distribution)
printf '%s\n' "$tree"
if printf '%s\n' "$tree" | grep -q 'test-support'; then
    echo 'error: distribution feature resolution includes t3-server-host/test-support' >&2
    exit 1
fi
echo 'ok: distribution feature resolution excludes test-support'
