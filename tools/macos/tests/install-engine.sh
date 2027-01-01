#!/bin/bash
# tools/macos/install-engine.sh with a made-up engine and toolkit: a first install, an engine that does not start (all
# goes back), one built from source (kept), and the refusals. Touches nothing outside its own temporary folder.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../../.." && pwd)
tmp=$(cd "$(mktemp -d)" && pwd -P)
trap 'rm -rf "${tmp:?}"' EXIT
fail() { echo "FAIL install-engine: $*" >&2; exit 1; }
export HOME=$tmp/home
mkdir -p "$HOME/Downloads" "$tmp/redist/lib/external/D3DMetal.framework" "$tmp/redist/lib/wine" "$tmp/outer"
echo apple > "$tmp/redist/lib/external/D3DMetal.framework/D3DMetal"
mkdir "$tmp/in" && mv "$tmp/redist" "$tmp/in/redist"
hdiutil create -quiet -srcfolder "$tmp/in" -volname inner "$tmp/outer/Evaluation environment.dmg"
hdiutil create -quiet -srcfolder "$tmp/outer" -volname outer "$HOME/Downloads/Game_Porting_Toolkit_test.dmg"

# The Rosetta check of the installer is not what is tested here, and a build machine may not have it.
mkdir "$tmp/bin"
printf '#!/bin/sh\nexit 0\n' > "$tmp/bin/arch"
chmod +x "$tmp/bin/arch"
export PATH=$tmp/bin:$PATH

root=$tmp/WinMac
mkdir -p "$root/tools/macos"
cp "$repo/tools/macos/install-engine.sh" "$root/tools/macos/"
printf '[workspace.package]\nversion = "9.8.7"\n' > "$root/Cargo.toml"
echo x > "$root/winmac.example.toml"
# Stands in for the real start: the engine under test says whether it runs.
printf '#!/bin/sh\ncat target/wine-cx/mark\n[ "$(cat target/wine-cx/mark)" != broken ]\n' > "$root/tools/macos/winmac.sh"
chmod +x "$root/tools/macos/"*.sh

engine() { # engine <mark> <version>
    local e=$tmp/engine
    rm -rf "${e:?}"; mkdir -p "$e/target/engine" "$e/target/wine-cx/bin" "$e/target/wine-cx/lib" "$e/target/metal"
    printf '#!/bin/sh\n' > "$e/target/wine-cx/bin/wine"; chmod +x "$e/target/wine-cx/bin/wine"
    echo "$1" > "$e/target/wine-cx/mark"; echo "$1" > "$e/target/metal/bridge"
    printf '{"version": "%s"}\n' "$2" > "$e/target/engine/engine.json"
    tar -C "$e" -cJf "$tmp/$1.tar.xz" target
}
engine one 9.8.7; engine two 9.8.7; engine broken 9.8.7; engine other 1.2.3
run() { (cd / && "$root/tools/macos/install-engine.sh" "$@") > "$tmp/log" 2>&1; }
mark() { cat "$root/target/wine-cx/mark"; }
clean() { [ -z "$(find "$root/target" -maxdepth 1 -name 'engine-new.*')" ] || fail "a work folder was left"; }

run --archive "$tmp/one.tar.xz" || { cat "$tmp/log"; fail "first install"; }
[ "$(mark)" = one ] && [ -f "$root/target/wine-cx/lib/external/D3DMetal.framework/D3DMetal" ] && [ -f "$root/winmac.toml" ] || fail "parts are missing"
grep -q '^STEP 5 5 ' "$tmp/log" || fail "no steps for the app"
clean

! run --archive "$tmp/broken.tar.xz" || fail "a broken engine was accepted"
[ "$(mark)" = one ] && [ "$(cat "$root/target/metal/bridge")" = one ] || fail "the old engine did not come back"
grep -q '^error: .*Nothing was changed' "$tmp/log" || fail "no reason given"
clean

! run --archive "$tmp/other.tar.xz" || fail "another version was accepted"
grep -q 'v1.2.3' "$tmp/log" && [ "$(mark)" = one ] || fail "wrong version"
run --archive "$tmp/two.tar.xz" && [ "$(mark)" = two ] || fail "an update of a ready-built engine"
[ ! -e "$root/target/built-from-source" ] || fail "a ready-built engine is not worth keeping"

rm "$root/target/engine/engine.json"; echo mine > "$root/target/wine-cx/mark"
! run --archive "$tmp/one.tar.xz" || fail "an engine built here was replaced without being asked"
[ "$(mark)" = mine ] || fail "the engine built here was touched"
# Stopped at the first start, after the parts were swapped, and stopped between the two moves of one part.
cp "$root/tools/macos/winmac.sh" "$tmp/winmac.sh"
for signal in TERM HUP; do
    printf '#!/bin/sh\nkill -%s $PPID\nsleep 1\n' $signal > "$root/tools/macos/winmac.sh"
    ! run --archive "$tmp/one.tar.xz" --replace || fail "$signal was taken for success"
    [ "$(mark)" = mine ] && [ "$(cat "$root/target/metal/bridge")" = two ] || fail "$signal lost the engine built here"
    [ ! -e "$root/target/engine/engine.json" ] || fail "$signal left a part of the new engine"
    clean
