#!/usr/bin/env bash
# Render the staff portraits into small square WebP sprites.
#
# Sources live in `assets/staff-src/` and are named after the character, so a
# new bee is one file plus one line in `src/staff.ts`. Six portraits were
# carried over from the beebots dashboard (`bees/bizzy|boozy|breezy.jpg`,
# `data/bee-images/bee1|bee2|bee3.jpg`).
set -euo pipefail

src="assets/staff-src"
out="public/staff"
size=128

mkdir -p "$out"
shopt -s nullglob
for f in "$src"/*.jpg "$src"/*.png "$src"/*.webp; do
  stem="$(basename "${f%.*}")"
  magick "$f" -resize "${size}x${size}^" -gravity center -extent "${size}x${size}" \
    -quality 82 "$out/$stem.webp"
done

echo "done: $(ls -1 "$out"/*.webp | wc -l) staff sprites in $out"
