#!/usr/bin/env bash
# Golden-output tests for the ASUS Aura plugin.
#   PLUGIN_RUN=/path/to/plugin_run tools/run_all.sh check    # compare against tests/expected (default)
#   PLUGIN_RUN=/path/to/plugin_run tools/run_all.sh update   # regenerate tests/expected
#
# A case NAME consists of tests/fixtures/NAME.json (plugin_run fixture), NAME.actions (one
# `--do` action per line) and tests/expected/NAME.txt (stdout of plugin_run). An optional
# tests/fixtures/NAME.settings has one `key=value` per line, each passed to plugin_run as
# `--setting` (host settings such as `argb0_leds=300`, used to test non-default LED counts and
# chunking beyond 255 LEDs).
set -uo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
mode="${1:-check}"
PLUGIN_RUN="${PLUGIN_RUN:-plugin_run}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fail=0
for fixture in "$here"/tests/fixtures/*.json; do
  name="$(basename "$fixture" .json)"
  actions="$here/tests/fixtures/$name.actions"
  expected="$here/tests/expected/$name.txt"
  [ -f "$actions" ] || continue
  args=()
  while IFS= read -r a || [ -n "$a" ]; do a="${a%$'\r'}"; [ -n "$a" ] && args+=(--do "$a"); done < "$actions"
  settings=()
  if [ -f "$here/tests/fixtures/$name.settings" ]; then
    while IFS= read -r s || [ -n "$s" ]; do s="${s%$'\r'}"; [ -n "$s" ] && settings+=(--setting "$s"); done < "$here/tests/fixtures/$name.settings"
  fi
  out="$tmp/$name.out"
  "$PLUGIN_RUN" "$here" --fixture "$fixture" "${settings[@]}" "${args[@]}" 2>/dev/null | tr -d '\r' > "$out" \
    || echo "(plugin_run exited non-zero for $name)"
  if [ "$mode" = update ]; then
    cp "$out" "$expected"; echo "updated $name"
  elif diff -u --strip-trailing-cr "$expected" "$out" > "$tmp/$name.diff"; then
    echo "ok   $name"
  else
    echo "FAIL $name"; head -40 "$tmp/$name.diff"; fail=1
  fi
done
exit $fail
