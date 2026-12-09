#!/usr/bin/env bash
# Exercises doroshell-display on a private Xvfb with a fake nvidia-settings. Never touches the real display.
# Usage: private_x11.sh /path/to/Xvfb /path/to/doroshell-display
set -eu
xvfb=$1 helper=$(realpath "$2")
home=$(mktemp -d "${TMPDIR:-/tmp}/doroshell-display-test-XXXXXX")
trap 'kill $server 2>/dev/null; rm -rf "$home"' EXIT
mkdir -m 700 "$home/run" "$home/.config" "$home/tools"
exec 3< <("$xvfb" -displayfd 1 -noreset -screen 0 2560x1440x24 -nolisten tcp 2>/dev/null)
server=$!
read -r number <&3
export DISPLAY=":$number" HOME="$home" XDG_CONFIG_HOME="$home/.config" XDG_RUNTIME_DIR="$home/run" XDG_SESSION_TYPE=x11
unset WAYLAND_DISPLAY
real_xrandr=$(command -v xrandr)
ln -s "$real_xrandr" "$home/tools/xrandr"
cat > "$home/tools/nvidia-settings" <<'FAKE'
#!/bin/sh
f="$HOME/vsync"
case "$*" in
  "-t -q [screen:0]/SyncToVBlank") cat "$f" ;;
  "-a [screen:0]/SyncToVBlank=0"|"-a [screen:0]/SyncToVBlank=1") printf '%s\n' "${2##*=}" > "$f" ;;
  *) exit 1 ;;
esac
FAKE
chmod +x "$home/tools/nvidia-settings"
echo 1 > "$home/vsync"
PATH="$home/tools:/usr/bin"
fail() { echo "FAIL: $*" >&2; exit 1; }
for mode in "audit-60 241.500 1481" "audit-480 2414.000 1849" "audit-120 483.000 1481"; do
  set -- $mode
  xrandr --newmode "$1" "$2" 2560 2608 2640 2720 1440 1443 1448 "$3" +hsync -vsync
  xrandr --addmode screen "$1"
done
xrandr --output screen --mode audit-480
field() { python3 -c 'import json,sys; d=json.load(sys.stdin); print(eval(sys.argv[1]))' "$1"; }
id_of() { "$helper" query | field "[m['id'] for m in d['outputs'][0]['modes'] if m['name']=='$1'][0]"; }
current() { "$helper" query | field "d['outputs'][0]['current'], d['vsync']"; }
request() { "$helper" query | field "json.dumps({'token': d['token'], 'output': 'screen', 'mode': '$1', 'vsync': $2})"; }
id60=$(id_of audit-60) id480=$(id_of audit-480) id120=$(id_of audit-120)
[ "$(current)" = "('$id480', 1)" ] || fail "initial state $(current)"

# Revert, a partial answer and a closed pipe all put the original back and save nothing.
for answer in 'revert\n' 'kee' ''; do
  out=$(printf "$answer" | "$helper" apply "$(request "$id60" 0)")
  echo "$out" | grep -q '"pending":true' || fail "no pending message: $out"
  echo "$out" | grep -q '"kept":false' || fail "answer '$answer' kept: $out"
  [ "$(current)" = "('$id480', 1)" ] || fail "not restored after '$answer': $(current)"
  [ ! -e "$home/.config/doroshell/display.json" ] || fail "saved without keep"
done

# Keep applies, verifies and saves both choices.
out=$( (sleep 1; printf 'keep\n') | "$helper" apply "$(request "$id60" 0)")
echo "$out" | grep -q '"kept":true' && echo "$out" | grep -q '"saved":true' || fail "keep: $out"
[ "$(current)" = "('$id60', 0)" ] || fail "keep not applied: $(current)"
grep -q '"vsync":0' "$home/.config/doroshell/display.json" && grep -q '"rates":{"screen":{"height":1440' "$home/.config/doroshell/display.json" || fail "saved file: $(cat "$home/.config/doroshell/display.json")"

