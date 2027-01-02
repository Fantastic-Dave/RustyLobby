#!/bin/bash
# Installs the APK on an emulated phone and uses it against the stand-in servers. Fails if the app
# closes, draws nothing, or doesn't keep sign-ins encrypted by the phone's Keystore.
set -eo pipefail
image="system-images;android-34;google_apis;x86_64"
app=app.rustylobby
bin=$ANDROID_HOME/cmdline-tools/latest/bin
adb() { "$ANDROID_HOME/platform-tools/adb" "$@"; }
sudo chmod 666 /dev/kvm
# The two tools below disagree on the default place for virtual phones.
export ANDROID_AVD_HOME=$HOME/.android/avd; mkdir -p "$ANDROID_AVD_HOME"
yes 2>/dev/null | "$bin/sdkmanager" "$image" emulator platform-tools > /dev/null || true
echo no | "$bin/avdmanager" create avd -n phone -k "$image" -d pixel_6 --force
"$ANDROID_HOME/emulator/emulator" -avd phone -no-window -no-audio -camera-front emulated -camera-back emulated -no-boot-anim -no-snapshot -gpu swiftshader_indirect > /tmp/emulator.log 2>&1 &
emulator=$!
python3 tests/mock/mock.py > /tmp/mock.log 2>&1 &
for _ in $(seq 150); do [ "$(adb shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" = 1 ] && break; kill -0 $emulator 2>/dev/null || break; sleep 2; done
kill -0 $emulator 2>/dev/null || { echo "the emulator closed:"; tail -30 /tmp/emulator.log; exit 1; }
sleep 15
adb root; sleep 3; adb wait-for-device
adb reverse tcp:9100 tcp:9100; adb reverse tcp:9200 tcp:9200

