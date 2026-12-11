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

# The app crate: a packaging build must carry none of the debug and measurement features. `{f}`
# prints each package's resolved features at the end of its line; GPUI's `profiler` is what
# `bench-probe` (and so `control-socket`) turns on.
leak='(^|[[:space:],])(control-socket|bench-probe|profiler)([[:space:],]|$)'
app_tree=$(cargo tree --locked -e normal,build -f '{p} {f}' -p t3-app --features distribution)
if printf '%s\n' "$app_tree" | grep -E "$leak"; then
    echo 'error: a distribution build of t3-app resolves control-socket, bench-probe or gpui/profiler' >&2
    exit 1
fi
echo 'ok: a distribution build of t3-app has no control-socket, bench-probe or gpui/profiler'

# The same check must see them when they are on, or it could pass for the wrong reason.
debug_tree=$(cargo tree --locked -e normal,build -f '{p} {f}' -p t3-app --features control-socket)
if ! printf '%s\n' "$debug_tree" | grep -qE "$leak"; then
    echo 'error: the feature check did not detect a control-socket build' >&2
    exit 1
fi
echo 'ok: the feature check detects a control-socket build'

# Workspace builds unify features, so the compile-time guard is what stops a combined build.
if combined=$(cargo check --locked -p t3-app --features control-socket,distribution 2>&1); then
    echo 'error: control-socket together with distribution compiled' >&2
    exit 1
fi
if ! printf '%s\n' "$combined" | grep -q 'control-socket. feature must not ship'; then
    printf '%s\n' "$combined" >&2
    echo 'error: control-socket,distribution failed for a reason other than the guard' >&2
    exit 1
fi
echo 'ok: control-socket together with distribution does not compile'
