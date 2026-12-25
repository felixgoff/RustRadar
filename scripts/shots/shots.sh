#!/usr/bin/env bash
# Offline night/dusk/day screenshots of the realistic map (see README.md in this folder).
#
# usage: scripts/shots/shots.sh OUT_DIR [BINARY] [TIMES] [VIEWS]
#   BINARY  default target/debug/rustradar
#   TIMES   any of "night dusk day" (default "night day")
#   VIEWS   view names from the table below (default: all)
# Environment: NIGHT_DATA (default target/night-data), SIZE (1100x720), WAIT (seconds, 150),
# VK_ICD_FILENAMES if you want a particular Vulkan driver.
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../.." && pwd)
OUT=${1:?usage: shots.sh OUT_DIR [BINARY] [TIMES] [VIEWS]}
BIN=${2:-$REPO/target/debug/rustradar}
TIMES=${3:-"night day"}
ONLY=${4:-}
SIZE=${SIZE:-1100x720}
WAIT=${WAIT:-150}
NIGHT=${NIGHT_DATA:-$REPO/target/night-data}
if [ ! -d "$NIGHT/tiles" ]; then
  echo "no night tiles: run cargo xtask fixtures --night --out $NIGHT" >&2
  exit 1
fi
mkdir -p "$OUT"
OUT=$(cd "$OUT" && pwd)

# Unix ms: night 2026-12-20 22:00 local, day 2026-06-21 noon, dusk 2026-12-20 sun about -5 deg
EU_night=1797800400000 EU_day=1782036000000 EU_dusk=1797776400000
US_night=1797832800000 US_day=1782072000000 US_dusk=1797815700000

# name|zone|lat,lon,zoom,pitch,bearing|tiles
VIEWS_TABLE="
arlanda-v4|EU|59.6519,17.9186,13.5,45,30|committed
arlanda-apron|EU|59.6505,17.9290,16,65,330|night
stockholm-v5|EU|59.3293,18.0686,15.5,60,20|night
sfo-terminals|US|37.6150,-122.3870,16,65,60|night
sfo-field|US|37.6213,-122.3790,16,65,300|night
sfo-bay|US|37.6150,-122.3870,15,75,330|night
sfo-airfield|US|37.6150,-122.3800,13.6,60,190|night
sfo-approach|US|37.6140,-122.3560,15,75,282|night
sfo-us101|US|37.6300,-122.4020,16,70,150|night
lund-fields|EU|55.6400,13.3000,13.6,55,20|night
basel-region|EU|47.5500,7.6000,8.6,30,0|night
basel-towns|EU|47.5300,7.6200,10.6,45,0|night
basel-city|EU|47.5550,7.5950,12.4,55,0|night
"

for tod in $TIMES; do
  while IFS='|' read -r name zone view tiles; do
    [ -z "$name" ] && continue
    if [ -n "$ONLY" ] && ! echo " $ONLY " | grep -q " $name "; then continue; fi
    var=${zone}_${tod}
    now=${!var}
    fix="$OUT/fixtures/$name-$tod"
    mkdir -p "$fix"
    if [ "$tiles" = night ]; then src=$NIGHT/tiles; else src=$REPO/crates/map/tests/data/tiles; fi
    ln -sfn "$src" "$fix/tiles"
    ln -sfn "$HERE/data/runways.json" "$fix/runways.json"
    ln -sfn "$HERE/data/taxiways" "$fix/taxiways"
    ln -sfn "$HERE/data/reference_data.json" "$fix/reference_data.json"
    ln -sfn "$REPO/crates/scene/tests/data/airport_osm" "$fix/airport_osm"
    IFS=, read -r lat lon _ _ bearing <<< "$view"
    python3 -I "$HERE/flights.py" "$fix/live_flights.json" "$lat" "$lon" "$bearing" "$now" "$HERE/data/stands.json"
    rc=0
    "$BIN" --basemap realistic --now "$now" --set sky=sunny --set daylight=true --view "$view" \
      --size "$SIZE" --wait "$WAIT" --fixture "$fix" --screenshot "$OUT/$name-$tod.png" \
      > "$OUT/$name-$tod.log" 2>&1 || rc=$?
    echo "$name-$tod rc=$rc"
  done <<< "$VIEWS_TABLE"
done
