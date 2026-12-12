#!/usr/bin/env bash
# Golden-output tests for the ASUS TUF LC III LCD plugin.
#   PLUGIN_RUN=/path/to/plugin_run tools/run_all.sh check   # compare against tests/expected (default)
#   PLUGIN_RUN=/path/to/plugin_run tools/run_all.sh gen     # regenerate tests/expected ("update" is an alias)
#
# A case NAME consists of tests/fixtures/NAME.actions (one `--do` action per line; image paths are
# relative to the plugin directory, which is the working directory of the run) and
# tests/expected/NAME.txt (stdout of plugin_run). The virtual device is tests/fixtures/NAME.json when present, else the shared
# tests/fixtures/dev.json. An optional tests/fixtures/NAME.settings has one `key=value` per line,
# each passed to plugin_run as `--setting`.
set -uo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
mode="${1:-check}"
PLUGIN_RUN="${PLUGIN_RUN:-plugin_run}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
cd "$here" || exit 1
fail=0
for actions in "$here"/tests/fixtures/*.actions; do
  name="$(basename "$actions" .actions)"
  fixture="$here/tests/fixtures/$name.json"
  [ -f "$fixture" ] || fixture="$here/tests/fixtures/dev.json"
  expected="$here/tests/expected/$name.txt"
  args=()
  while IFS= read -r a || [ -n "$a" ]; do
    a="${a%$'\r'}"
    [ -n "$a" ] && args+=(--do "$a")
  done < "$actions"
  settings=()
  if [ -f "$here/tests/fixtures/$name.settings" ]; then
    while IFS= read -r s || [ -n "$s" ]; do s="${s%$'\r'}"; [ -n "$s" ] && settings+=(--setting "$s"); done < "$here/tests/fixtures/$name.settings"
  fi
  out="$tmp/$name.out"
  "$PLUGIN_RUN" "$here" --fixture "$fixture" ${settings[@]+"${settings[@]}"} ${args[@]+"${args[@]}"} 2>/dev/null | tr -d '\r' > "$out" \
    || echo "(plugin_run exited non-zero for $name)"
  if [ "$mode" = gen ] || [ "$mode" = update ]; then
    cp "$out" "$expected"; echo "generated $name"
  elif diff -u --strip-trailing-cr "$expected" "$out" > "$tmp/$name.diff"; then
    echo "ok   $name"
  else
    echo "FAIL $name"; head -40 "$tmp/$name.diff"; fail=1
  fi
done
exit $fail
