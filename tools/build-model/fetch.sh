#!/usr/bin/env bash
# Downloads the source model and builds model/ (the files pg embeds).
#   bash tools/build-model/fetch.sh
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
name=bekko-embedding-v1-a25m
revision=44f0b8af0f487acd0ccf1a7cb7ae7a29a6dfc09c
src="$root/target/model-src/$name"
mkdir -p "$src"
for f in config.json tokenizer.json model.safetensors; do
	[ -s "$src/$f" ] || { curl -sSfL --retry 3 -o "$src/$f.part" "https://huggingface.co/hotchpotch/$name/resolve/$revision/$f" && mv "$src/$f.part" "$src/$f"; }
done
cargo run --release -q -p build-model -- "$src" "$root/model"