# A new login starts from driver defaults; restore brings the kept choices back.
xrandr --output screen --mode audit-480; echo 1 > "$home/vsync"
"$helper" restore || fail "restore exit code"
[ "$(current)" = "('$id60', 0)" ] || fail "restore did not reapply: $(current)"
"$helper" restore || fail "second restore"
[ "$(current)" = "('$id60', 0)" ] || fail "restore is not repeatable"

# A saved rate the monitor no longer advertises is skipped, not forced.
xrandr --output screen --mode audit-480; sed -i 's/"hz":"[0-9.]*"/"hz":"75.00"/' "$home/.config/doroshell/display.json"
"$helper" restore || fail "restore with missing mode"
[ "$("$helper" query | field "d['outputs'][0]['current']")" = "$id480" ] || fail "restore forced an unadvertised mode"

# With no saved scale, restore-dpi keeps the user's own Xft.dpi and sets 96 when there is none,
# so winit windows never guess a scale from the monitor's physical size.
xprop -root -f RESOURCE_MANAGER 8s -set RESOURCE_MANAGER "$(printf 'Xcursor.size:\t24\nXft.dpi:\t120\n')"
"$helper" restore-dpi || fail "restore-dpi with the user's own Xft.dpi"
xprop -root RESOURCE_MANAGER | grep -q 'Xft.dpi:\\t120' || fail "restore-dpi replaced the user's Xft.dpi: $(xprop -root RESOURCE_MANAGER)"
xprop -root -f RESOURCE_MANAGER 8s -set RESOURCE_MANAGER "$(printf 'Xcursor.size:\t24\n')"
"$helper" restore-dpi || fail "restore-dpi without Xft.dpi"
xprop -root RESOURCE_MANAGER | grep -q 'Xft.dpi:\\t96' && xprop -root RESOURCE_MANAGER | grep -q 'Xcursor.size:\\t24' || fail "restore-dpi did not default to 96: $(xprop -root RESOURCE_MANAGER)"
xprop -root -remove RESOURCE_MANAGER; sleep 0.3
"$helper" restore-dpi || fail "restore-dpi without resources"
xprop -root RESOURCE_MANAGER | grep -q 'Xft.dpi:\\t96' || fail "restore-dpi did not set 96 on an empty database: $(xprop -root RESOURCE_MANAGER)"

# Scale: saved, written to the LXQt session environment, set live as Xft.dpi, and cleared at 100%.
mkdir -p "$home/.config/lxqt"; printf '[General]\nwindow_manager=xfwm4\n\n[Environment]\nGTK_CSD=0\n' > "$home/.config/lxqt/session.conf"
"$helper" scale 150 | grep -q '"scale":150' || fail "scale 150"
grep -q '^QT_FONT_DPI=144$' "$home/.config/lxqt/session.conf" && grep -q '^GTK_CSD=0$' "$home/.config/lxqt/session.conf" || fail "session.conf: $(cat "$home/.config/lxqt/session.conf")"
xprop -root RESOURCE_MANAGER | grep -q 'Xft.dpi:\\t144' || fail "Xft.dpi not set: $(xprop -root RESOURCE_MANAGER)"
[ "$("$helper" query | field "d['scale']")" = 150 ] || fail "query does not report the scale"
xprop -root -remove RESOURCE_MANAGER; sleep 0.3; "$helper" restore
xprop -root RESOURCE_MANAGER | grep -q 'Xft.dpi:\\t144' || fail "restore did not set Xft.dpi: $(xprop -root RESOURCE_MANAGER) $(cat "$home/.config/doroshell/display.json")"
"$helper" scale 100 >/dev/null
! grep -q QT_FONT_DPI "$home/.config/lxqt/session.conf" && grep -q '^GTK_CSD=0$' "$home/.config/lxqt/session.conf" || fail "100% left variables behind"
xprop -root RESOURCE_MANAGER | grep -q 'Xft.dpi:\\t96' || fail "Xft.dpi not reset"
"$helper" scale 110 | grep -q '"error"' || fail "odd scale accepted"
echo "private display test passed"