done
cp "$tmp/winmac.sh" "$root/tools/macos/winmac.sh"
printf '#!/bin/sh\n/bin/mv "$@" || exit\ncase "$2" in */old/wine-cx) kill -TERM $PPID; sleep 1 ;; esac\n' > "$tmp/bin/mv"
chmod +x "$tmp/bin/mv"
! run --archive "$tmp/one.tar.xz" --replace || fail "a stop between two moves was taken for success"
rm "$tmp/bin/mv"
[ "$(mark)" = mine ] || fail "a stop between two moves lost the engine built here"
clean
# A new engine that does not start, and a stop while the old one goes back.
printf '#!/bin/sh\n/bin/mv "$@" || exit\ncase "$1" in */old/engine|*/old/metal) kill -TERM $PPID; sleep 1 ;; esac\n' > "$tmp/bin/mv"
chmod +x "$tmp/bin/mv"
! run --archive "$tmp/broken.tar.xz" --replace || fail "a stop on the way back was taken for success"
rm "$tmp/bin/mv"
[ "$(mark)" = mine ] && [ "$(cat "$root/target/metal/bridge")" = two ] || fail "a stop on the way back lost the engine built here"
clean
run --archive "$tmp/one.tar.xz" --replace && [ "$(mark)" = one ] || { cat "$tmp/log"; fail "--replace"; }
[ "$(cat "$root/target/built-from-source/wine-cx/mark")" = mine ] || fail "the engine built here was not kept"
# A stop when the new engine runs and the old one is not moved to its place yet: too late to stop, both stay.
rm "$root/target/engine/engine.json"; echo second > "$root/target/wine-cx/mark"
printf '#!/bin/sh\nkill -TERM $PPID\nsleep 1\nexec /bin/date "$@"\n' > "$tmp/bin/date"
chmod +x "$tmp/bin/date"
run --archive "$tmp/two.tar.xz" --replace || { cat "$tmp/log"; fail "a late stop ended the install"; }
rm "$tmp/bin/date"
[ "$(cat "$root"/target/built-from-source-*/wine-cx/mark)" = second ] && [ "$(mark)" = two ] || fail "a late stop lost the engine built here"

# The download: checked against its checksum, and used again from the cache.
mkdir "$tmp/www"; cp "$tmp/two.tar.xz" "$tmp/www/WinMac-engine-v9.8.7.tar.xz"
(cd "$tmp/www" && shasum -a 256 *.xz > WinMac-engine-v9.8.7.tar.xz.sha256)
export WINMAC_ENGINE_URL=file://$tmp/www
run && [ "$(mark)" = two ] || { cat "$tmp/log"; fail "download"; }
echo damaged >> "$tmp/www/WinMac-engine-v9.8.7.tar.xz"; rm -rf "${HOME:?}/Library"
! run || fail "a damaged download was accepted"
grep -q 'checksum' "$tmp/log" && [ "$(mark)" = two ] || { cat "$tmp/log"; fail "damaged download"; }
# Another image than Apple's toolkit: said in words, the app shows them.
hdiutil create -quiet -srcfolder "$tmp/www" -volname other "$tmp/other.dmg"
! run --archive "$tmp/one.tar.xz" --dmg "$tmp/other.dmg" || fail "another image was accepted"
grep -q "^error: other.dmg is not Apple's Game Porting Toolkit" "$tmp/log" && [ "$(mark)" = two ] || { cat "$tmp/log"; fail "no word about the wrong image"; }
clean
# A server that does not say how large the engine is: no percentage, but the download goes on.
printf '#!/bin/sh\ncase "$1" in -fsSLI) exit 22 ;; esac\nexec /usr/bin/curl "$@"\n' > "$tmp/bin/curl"
chmod +x "$tmp/bin/curl"
cp "$tmp/two.tar.xz" "$tmp/www/WinMac-engine-v9.8.7.tar.xz"; rm -rf "${HOME:?}/Library"
run && [ "$(mark)" = two ] || { cat "$tmp/log"; fail "a download without a known size"; }
rm "$tmp/bin/curl"
# A slow download: each percentage once, or the lines push the step out of the end of the log that the app reads.
printf '#!/bin/sh\nif [ "$4" = -C ]; then head -c 200 "${8#file://}" > "$7"; sleep 4; fi\nexec /usr/bin/curl "$@"\n' > "$tmp/bin/curl"
chmod +x "$tmp/bin/curl"
rm -rf "${HOME:?}/Library"
run && [ "$(mark)" = two ] || { cat "$tmp/log"; fail "a slow download"; }
rm "$tmp/bin/curl"
grep -q '^PROGRESS' "$tmp/log" && [ -z "$(grep '^PROGRESS' "$tmp/log" | uniq -d)" ] || { cat "$tmp/log"; fail "a percentage was printed twice"; }
rm "$HOME"/Downloads/*.dmg
! run --archive "$tmp/one.tar.xz" || fail "no toolkit"
grep -q 'Game Porting Toolkit' "$tmp/log" || fail "toolkit message"
[ -z "$(mount | grep "$tmp" || true)" ] || fail "an image is still mounted"
echo "PASS install-engine"
