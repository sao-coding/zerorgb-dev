#!/usr/bin/env bash
# Regenerate (gen) or verify (check) every golden case (lcd_* and led_*).
#   PLUGIN_RUN=/path/to/plugin_run [EMULATE_DISPLAY=1] tools/run_all.sh [gen|check]
set -uo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
mode="${1:-check}"
for g in lcd led; do
  if [ ! -x "$here/tools/$g-golden/target/debug/$g-golden" ] && [ ! -x "$here/tools/$g-golden/target/debug/$g-golden.exe" ]; then
    (cd "$here/tools/$g-golden" && cargo build) || exit 1
  fi
done
fail=0
for f in "$here"/tests/fixtures/*.json; do
  name="$(basename "$f" .json)"
  echo "== $name"
  "$here/tools/run_case.sh" "$name" "$mode" || fail=1
done
exit $fail
