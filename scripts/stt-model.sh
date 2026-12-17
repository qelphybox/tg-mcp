#!/usr/bin/env bash
# Fetch a whisper.cpp model for the -stt image (#59, ADR-0006), checked
# against its known SHA-256, into a directory: skipped when it is there.
#
#   scripts/stt-model.sh base ./models     # → ./models/ggml-base.bin
#
# The models are ggerganov's ggml conversions of OpenAI's Whisper (MIT), from
# huggingface.co/ggerganov/whisper.cpp. Multilingual ones only: a `.en` model
# hears English alone. Sizes and what they cost: docs/stt.md.
set -euo pipefail

name="${1:?usage: $0 <tiny|base|small> <dir>}"
dir="${2:?usage: $0 <tiny|base|small> <dir>}"
case "$name" in
  tiny) sha=be07e048e1e599ad46341c8d2a135645097a538221678b7acdd1b1919c6e1b21 ;;
  base) sha=60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe ;;
  small) sha=1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b ;;
  *) echo "unknown model: $name (tiny, base or small)" >&2; exit 2 ;;
esac
file="$dir/ggml-$name.bin"
mkdir -p "$dir"
if [ -f "$file" ] && echo "$sha  $file" | sha256sum -c --quiet - 2>/dev/null; then
  echo "$file is there"
  exit 0
fi
curl -fsSL --retry 3 -o "$file.part" \
  "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-$name.bin"
echo "$sha  $file.part" | sha256sum -c --quiet - || {
  echo "ggml-$name.bin doesn't match its SHA-256: not kept" >&2
  rm -f "$file.part"; exit 1; }
mv "$file.part" "$file"
echo "$file"
