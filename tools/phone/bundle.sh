#!/usr/bin/env bash
# Put start.sh and the images of build/release into one file that runs on any
# Mac or Linux computer: tools/phone/bundle.sh OUTPUT
set -euo pipefail
output=${1:?usage: tools/phone/bundle.sh OUTPUT}
here=$(cd "$(dirname "$0")" && pwd)
{
    cat "$here/start.sh"
    echo __IMAGES__
    tar -czf - -C "$here/../../build/release" rosp-phone.img rosp-phone-safe.img | base64
} >"$output"
chmod +x "$output"
