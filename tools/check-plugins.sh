#!/usr/bin/env bash
# Run every bundled plugin's golden packet tests against the plugin_run harness.
#   tools/check-plugins.sh          (builds plugin_run in release mode first)
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
(cd "$root" && cargo build --release -q -p zerorgb-plugin-host --example plugin_run)
export PLUGIN_RUN="$root/target/release/examples/plugin_run"
[ -x "$PLUGIN_RUN" ] || PLUGIN_RUN="$PLUGIN_RUN.exe"
fail=0
for dir in "$root"/plugins/*/; do
  name="$(basename "$dir")"
  if [ -x "$dir/tools/run_all.sh" ] || [ -f "$dir/tools/run_all.sh" ]; then
    echo "### $name"
    bash "$dir/tools/run_all.sh" check > "$root/target/check-$name.log" 2>&1 && echo "ok" || { echo "FAILED (see target/check-$name.log)"; head -n 40 "$root/target/check-$name.log"; fail=1; }
  fi
done
exit $fail
