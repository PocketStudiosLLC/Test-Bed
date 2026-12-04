#!/usr/bin/env bash
# Makes Test Bed's icons from org.testbed.TestBed.svg: hicolor PNGs (Linux),
# test-bed.ico (Windows exe and installer) and the phone app's legacy
# launcher PNGs (Android 6-7; 8+ uses the adaptive vector icon).
# Needs rsvg-convert and ImageMagick. The outputs are committed.
set -euo pipefail
cd "$(dirname "$0")"
SVG=org.testbed.TestBed.svg

for s in 16 24 32 48 64 128 256 512; do
    mkdir -p "hicolor/${s}x${s}/apps"
    rsvg-convert -w "$s" -h "$s" "$SVG" -o "hicolor/${s}x${s}/apps/org.testbed.TestBed.png"
done
mkdir -p hicolor/scalable/apps
cp "$SVG" hicolor/scalable/apps/org.testbed.TestBed.svg

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
for s in 16 20 24 32 40 48 64 256; do
    rsvg-convert -w "$s" -h "$s" "$SVG" -o "$tmp/$s.png"
done
magick "$tmp"/{16,20,24,32,40,48,64,256}.png test-bed.ico

res=../../android-helper/res
for d in mdpi:48 hdpi:72 xhdpi:96 xxhdpi:144 xxxhdpi:192; do
    mkdir -p "$res/mipmap-${d%%:*}"
    rsvg-convert -w "${d##*:}" -h "${d##*:}" "$SVG" -o "$res/mipmap-${d%%:*}/ic_launcher.png"
done
echo "icons made"
