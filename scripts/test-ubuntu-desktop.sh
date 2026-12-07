#!/bin/sh
# Exercise the .deb's actual engine binary using an X11 GTK 3 text entry.
set -eu
ulimit -c 0
[ "$#" -eq 1 ] || { echo "Usage: $0 path/to/flower-ibus.deb" >&2; exit 2; }
test_dir=$(mktemp -d /tmp/flower-desktop.XXXXXX)
trap 'rm -rf -- "$test_dir"' EXIT
dpkg-deb -x "$1" "$test_dir/root"
component="$test_dir/root/usr/share/ibus/component/flower.xml"
binary="$test_dir/root/usr/libexec/flower-ibus"
test -x "$binary"
grep -qF '<exec>/usr/libexec/flower-ibus --ibus</exec>' "$component"
mkdir "$test_dir/components"
# Only redirect the executable path in the test-private XML; the installed
# package keeps /usr as its prefix.
sed "s|<exec>/usr/libexec/|<exec>$test_dir/root/usr/libexec/|" "$component" \
    > "$test_dir/components/flower.xml"

export HOME="$test_dir/home"
export XDG_CONFIG_HOME="$HOME/.config" XDG_CACHE_HOME="$HOME/.cache"
export XDG_RUNTIME_DIR="$test_dir/runtime"
export IBUS_COMPONENT_PATH="$test_dir/components"
export IBUS_ADDRESS="unix:path=$test_dir/ibus.sock"
export GSETTINGS_BACKEND=memory GTK_IM_MODULE=ibus GDK_BACKEND=x11 NO_AT_BRIDGE=1
unset WAYLAND_DISPLAY IBUS_USE_PORTAL
mkdir -p "$HOME"
mkdir -m 700 "$XDG_RUNTIME_DIR"

if ! xvfb-run -a -e "$test_dir/xvfb.log" dbus-run-session -- timeout 25s sh -eu -c '
    ibus-daemon --single --cache=none --address="$IBUS_ADDRESS" > "$1/ibus.log" 2>&1 &
    daemon=$!
    editor=
    trap '\''[ -z "$editor" ] || kill "$editor" 2>/dev/null || true;
             kill "$daemon" 2>/dev/null || true;
             wait 2>/dev/null || true'\'' EXIT
    trap '\''exit 1'\'' HUP INT TERM
    for i in $(seq 1 100); do
        [ ! -S "$1/ibus.sock" ] || break
        sleep .05
    done
    # Select as a desktop shell would, without the ibus CLI invoking setxkbmap.
    gdbus call --address "$IBUS_ADDRESS" --dest org.freedesktop.IBus \
        --object-path /org/freedesktop/IBus --method org.freedesktop.IBus.SetGlobalEngine \
        flower >/dev/null
    yad --entry --title="Flower GTK3 smoke test" --text="Pinyin" \
        > "$1/entry.txt" 2>"$1/gtk.log" &
    editor=$!
    window=$(xdotool search --sync --onlyvisible --name "^Flower GTK3 smoke test$")
    xdotool windowfocus --sync "$window"
    xdotool key --delay 120 n i h a o space
    # Enter accepts the GTK dialog after space has committed the candidate.
    xdotool key Return
    wait "$editor"
    editor=
    test "$(cat "$1/entry.txt")" = "你好"
' sh "$test_dir"; then
    for log in xvfb.log ibus.log gtk.log entry.txt; do
        if [ -f "$test_dir/$log" ]; then
            printf '\n--- %s ---\n' "$log" >&2
            cat "$test_dir/$log" >&2
        fi
    done
    exit 1
fi
printf 'Ubuntu GTK 3 / X11: nihao + Space committed 你好\n'
