#!/usr/bin/env bash
# Check the Wi-Fi stack's WPA2 against aircrack-ng, an independent
# implementation: it must recover the passphrase from our handshake, and decrypt
# our data frames. Needs `apt install aircrack-ng`.
set -euo pipefail
cd "$(dirname "$0")/../.."
cargo test -q --locked -p rosp-wifi --test station write_capture >/dev/null
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp target/tmp/wpa2.pcap "$work"
cd "$work"
printf 'password\nwrong guess\ncorrect horse battery\n' >words
aircrack-ng -w words -b 02:00:00:00:00:a0 wpa2.pcap >crack.out </dev/null
grep -q 'KEY FOUND! \[ correct horse battery \]' crack.out
echo "aircrack-ng accepts the four-way handshake"
airdecap-ng -e rosp-test -p 'correct horse battery' wpa2.pcap >decap.out
grep -Eq 'decrypted WPA +packets +5$' decap.out
for i in 0 1 2 3 4; do
    grep -aq "station payload $i" wpa2-dec.pcap
done
echo "airdecap-ng decrypts all data frames"
