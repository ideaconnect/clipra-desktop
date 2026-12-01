#!/bin/bash
# Drives Clipra by hand or from a script, off screen: a virtual KWin with a rootful Xwayland
# (:77) where the app, its file dialogs and drive.py meet. Used to edit sample videos end to end
# in the real app (spec walkthroughs, bug hunts); the screen reader pass is scripts/a11y.
#
#   scripts/drive/session.sh start         the session (portals on :77 too)
#   scripts/drive/session.sh app [files]   Clipra (release build) on its own data in the state
#                                          folder; exports go to the real Videos/Clipra
#   scripts/drive/session.sh stop
#   source <state>/env.sh; python3 scripts/drive/drive.py ...   (see drive.py)
#
# Needs kwin_wayland, Xwayland, at-spi2-core, python3-pyatspi and ImageMagick. The state folder
# is ${XDG_CACHE_HOME:-~/.cache}/clipra-dev/drive.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
state=${XDG_CACHE_HOME:-$HOME/.cache}/clipra-dev/drive

case ${1:-} in
start)
    rm -rf "$state/run" && mkdir -p "$state/run"
    cat > "$state/run/inner.sh" <<EOS
#!/bin/bash
echo "\$DBUS_SESSION_BUS_ADDRESS" > "$state/run/bus"
Xwayland :77 -geometry 1920x1080 -noreset > "$state/run/xwayland.log" 2>&1 &
sleep 2
# On :77, so its socket (bus_77) is not the desktop's own.
export DISPLAY=:77
/usr/libexec/at-spi-bus-launcher --launch-immediately &
sleep 2
/usr/libexec/at-spi2-registryd &
sleep 1
for p in IsEnabled; do
    dbus-send --session --dest=org.a11y.Bus /org/a11y/bus org.freedesktop.DBus.Properties.Set \
        string:org.a11y.Status string:\$p variant:boolean:true
done
touch "$state/run/ready"
while [ ! -e "$state/run/stop" ]; do sleep 1; done
EOS
    chmod +x "$state/run/inner.sh"
    # The file dialogs (the portal's) open on :77 too, where drive.py sees and types into them.
    setsid dbus-run-session -- bash -c "dbus-update-activation-environment DISPLAY=:77 \
        QT_QPA_PLATFORM=xcb GDK_BACKEND=x11 WAYLAND_DISPLAY=none; \
        exec kwin_wayland --virtual --socket clipra-drive --width 1920 --height 1080 \
        --no-lockscreen --exit-with-session '$state/run/inner.sh'" \
        > "$state/run/kwin.log" 2>&1 < /dev/null &
    for _ in $(seq 30); do [ -e "$state/run/ready" ] && break; sleep 1; done
    printf "export DBUS_SESSION_BUS_ADDRESS='%s' DISPLAY=:77\nunset WAYLAND_DISPLAY\n" \
        "$(cat "$state/run/bus")" > "$state/env.sh"
    echo "source $state/env.sh"
    ;;
app)
    shift
    source "$state/env.sh"
    mkdir -p "$state/home/config"
    cp -n "${XDG_CONFIG_HOME:-$HOME/.config}/user-dirs.dirs" "$state/home/config/" 2>/dev/null || true
    [ -f "$state/run/app.pid" ] && kill "$(cat "$state/run/app.pid")" 2>/dev/null || true
    cd "$repo"
    XDG_DATA_HOME=$state/home/data XDG_CACHE_HOME=$state/home/cache \
        XDG_CONFIG_HOME=$state/home/config RUST_LOG=${RUST_LOG:-info,zbus=warn,tracing=warn} \
        setsid ./target/release/clipra "$@" > "$state/run/app.log" 2>&1 < /dev/null &
    echo $! > "$state/run/app.pid"
    echo "log: $state/run/app.log"
    ;;
stop)
    [ -f "$state/run/app.pid" ] && kill "$(cat "$state/run/app.pid")" 2>/dev/null || true
    touch "$state/run/stop"
    ;;
*)
    sed -n '2,13p' "$0"
    exit 1
    ;;
esac
