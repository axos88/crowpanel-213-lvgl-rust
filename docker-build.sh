#!/usr/bin/env bash
# Build the firmware in Docker and copy the resulting ELF into the working dir.
# Uses your local src/secrets.rs if present, else the example placeholders.
#
# Usage: ./docker-build.sh [output-path]     (default: ./esp-rs-app)
set -euo pipefail

cd "$(dirname "$0")"

image=crowpanel-fw
bin=/project/target/xtensa-esp32s3-espidf/release/esp-rs-app
out=${1:-esp-rs-app}

echo ">> building image '$image'"
docker build -t "$image" .

echo ">> extracting firmware -> $out"
cid=$(docker create "$image")
trap 'docker rm -f "$cid" >/dev/null 2>&1 || true' EXIT
docker cp "$cid:$bin" "$out"

echo ">> wrote $out"
echo "   flash it with:  espflash flash --port /dev/ttyUSB0 $out --monitor"
