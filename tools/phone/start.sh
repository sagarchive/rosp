#!/usr/bin/env bash
# Start ROSP on a phone from a Mac or Linux computer, without writing to it.
#
#   tools/phone/start.sh         start ROSP
#   tools/phone/start.sh safe    start it without button and touch drivers
#
# Downloads fastboot from Google and the lk2nd bootloader if they are missing.
# Everything is loaded into the phone's memory only: a restart brings Android
# back. tools/phone/bundle.sh makes a copy of this that contains ROSP.
set -euo pipefail

image=rosp-phone.img
case ${1:-} in
'') ;;
safe) image=rosp-phone-safe.img ;;
*) sed -n '2,10s/^# \{0,1\}//p' "$0" >&2; exit 2 ;;
esac

lk2nd=https://github.com/msm8916-mainline/lk2nd/releases/download/23.1
self=$(cd "$(dirname "$0")" && pwd)/$(basename "$0")
built=$(dirname "$self")/../../build/release
folder=${ROSP_FOLDER:-$HOME/rosp-phone}
mkdir -p "$folder"
cd "$folder"

say() { printf '\n%s\n' "$*"; }
stop() { say "STOPPED: $*"; exit 1; }

checksum() { # file
    if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi |
        cut -d ' ' -f 1
}

fetch() { # name, URL, SHA-256
    if [ ! -f "$1" ] || [ "$(checksum "$1")" != "$3" ]; then
        echo "downloading $1"
        curl -fL --progress-bar -o "$1.part" "$2"
        [ "$(checksum "$1.part")" = "$3" ] || stop "$1 is not the file this script expects."
        mv "$1.part" "$1"
    fi
}

if grep -q '^__IMAGES__$' "$self"; then
    sed '1,/^__IMAGES__$/d' "$self" | base64 --decode | tar -xzf -
elif [ -f "$built/$image" ]; then
    cp "$built/$image" .
else
    stop "ROSP is not built. Run tools/build.sh first."
fi

fastboot=$(command -v fastboot || true)
if [ -z "$fastboot" ]; then
    if [ ! -x platform-tools/fastboot ]; then
        system=$(uname -s | tr '[:upper:]' '[:lower:]')
        echo "downloading fastboot from Google"
        curl -fL --progress-bar -o tools.zip \
            "https://dl.google.com/android/repository/platform-tools-latest-$system.zip"
        unzip -qo tools.zip
    fi
    fastboot=$PWD/platform-tools/fastboot
fi

# A value the phone's bootloader reports, or nothing. Never waits for a phone.
ask() { # name
    "$fastboot" getvar "$1" 2>&1 | tr -d '\r' | sed -n "s/^$1: *//p" | head -1
}
present() { [ -n "$("$fastboot" devices 2>/dev/null)" ]; }
wait_for() { # what to do, then how to tell it was done
    say "$1"
    shift
    for _ in $(seq "${ROSP_WAIT:-180}"); do
        if "$@"; then return; fi
        sleep 1
    done
    stop "no phone in the right mode appeared. Try another cable or USB port."
}

in_lk2nd() { present && [[ $(ask product) == lk2nd-* ]]; }

wait_for "1. Turn the phone off. Hold Volume Down and Power until the bootloader
   screen appears, then connect the USB cable." present

if ! in_lk2nd; then
    product=$(ask product)
    case $product in
    osprey* | surnia* | harpia*)
        loader="lk2nd-msm8916.img"
        sum=8f5f788b45b96447517ff121f20841e6bfc95a5d7c4b48fdedb855d90f593144 ;;
    land | riva | rolex)
        loader="lk2nd-msm8952.img"
        sum=938d35fa5b2a6702af56b5082d19be2e3196bfec1a17bbc598b75614a9f63b05 ;;
    potter* | ali* | mido | tissot* | daisy* | vince)
        loader="lk2nd-msm8953.img"
        sum=2170c90c4b28a0d6dd31ec942500dc1fc4da94a34dbfd0676238ba1de1353cfa ;;
    *) stop "this phone says it is '$product', which ROSP has no image for." ;;
    esac
    echo "   found: $product"
    [ "$(ask unlocked)" != no ] || stop "the bootloader is locked."
    fetch "$loader" "$lk2nd/$loader" "$sum"
fi

if ! in_lk2nd; then
    say "2. Starting lk2nd. As soon as the screen changes, HOLD Volume Down until
   its menu appears."
    "$fastboot" boot "$loader" ||
        stop "the phone refused to start from memory. Nothing was changed."
    wait_for "   Waiting for lk2nd." in_lk2nd
fi

# lk2nd's own log says which screen it found. Serial numbers stay out of it.
if "$fastboot" oem log >/dev/null 2>&1 && "$fastboot" get_staged lk2nd.raw >/dev/null 2>&1; then
    sed -E 's/(serial(no)?[^ =:]*[=: ]+)[^ ]+/\1(removed)/gI' lk2nd.raw >lk2nd.log 2>/dev/null ||
        sed -E 's/(serial(no)?[^ =:]*[=: ]+)[^ ]+/\1(removed)/g' lk2nd.raw >lk2nd.log
fi
rm -f lk2nd.raw

say "3. Starting ROSP."
"$fastboot" boot "$image" || stop "lk2nd did not accept the image."
say "Done. The phone should show a few lines of text, then ROSP.
   Volume buttons move the yellow frame, Power presses.
   Take a photo of the screen, whatever it shows.
   Bootloader log, if there is one: $folder/lk2nd.log
   Back to Android: hold Power for about 10 seconds."
exit 0
