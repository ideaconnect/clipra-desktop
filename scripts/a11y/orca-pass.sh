#!/bin/bash
# The screen reader pass (M10-a11y): runs Clipra with Orca in a virtual KWin session, presses Tab
# through one screen and prints what Orca said for each control it reached.
#
#   scripts/a11y/orca-pass.sh <screen> [language]
#
# Screens: onboarding, home, settings, models, editor, editor-selected (Space on the first clip,
# then the inspector), export. Language: a locale such as pl_PL.UTF-8 (default: English).
#
# Needs kwin_wayland, Xwayland, orca, at-spi2-core, python3-pyatspi and ffmpeg (for the test
# video), and a debug build (`cargo build -p clipra`). Clipra runs on a scratch library; Orca's
# log and the walk land in ~/.cache/clipra-dev/orca/<screen>/. The app runs on a rootful Xwayland
# inside the virtual session, where XTest can press keys without asking (KWin's own Xwayland
# asks through the remote control portal).
set -euo pipefail

screen=${1:?usage: orca-pass.sh <screen> [language]}
lang=${2:-}
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
out=${XDG_CACHE_HOME:-$HOME/.cache}/clipra-dev/orca/$screen
media=${XDG_CACHE_HOME:-$HOME/.cache}/clipra-dev/orca/clip.mp4
rm -rf "$out" && mkdir -p "$out"
if [ ! -f "$media" ]; then
    ffmpeg -loglevel error -f lavfi -i testsrc=duration=5:size=1280x720:rate=30 \
        -pix_fmt yuv420p "$media"
fi

press="" files="" tabs=60 select=0
# The buttons to press are named in English; the walk translates them for another language.
po=""
case $lang in
    pl*) po=$repo/crates/clipra-ui/lang/pl/LC_MESSAGES/clipra-ui.po ;;
esac
case $screen in
    onboarding) tabs=10 ;;
    home) press="Skip downloads for now" ;;
    settings) press="Skip downloads for now|Settings" ;;
    models) press="Skip downloads for now|AI models" ;;
    editor) files=$media tabs=130 ;;
    editor-selected) files=$media tabs=200 select=1 ;;
    export) press="Export" files=$media ;;
    *) echo "unknown screen $screen" >&2; exit 1 ;;
esac

cat > "$out/session.sh" <<EOS
#!/bin/bash
# Inside the private D-Bus and the virtual KWin.
cd "$repo"
export XDG_DATA_HOME="$out/data" XDG_CACHE_HOME="$out/cache" XDG_CONFIG_HOME="$out/config"
export RUST_LOG=warn
/usr/libexec/at-spi-bus-launcher --launch-immediately &
sleep 2
/usr/libexec/at-spi2-registryd &
sleep 1
for p in IsEnabled ScreenReaderEnabled; do
    dbus-send --session --dest=org.a11y.Bus /org/a11y/bus org.freedesktop.DBus.Properties.Set \
        string:org.a11y.Status string:\$p variant:boolean:true
done
orca --replace --debug-file="$out/orca.log" > "$out/orca.out" 2>&1 &
ORCA=\$!
sleep 3
Xwayland :77 -geometry 1440x900 -noreset > "$out/xwayland.log" 2>&1 &
XW=\$!
sleep 2
export DISPLAY=:77
env -u WAYLAND_DISPLAY ${lang:+LANG=$lang LC_ALL=$lang} ./target/debug/clipra $files > "$out/app.log" 2>&1 &
APP=\$!
SELECT=$select PO=$po python3 "$here/tab.py" "$out/walk.txt" "$press" $tabs > "$out/walk.log" 2>&1
sleep 2
kill \$APP \$ORCA \$XW
EOS
chmod +x "$out/session.sh"
timeout 300 dbus-run-session -- kwin_wayland --virtual --socket "clipra-orca-$$" --width 1440 \
    --height 900 --no-lockscreen --exit-with-session "$out/session.sh" > "$out/kwin.log" 2>&1
python3 "$here/match.py" "$out/walk.txt" "$out/orca.log"