fail() { echo "FAILED: $1"; adb logcat -b crash -d | tail -60; adb logcat -d | grep -E "RustyLobby|AndroidRuntime|rustylobby|linker" | tail -60; exit 1; }
alive() { local p; p=$(adb shell pidof $app || true); [ -n "$p" ] || fail "not running $1"; echo "ok: running $1"; }
drawn() {
    adb exec-out screencap -p > /tmp/screen.png
    mkdir -p /tmp/screens; cp /tmp/screen.png "/tmp/screens/$(date +%s) $1.png"
    python3 -c "
from PIL import Image
i = Image.open('/tmp/screen.png').convert('RGB'); c = i.getcolors(1 << 24); n = len(c); top = max(c)[0] / (i.width * i.height)
print(f'ok: $1 {i.width}x{i.height}, {n} colours, {top:.0%} background')
assert n > 60, 'the screen is blank'" || fail "$1 is blank"
}
signed_in() { curl -s localhost:9100/log | python3 -c "
import json, sys
l = json.load(sys.stdin); print(sum(x[0] == 'fluxer-ws' and x[1] == 2 for x in l), sum(x[0] == 'stoat-ws' and x[1] == 'Authenticate' for x in l))"; }

# Permissions granted up front, so the system's questions don't cover the app.
adb install -g "$1"
adb logcat -c
adb shell am start -W -n $app/.MainActivity; sleep 20
alive "after opening"; drawn "first screen"
data=/data/data/$app/files
adb shell am force-stop $app

# Sign-ins as an early version kept them, readable. They have to move to the encrypted file.
owner=$(adb shell stat -c %u /data/data/$app | tr -d '\r')
echo '{"accounts":[{"net":"fluxer","origin":"http://127.0.0.1:9100","token":"flx_good","name":"dave#0001"},{"net":"stoat","origin":"http://127.0.0.1:9200","token":"st_good","name":"dave#4242"}]}' > /tmp/settings.json
adb push /tmp/settings.json $data/settings.json
adb shell "chown $owner:$owner $data/settings.json; chmod 600 $data/settings.json; restorecon $data/settings.json"
adb shell am start -W -n $app/.MainActivity; sleep 20
alive "with two accounts"; drawn "chat"
echo "sign-ins seen by the servers: $(signed_in)"; [ "$(signed_in)" = "1 1" ] || fail "both accounts should have signed in once"
adb shell ls -l $data
adb shell cat $data/settings.json | grep -q good && fail "a sign-in is still readable"
adb shell cat $data/vault.json | python3 -c "import json, sys; v = json.load(sys.stdin); assert v['sealed'], 'not kept by the Keystore'; print('ok: encrypted, key held by the Keystore')" || fail "vault"

adb shell am force-stop $app; adb shell am start -W -n $app/.MainActivity; sleep 15
alive "after a restart"; [ "$(signed_in)" = "2 2" ] || fail "the restart didn't sign in from the vault: $(signed_in)"
echo "ok: signed in again from the vault"

# Android sometimes takes the window away and rebuilds it in the same process.
adb shell settings put global always_finish_activities 1
for n in 1 2 3; do
    adb shell input keyevent HOME; sleep 4
    adb shell am start -W -n $app/.MainActivity > /dev/null; sleep 5
done
alive "after its window was rebuilt three times"; drawn "rebuilt"
adb shell settings put global always_finish_activities 0
adb shell am force-stop $app; adb shell am start -W -n $app/.MainActivity; sleep 10

before=$(adb shell "stat -c %Y $data/*.json" | tr '\n\r' '  ')
adb shell input keyevent HOME; sleep 5; alive "in the background"
adb shell am start -n $app/.MainActivity; sleep 5; alive "after coming back"; drawn "after coming back"
adb shell settings put system accelerometer_rotation 0; adb shell settings put system user_rotation 1; sleep 5
alive "turned on its side"; drawn "turned"
[ "$before" = "$(adb shell "stat -c %Y $data/*.json" | tr '\n\r' '  ')" ] || fail "files were written with nothing changed"
echo "ok: nothing written"
adb shell dumpsys meminfo $app | grep -E "TOTAL PSS" || true
p=$(adb shell pidof $app | tr -d '\r'); a=$(adb shell cat /proc/$p/stat | awk '{print $14+$15}'); sleep 20; b=$(adb shell cat /proc/$p/stat | awk '{print $14+$15}')
echo "CPU while idle: $((b - a)) hundredths of a second in 20 s"
adb logcat -d | grep -E "RustyLobby|AndroidRuntime" | tail -30 || true

# ---- comparing noise filters: records and plays without a call
adb shell settings put system user_rotation 0; sleep 4
px() { python3 -c "print(round($1 * $(adb shell wm density | grep -o '[0-9]*' | tail -1) / 160))"; }
bottom=$(adb shell dumpsys window displays | grep -oE 'navigationBars[^,]*frame=\[0,[0-9]+\]' | head -1 | grep -oE '[0-9]+\]$' | tr -d ']'); bottom=${bottom:-$((2400 - $(px 24)))}
mic() { adb shell appops get $app RECORD_AUDIO | grep -c running || true; }
adb shell input tap $((1080 - $(px 26))) $((bottom - $(px 28))); sleep 2
# Of the buttons as wide as the page, it's the last but one.
for _ in 1 2 3 4 5 6 7 8; do adb shell input swipe 540 1900 540 500 250; sleep 0.5; done; sleep 2
adb exec-out screencap -p > /tmp/screen.png
at=$(python3 -c "
from PIL import Image
i = Image.open('/tmp/screen.png').convert('RGB'); d = $(px 100) / 100; w, h = i.size; back = i.getpixel((int(6 * d), h // 2)); found, run = [], 0
for y in range(h):
    a, b = i.getpixel((int(24 * d), y)), i.getpixel((w - int(24 * d), y))
    if a == b != back: run += 1
    else:
        if 34 * d < run < 46 * d: found.append(y - run // 2)
        run = 0
print(found[-2] if len(found) > 1 else '')")
[ -n "$at" ] || fail "couldn't find the button to compare filters"
adb shell input tap 540 "$at"; sleep 2; drawn "comparing filters"
# Its Record button is the only bright patch of colour.
at=$(python3 -c "
from PIL import Image
import colorsys
i = Image.open('/tmp/screen.png').convert('RGB'); p = [(x, y) for x in range(0, i.width, 6) for y in range(i.height // 4, i.height * 3 // 4, 6) for c in [i.getpixel((x, y))] if max(c) > 150 and max(c) - min(c) > 90]
print(sum(a for a, _ in p) // len(p), sum(b for _, b in p) // len(p))") || fail "no Record button"
adb shell input tap $at; sleep 3; [ "$(mic)" = 1 ] || fail "not recording"; drawn "recording"
sleep 8; [ "$(mic)" = 0 ] || fail "the microphone stayed on"; alive "after recording"; drawn "filters to play"
# The rows start below the title. Any of the first few will do.
adb shell input tap $(px 52) $((bottom / 2)); sleep 3; alive "while playing"; drawn "playing"
adb shell input keyevent BACK; sleep 1; adb shell input keyevent BACK; sleep 2; alive "after comparing"
echo "ok: compared filters"

# ---- a message with words too long for the screen, and emoji Android keeps in different fonts
say() { curl -s -XPOST localhost:9100/say -d "$1"; }
mkdir -p /tmp/fonts; for f in $(adb shell ls /system/fonts | tr -d '\r' | grep -i emoji); do adb pull -q "/system/fonts/$f" /tmp/fonts/ > /dev/null; echo "$f: $(fc-scan -f '%{family} ' "/tmp/fonts/$f")"; done
adb shell am force-stop $app; adb shell am start -W -n $app/.MainActivity; sleep 10
bar=$(adb shell dumpsys window displays | grep -oE 'statusBars[^,]*frame=\[0,0\]\[[0-9]+,[0-9]+\]' | head -1 | grep -oE '[0-9]+\]$' | tr -d ']'); bar=${bar:-$(px 24)}
adb shell input tap $(px 34) $((bar + $(px 98))); sleep 2; adb shell input tap $(px 180) $((bar + $(px 111))); sleep 4; drawn "channel"
link=https://fluxer.com/channels/1577511606235955200/1582938135300000000/1582938135300000001
say "{\"user\":\"103\",\"channel\":\"601\",\"text\":\"Get \`nvngx_dlssnvngx_dlssnvngx_dlssnvngx_dlssg.dll\` from $link and put it next to the game\\n> $link\\n- $link\"}"; sleep 3; drawn "long words"
python3 -c "
from PIL import Image
i = Image.open('/tmp/screen.png').convert('RGB'); d = $(px 100) / 100; end = int($bottom - 64 * d)
edge = {i.getpixel((x, y)) for x in range(i.width - int(8 * d), i.width - 2) for y in range(end - int(110 * d), end)}
left = {i.getpixel((x, y)) for x in range(int(70 * d), int(200 * d)) for y in range(end - int(110 * d), end)}
assert len(left) > 20, 'no message there'; assert len(edge) == 1, f'text reaches the edge: {len(edge)} colours'; print('ok: long words wrap')" || fail "long words"
# Boxes are grey, so each emoji has to add its own colour.
colour() {
    adb exec-out screencap -p > /tmp/a.png; say "{\"user\":\"103\",\"channel\":\"601\",\"text\":\"$1\"}"; sleep 3; drawn "emoji $2"
    python3 -c "
from PIL import Image
def n(p): return sum(1 for r, g, b in Image.open(p).convert('RGB').getdata() if $3)
a, b = n('/tmp/a.png'), n('/tmp/screen.png'); print('$2 pixels:', a, b); assert b > a + 150" || fail "$2 isn't in colour"
}
colour "\\ud83c\\uddeb\\ud83c\\uddf7 \\ud83c\\uddeb\\ud83c\\uddf7 \\ud83c\\uddeb\\ud83c\\uddf7 \\ud83c\\uddeb\\ud83c\\uddf7" "flag of France" "b > 90 and b > 2 * max(r, 30) and b > 1.4 * g"
colour "\\u2764 \\u2764 \\u2764 \\u2764" "plain heart" "r > 170 and g < 90 and b < 110"
colour "\\ud83d\\udfe2 \\ud83d\\udfe2 \\ud83d\\udfe2 \\ud83d\\udfe2" "green circle" "g > 130 and r < 0.75 * g and b < 0.7 * g"
echo "ok: emoji"
adb shell input keyevent BACK; sleep 2

# ---- your own camera, in a direct call: that needs no media server
adb shell settings put system user_rotation 0; sleep 4
say() { curl -s -XPOST localhost:9100/say -d "$1"; }
top=$(adb shell dumpsys window displays | grep -oE 'statusBars[^,]*frame=\[0,0\]\[[0-9]+,[0-9]+\]' | head -1 | grep -oE '[0-9]+\]$' | tr -d ']'); top=${top:-$(px 24)}
nav=$(adb shell dumpsys window displays | grep -oE 'navigationBars[^,]*frame=\[0,[0-9]+\]' | head -1 | grep -oE '[0-9]+\]$' | tr -d ']'); nav=${nav:-$((2400 - $(px 24)))}
echo "screen between $top and $nav"
say '{"direct":true,"ring":true}'; sleep 3; drawn "ringing"
adb shell input tap $((540 + $(px 155))) $((top + $(px 49))); sleep 4; drawn "asking before a direct call"
# How the text wraps moves the button a little.
for y in 60 48 72 36 84 96; do
    adb shell input tap $((540 + $(px 80))) $(( (top + nav) / 2 + $(px $y) )); sleep 2
    curl -s localhost:9100/log | grep -q '"p2p": true' && break
done
sleep 4; drawn "in the call"
curl -s localhost:9100/log | grep -q '"p2p": true' || fail "didn't join the direct call"
# Mute, deafen, camera, share, more, leave. 52 wide and at most 12 apart.
gap=$(python3 -c "w=1080*160/$(adb shell wm density | grep -o '[0-9]*' | tail -1); b=min(52,(w-28-48)/7); print(round((b+min(12,max(4,(w-28-7*b)/6)))/2*10)/10)")
adb shell input tap $((540 - $(px "$gap"))) $((nav - $(px 40))); sleep 8
alive "with the camera on"; drawn "camera"
camera_on() { adb shell dumpsys media.camera | grep -E "^\(?Camera ID: .*app.rustylobby" || true; }
[ -n "$(camera_on)" ] || fail "the camera isn't in use"
cp /tmp/screen.png /tmp/a.png; moves=
# The emulated camera sometimes takes a break of several seconds.
for _ in $(seq 12); do
    sleep 2; adb exec-out screencap -p > /tmp/screen.png
    python3 -c "
from PIL import Image, ImageChops
assert ImageChops.difference(Image.open('/tmp/a.png').convert('RGB'), Image.open('/tmp/screen.png').convert('RGB')).getbbox()" 2>/dev/null && { moves=1; break; }
done
[ -n "$moves" ] || fail "the camera picture doesn't move"; echo "ok: the picture moves"
adb shell input keyevent HOME; sleep 4
[ -z "$(camera_on)" ] || fail "the camera stayed on after leaving the app"
echo "ok: camera off once the app isn't on screen"

# ---- messages after the window is gone
note() { adb shell dumpsys notification --noredact | grep -c "$1" || true; }
stay() { adb shell ps -A | grep "$app:stay" || true; }
[ -n "$(stay)" ] || fail "the background service isn't running"
main() { adb shell ps -A | awk -v n=$app '{ sub(/\r/, "") } $NF == n { print $2 }'; }
adb shell am force-stop $app 2>/dev/null; adb shell am start -W -n $app/.MainActivity; sleep 10
n=$(signed_in); adb shell kill -9 $(main); sleep 8
[ -z "$(main)" ] || fail "the window's process should be gone"
[ -n "$(stay)" ] || fail "the background service died with the window"
[ "$(signed_in)" != "$n" ] || fail "the background service didn't sign in"
say '{"user":"102","channel":"700","text":"are you there"}'; say '{"user":"102","channel":"601","text":"not for you"}'; sleep 3
[ "$(note 'are you there')" -gt 0 ] || fail "no notification without the window"
[ "$(note 'not for you')" = 0 ] || fail "a notification for someone else's message"
echo "ok: notified with the app closed"
adb shell dumpsys meminfo $app:stay | grep -E "TOTAL PSS" || true
# Tapping it starts the app in that conversation, which then counts as read.
acks() { curl -s localhost:9100/log | python3 -c "import json, sys; print(sum(x[0] == 'fluxer' and str(x[2]).startswith('/channels/700/') and str(x[2]).endswith('/ack') for x in json.load(sys.stdin)))"; }
n=$(acks); adb shell cmd statusbar expand-notifications; sleep 3
adb shell uiautomator dump /sdcard/shade.xml > /dev/null; adb shell cat /sdcard/shade.xml > /tmp/shade.xml
at=$(python3 -c "
import re
b = re.search(r'text=\"are you there\"[^>]*bounds=\"\[(\d+),(\d+)\]\[(\d+),(\d+)\]', open('/tmp/shade.xml').read()); b = [int(x) for x in b.groups()]
print((b[0] + b[2]) // 2, (b[1] + b[3]) // 2)") || { adb exec-out screencap -p > "/tmp/screens/$(date +%s) shade.png"; fail "the notification isn't in the shade"; }
adb shell input tap $at; sleep 15; drawn "from a notification"
[ "$(acks)" -gt "$n" ] || fail "tapping the notification didn't open its conversation"
echo "ok: a tapped notification opens its conversation"
adb shell am start -W -n $app/.MainActivity; sleep 3; alive "opened again"; drawn "opened again"
adb logcat -d | grep -E "RustyLobby|AndroidRuntime" | tail -30 || true


# ---- locked with the phone's own unlock. The emulator's fingerprint reader can't sign for a key, its PIN can.
adb shell locksettings set-pin 1234 > /dev/null; sleep 2
focus() { adb shell dumpsys window | grep -m1 mCurrentFocus | tr -d '\r'; }
asked() { for _ in $(seq 10); do focus | grep -qi "biometric\|credential" && return 0; sleep 1; done; return 1; }
# The first Back may only close the keyboard.
cancel() {
    for _ in 1 2 3; do
        adb shell input keyevent BACK
        # Pressing again too soon would send the app itself away.
        for _ in 1 2 3 4 5 6; do sleep 1; focus | grep -q MainActivity && return 0; done
    done
    focus; fail "couldn't cancel"
}
pin() { sleep 1; adb shell input text 1234; adb shell input keyevent ENTER; sleep 4; }
adb shell am force-stop $app; adb shell am start -W -n $app/.MainActivity; sleep 10
adb shell input tap $((1080 - $(px 26))) $((bottom - $(px 28))); sleep 2; drawn "settings, for the lock"
# The switch is just below the second button as wide as the page.
at=$(python3 -c "
from PIL import Image
i = Image.open('/tmp/screen.png').convert('RGB'); d = $(px 100) / 100; w, h = i.size; back = i.getpixel((int(6 * d), h // 2)); found, run = [], 0
for y in range(h):
    a, b = i.getpixel((int(24 * d), y)), i.getpixel((w - int(24 * d), y))
    if a == b != back: run += 1
    else:
        if 34 * d < run < 46 * d: found.append(y - run // 2)
        run = 0
print(found[1] if len(found) > 1 else '')")
[ -n "$at" ] || fail "couldn't find the lock setting"
adb shell input tap $((1080 - $(px 40))) $((at + $(px 52)))
asked || fail "didn't ask before locking"
pin; drawn "lock turned on"
adb shell cat $data/vault.json | tr -d '\r' > /tmp/vault.json
python3 -c "
import json; v = json.load(open('/tmp/vault.json')); assert v.get('finger') and not v['sealed'] and not v['salt'], sorted(k for k in v if v[k])" || fail "the sign-ins aren't locked"
n=$(signed_in); adb shell input keyevent HOME; sleep 3; adb shell kill -9 $(main); sleep 7
[ "$(signed_in)" != "$n" ] || fail "the background service couldn't sign in with the lock on"
say '{"user":"102","channel":"700","text":"locked but heard"}'; sleep 3
[ "$(note 'locked but heard')" -gt 0 ] || fail "no notification with the lock on"
echo "ok: messages arrive while locked"
n=$(signed_in); adb shell am start -W -n $app/.MainActivity; asked || fail "didn't ask when starting"
sleep 4; [ "$(signed_in)" = "$n" ] || fail "signed in before being unlocked"
cancel; alive "after cancelling"; drawn "locked"
adb shell dumpsys input_method | grep -q "mInputShown=true" && fail "the keyboard covers the lock screen"
[ "$(signed_in)" = "$n" ] || fail "cancelling unlocked it"
at=$(python3 -c "
from PIL import Image
i = Image.open('/tmp/screen.png').convert('RGB'); p = [y for y in range(i.height // 4, i.height * 3 // 4) for c in [i.getpixel((int(60 * $(px 100) / 100), y))] if max(c) > 150 and max(c) - min(c) > 90]
print(sum(p) // len(p))") || fail "no unlock button"
adb shell input tap 540 "$at"; asked || { focus; echo "tapped $at"; fail "the button didn't ask"; }
pin; sleep 4; [ "$(signed_in)" != "$n" ] || fail "didn't sign in after unlocking"
alive "unlocked"; drawn "unlocked"
adb shell input keyevent HOME; sleep 5; adb shell am start -W -n $app/.MainActivity; sleep 3
focus | grep -q MainActivity || fail "asked again after only a moment"
adb shell input keyevent HOME; sleep 66; adb shell am start -W -n $app/.MainActivity; asked || fail "didn't ask after a minute away"
cancel; drawn "covered"; adb shell input tap 540 "$at"; asked || fail "the cover's button didn't ask"
pin; alive "uncovered"; drawn "uncovered"
echo "ok: locks again after a minute away"
# With both processes gone nobody has the key, and the person is told.
adb shell input keyevent HOME; sleep 3; adb shell kill -9 $(main) $(adb shell ps -A | awk -v n=$app:stay '{ sub(/\r/, "") } $NF == n { print $2 }'); 
for _ in $(seq 30); do [ "$(note 'to get messages again')" -gt 0 ] && break; sleep 2; done
[ "$(note 'to get messages again')" -gt 0 ] || fail "nobody was told that messages stopped"
echo "ok: says so when it can't watch for messages"
adb logcat -d | grep -E "RustyLobby|AndroidRuntime" | tail -30 || true
adb shell locksettings clear --old 1234 > /dev/null || true

# ---- plugins: IRC and the chat log, awake in the background, and tied to one network
adb shell svc wifi enable; adb shell pm clear $app > /dev/null; adb install -r -g "$1" > /dev/null
work=$(mktemp -d)
curl -sfL https://github.com/ergochat/ergo/releases/download/v2.14.0/ergo-2.14.0-linux-x86_64.tar.gz | tar xz -C "$work" --strip-components 1
sed -i '/"\[::1\]:6667":/d' "$work/default.yaml"; cp "$work/default.yaml" "$work/ircd.yaml"
(cd "$work" && ./ergo mkcerts --quiet && ./ergo initdb --quiet && exec ./ergo run > /tmp/ergo.log 2>&1) &
sleep 4; mkfifo "$work/say"
python3 - "$work/say" > /tmp/irc.log <<'P' &
import socket, sys, threading, time
s = socket.create_connection(("127.0.0.1", 6667)); f = s.makefile("r", errors="replace"); w = lambda l: s.sendall((l + "\r\n").encode())
def read():
    for l in f:
        if l.startswith("PING"): w("PONG" + l[4:].strip())
        print(l.strip(), flush=True)
threading.Thread(target=read, daemon=True).start(); w("NICK mira"); w("USER mira 0 * :Mira"); time.sleep(3); w("JOIN #rust")
while True:
    for l in open(sys.argv[1]): w(l.strip())
P
sleep 5
heard() { grep -cE ":dave.* $1" /tmp/irc.log || true; }
irc() { echo "$1" > "$work/say"; }
wait_for() { for _ in $(seq "$3"); do [ "$(heard "$1")" -ge "$2" ] && return; sleep 1; done; adb exec-out screencap -p > "/tmp/screens/$(date +%s) irc.png"; tail -5 /tmp/irc.log; fail "IRC didn't see: $1, $2 times"; }
owner=$(adb shell stat -c %u /data/data/$app | tr -d '\r')
settings() {
    adb shell am force-stop $app; adb shell "mkdir -p $data; rm -rf $data/vault.json"
    python3 - "$1" > /tmp/settings.json <<'P'
import json, sys
irc = json.dumps({"server": "10.0.2.2", "nick": "dave", "channels": "#rust", "tls": "", "port": "6667"})
print(json.dumps({"seasonal": False, "connection": {"interface": sys.argv[1]},
    "plugins": [{"id": "irc", "on": True, "granted": {"connect": ["account"], "notify": True}}, {"id": "chat-log", "on": True, "granted": {"messages": True, "files": True}}],
    "accounts": [{"net": "fluxer", "origin": "http://127.0.0.1:9100", "token": "flx_good", "name": "dave"}, {"net": "plugin:irc", "origin": "10.0.2.2", "token": irc, "name": "dave"}]}))
P
    adb push /tmp/settings.json $data/settings.json > /dev/null
    adb shell "chown -R $owner:$owner $data; chmod 700 $data; chmod 600 $data/settings.json; restorecon -R $data"
    adb shell am start -W -n $app/.MainActivity > /dev/null
}
settings ""; wait_for "JOIN" 1 40; sleep 3; alive "with plugins"; drawn "with IRC"
n=$(signed_in); adb shell input keyevent HOME; sleep 6
irc "PRIVMSG dave :irc while away"; say '{"user":"102","channel":"700","text":"fluxer while held"}'; sleep 5
[ "$(note 'irc while away')" -gt 0 ] || fail "no notification from IRC in the background"
[ "$(note 'fluxer while held')" -gt 0 ] || fail "no notification from Fluxer while the app stays awake"
[ "$(heard QUIT)" = 0 ] || fail "IRC disconnected in the background"
[ "$(signed_in)" = "$n" ] || fail "the background service signed in as well"
echo "ok: IRC stays connected in the background and notifies, with one sign-in"
adb shell am start -W -n $app/.MainActivity > /dev/null; sleep 3; adb shell input keyevent HOME; sleep 3
adb shell "cat $data/plugins/chat-log/files/*/*/*" > /tmp/chat.log 2>/dev/null || true; adb shell "find $data/plugins -type f"
grep -q "<mira> irc while away" /tmp/chat.log && grep -q "fluxer while held" /tmp/chat.log || { head /tmp/chat.log; fail "the chat log lacks what was said"; }
echo "ok: both networks are in the chat log"
adb shell kill -9 $(main); wait_for "QUIT" 1 20; sleep 8
[ "$(signed_in)" != "$n" ] || fail "the background service didn't take over"
echo "ok: the background service takes over when Android ends the app"

# Mobile data reaches the same server, so staying away from it is the app's doing.
settings "Wi-Fi"; wait_for "JOIN" 2 60; sleep 2; drawn "on Wi-Fi only"
q=$(heard QUIT); adb shell svc wifi disable; sleep 5
adb shell "ping -c1 -W3 10.0.2.2" | grep "1 received" || echo "(no mobile data on this phone, so the next check proves less)"
adb shell am start -W -n $app/.MainActivity > /dev/null; sleep 35; j=$(heard JOIN); drawn "without Wi-Fi"
[ "$j" = 2 ] || fail "it used another network when Wi-Fi was gone"
adb shell svc wifi enable; wait_for "JOIN" 3 180
echo "ok: keeps to the chosen network"; alive "at the end"

# ---- a call on a Mumble server, whose sound a plugin carries, also with the app in the background
sudo apt-get update > /dev/null; sudo apt-get install -y mumble-server > /dev/null; sudo systemctl stop mumble-server 2>/dev/null || true
printf 'database=%s/mumble.sqlite\nlogfile=\nhost=0.0.0.0\nport=64738\n' "$work" > "$work/mumble.ini"; chmod 777 "$work"
mumble-server -ini "$work/mumble.ini" -fg > /tmp/mumble.log 2>&1 &
for _ in $(seq 40); do (exec 3<>/dev/tcp/127.0.0.1/64738) 2>/dev/null && break; sleep 0.5; done
print=$(openssl s_client -connect 127.0.0.1:64738 < /dev/null 2>/dev/null | openssl x509 -outform der | sha256sum | cut -d' ' -f1)
python3 tests/mumble_peer.py 127.0.0.1 64738 Mira > /tmp/mira.log 2>&1 &
adb shell am force-stop $app; adb shell "rm -rf $data/vault.json"
python3 - "$print" > /tmp/settings.json <<'P'
import json, sys
at = json.dumps({"server": "10.0.2.2", "nick": "dave", "pin": sys.argv[1]})
print(json.dumps({"seasonal": False, "plugins": [{"id": "mumble", "on": True, "granted": {"connect": ["account"], "udp": True, "voice": True}}], "accounts": [{"net": "plugin:mumble", "origin": "10.0.2.2", "token": at, "name": "dave"}]}))
P
adb push /tmp/settings.json $data/settings.json > /dev/null
adb shell "chown -R $owner:$owner $data; chmod 700 $data; chmod 600 $data/settings.json; restorecon -R $data"
adb shell am start -W -n $app/.MainActivity > /dev/null
mira() { for _ in $(seq "$2"); do grep -q "$1" /tmp/mira.log && return; sleep 1; done; adb exec-out screencap -p > "/tmp/screens/$(date +%s) mumble.png"; tail /tmp/mira.log /tmp/mumble.log; fail "Mumble didn't see: $1"; }
mira "dave channel" 40; mira "dave channel None mute 1 deaf 1" 10; sleep 2
[ "$(mic)" = 0 ] || fail "the microphone is on without a call"
adb shell input tap $(px 34) $((bar + $(px 98))); sleep 2; adb shell input tap $(px 180) $((bar + $(px 77))); sleep 2; drawn "Mumble channels"
adb shell input tap $(px 60) $((bottom - $(px 82))); mira "dave channel None mute 0 deaf 0" 20; sleep 4
alive "in a Mumble call"; [ "$(mic)" = 1 ] || fail "the microphone isn't on in a Mumble call"
lit=
for _ in 1 2 3 4 5 6; do
    drawn "Mumble call"; python3 -c "
from PIL import Image
i = Image.open('/tmp/screen.png').convert('RGB'); n = sum(1 for x in range(0, i.width, 2) for y in range(0, i.height, 2) for r, g, b in [i.getpixel((x, y))] if g > 150 and r < 100 and b < 160); print('talking light:', n); assert n > 1000" && { lit=1; break; }
    sleep 0.7
done
[ -n "$lit" ] || fail "nobody lights up while Mira talks"
adb shell input keyevent HOME; sleep 25; alive "in a Mumble call in the background"
[ "$(mic)" = 1 ] || fail "the microphone went off in the background"
grep -q "dave left" /tmp/mira.log && fail "the call was lost in the background"
adb shell dumpsys audio | grep -i "$(adb shell pidof $app | tr -d '\r')" | head -5 || true
p=$(adb shell pidof $app | tr -d '\r'); a=$(adb shell cat /proc/$p/stat | awk '{print $14+$15}'); sleep 10; b=$(adb shell cat /proc/$p/stat | awk '{print $14+$15}')
echo "CPU in a call in the background: $((b - a)) hundredths of a second in 10 s"
adb shell am start -W -n $app/.MainActivity > /dev/null; sleep 3
n=$(grep -c "mute 1 deaf 1" /tmp/mira.log); adb shell input tap $((540 + $(px 84))) $((bottom - $(px 40))); sleep 3; drawn "after the Mumble call"
[ "$(mic)" = 0 ] || fail "the microphone stayed on after the call"
[ "$(grep -c "mute 1 deaf 1" /tmp/mira.log)" -gt "$n" ] || fail "the server wasn't told that the call ended"
echo "ok: a call on Mumble, also in the background"; alive "after the Mumble call"
