#!/usr/bin/env bash
# Regenerate (gen) or verify (check) every golden case.
#   PLUGIN_RUN=/path/to/plugin_run tools/run_all.sh [gen|check]
set -uo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
mode="${1:-check}"
for tool in rf-golden lcd-golden; do
  if [ ! -x "$here/tools/$tool/target/debug/$tool" ] && [ ! -x "$here/tools/$tool/target/debug/$tool.exe" ]; then
    (cd "$here/tools/$tool" && cargo build) || exit 1
  fi
done
fail=0
for f in "$here"/tests/fixtures/*.json; do
  name="$(basename "$f" .json)"
  echo "== $name"
  "$here/tools/run_case.sh" "$name" "$mode" || fail=1
done
exit $fail
