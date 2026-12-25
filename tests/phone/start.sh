#!/usr/bin/env bash
# Test tools/phone/start.sh with a program that acts as fastboot and a phone.
# Needs build/release, and a network connection for the first run.
set -euo pipefail
cd "$(dirname "$0")/../.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/bin"
cat >"$tmp/bin/fastboot" <<'E'
#!/usr/bin/env bash
# FAKE_PRODUCT and FAKE_UNLOCKED describe the phone; $FAKE/mode is its state.
echo "$*" >>"$FAKE/calls"
mode=$(cat "$FAKE/mode")
case "$1 ${2:-}" in
'devices ') [ "$mode" = none ] || printf 'ZY22TEST\tfastboot\n' ;;
'getvar product') echo "product: $([ "$mode" = lk2nd ] && echo lk2nd-msm8916 || echo "$FAKE_PRODUCT")" >&2 ;;
'getvar unlocked') echo "unlocked: $FAKE_UNLOCKED" >&2 ;;
'oem log') ;;
get_staged*) echo 'androidboot.serialno=ZY22TEST panel found' >"$2" ;;
'boot lk2nd-'*) echo lk2nd >"$FAKE/mode" ;;
'boot rosp-phone'*) cp "$2" "$FAKE/started" ;;
*) echo "fastboot: unexpected: $*" >&2; exit 1 ;;
esac
E
chmod +x "$tmp/bin/fastboot"
tools/phone/bundle.sh "$tmp/bundle"

try() { # product, unlocked, mode, script, arguments...
    export FAKE_PRODUCT=$1 FAKE_UNLOCKED=$2 FAKE=$tmp ROSP_FOLDER=$tmp/folder ROSP_WAIT=1
    echo "$3" >"$tmp/mode"
    : >"$tmp/calls"
    rm -f "$tmp/started"
    shift 3
    PATH=$tmp/bin:$PATH bash "$@" >"$tmp/output" 2>&1
}
check() { # what, command...
    local what=$1
    shift
    if "$@"; then echo "ok: $what"; else echo "FAILED: $what"; cat "$tmp/output"; exit 1; fi
}
refuses() { ! try "$@" && ! grep -q '^boot' "$tmp/calls"; }

check "starts a Moto G 2015" try osprey yes phone "$tmp/bundle"
check "with the normal image" cmp "$tmp/started" build/release/rosp-phone.img
check "keeps the log without the serial number" \
    grep -qx 'androidboot.serialno=(removed) panel found' "$tmp/folder/lk2nd.log"
check "safe start" try osprey yes phone "$tmp/bundle" safe
check "with the safe image" cmp "$tmp/started" build/release/rosp-phone-safe.img
check "goes on from lk2nd" try osprey yes lk2nd tools/phone/start.sh
check "refuses a locked phone" refuses osprey no phone tools/phone/start.sh
check "refuses an unknown phone" refuses merlin yes phone tools/phone/start.sh
check "gives up without a phone" refuses osprey yes none tools/phone/start.sh
check "never flashes" sh -c "! grep -nE 'fastboot\"? (flash|erase|format|oem unlock|set_active)' tools/phone/start.sh"
