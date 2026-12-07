#!/bin/sh
# Run from the project root through `make test-ibus`.
set -eu
ulimit -c 0

# Use a short path for the AF_UNIX socket, independent of the build location.
test_dir=$(mktemp -d /tmp/flower-ibus.XXXXXX)
trap 'rm -rf -- "$test_dir"' EXIT
"${1:-make}" install-ibus PREFIX="$test_dir/installed" DESTDIR=

# pkg-config supplies whitespace-delimited compiler arguments.
# shellcheck disable=SC2046
${CC:-cc} -Wall -Wextra -Werror linux/test-ibus.c \
    $(pkg-config --cflags --libs ibus-1.0) -o "$test_dir/client"

export HOME="$test_dir/home"
export XDG_CONFIG_HOME="$HOME/.config"
export XDG_CACHE_HOME="$HOME/.cache"
export XDG_RUNTIME_DIR="$test_dir/runtime"
export IBUS_COMPONENT_PATH="$test_dir/installed/share/ibus/component"
export IBUS_ADDRESS="unix:path=$test_dir/ibus.sock"
export GSETTINGS_BACKEND=memory
unset DISPLAY WAYLAND_DISPLAY IBUS_USE_PORTAL
mkdir -p "$XDG_CONFIG_HOME/flower"
mkdir -m 700 "$XDG_RUNTIME_DIR"
printf '%s\n' '{"candidate_page_size":2}' > "$XDG_CONFIG_HOME/flower/settings.json"

dbus-run-session -- sh -eu -c '
    ibus-daemon --single --cache=none --address="$IBUS_ADDRESS" > "$1/daemon.log" 2>&1 &
    pid=$!
    trap '\''kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true'\'' EXIT
    trap '\''exit 1'\'' HUP INT TERM
    for i in $(seq 1 100); do
        [ ! -S "$1/ibus.sock" ] || break
        sleep .05
    done
    if ! timeout 20s "$1/client"; then
        cat "$1/daemon.log" >&2
        exit 1
    fi
' sh "$test_dir"
