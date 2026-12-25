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
"$ANDROID_HOME/emulator/emulator" -avd phone -no-window -no-audio -no-boot-anim -no-snapshot -gpu swiftshader_indirect > /tmp/emulator.log 2>&1 &
emulator=$!
python3 tests/mock/mock.py > /tmp/mock.log 2>&1 &
for _ in $(seq 150); do [ "$(adb shell getprop sys.boot_completed 2>/dev/null | tr -d '\r')" = 1 ] && break; kill -0 $emulator 2>/dev/null || break; sleep 2; done
kill -0 $emulator 2>/dev/null || { echo "the emulator closed:"; tail -30 /tmp/emulator.log; exit 1; }
sleep 15
adb root; sleep 3; adb wait-for-device
adb reverse tcp:9100 tcp:9100; adb reverse tcp:9200 tcp:9200

fail() { echo "FAILED: $1"; adb logcat -d | grep -E "RustyLobby|AndroidRuntime|DEBUG  |linker" | tail -80; exit 1; }
alive() { local p; p=$(adb shell pidof $app || true); [ -n "$p" ] || fail "not running $1"; echo "ok: running $1"; }
drawn() {
    adb exec-out screencap -p > /tmp/screen.png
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
