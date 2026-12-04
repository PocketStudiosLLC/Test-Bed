#!/usr/bin/env bash
# Builds dist/test-bed-shot.jar: the secure-window screenshot program Test Bed
# pushes to a phone and runs with app_process (see shot/Shot.java).
# Needs the same SDK pieces as build.sh: build-tools 35 and platforms;android-35.
set -euo pipefail
cd "$(dirname "$0")"

SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}"
BT="$SDK/build-tools/${BUILD_TOOLS:-35.0.0}"
JAR="$SDK/platforms/android-${PLATFORM:-35}/android.jar"
for f in "$BT/d8" "$JAR"; do
    [[ -e $f ]] || { echo "missing $f" >&2; exit 1; }
done

OUT=build/shot
rm -rf "$OUT" && mkdir -p "$OUT/classes"
javac --release 11 -classpath "$JAR" -d "$OUT/classes" shot/Shot.java
"$BT/d8" --min-api 29 --lib "$JAR" --output "$OUT/test-bed-shot.jar" $(find "$OUT/classes" -name '*.class')
cp "$OUT/test-bed-shot.jar" dist/test-bed-shot.jar
echo "built $(pwd)/dist/test-bed-shot.jar"
