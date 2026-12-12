#!/usr/bin/env bash
# Run one golden case:
#   PLUGIN_RUN=/path/to/plugin_run [RF_GOLDEN=...] [LCD_GOLDEN=...] tools/run_case.sh <name> [gen|check]
# The plugin runs once with the actions of tests/fixtures/<name>.actions. The RF side (golden
# `capture` / `expect`) is checked by rf-golden against tests/expected/<name>.txt, the LCD screen
# packets (golden `lcd`) by lcd-golden against tests/expected/<name>.lcd.txt; a case may have
# either or both.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
name="$1"; mode="${2:-check}"
PLUGIN_RUN="${PLUGIN_RUN:-plugin_run}"
RF_GOLDEN="${RF_GOLDEN:-$here/tools/rf-golden/target/debug/rf-golden}"
LCD_GOLDEN="${LCD_GOLDEN:-$here/tools/lcd-golden/target/debug/lcd-golden}"
fixture="$here/tests/fixtures/$name.json"
actions="$here/tests/fixtures/$name.actions"
rf_expected="$here/tests/expected/$name.txt"
lcd_expected="$here/tests/expected/$name.lcd.txt"
has_rf=0; has_lcd=0
grep -q '^    "expect"' "$fixture" && has_rf=1
grep -q '^    "lcd"' "$fixture" && has_lcd=1
cd "$here"   # image paths in the actions are relative to the plugin directory
if [ "$mode" = gen ]; then
  if [ $has_rf = 1 ]; then "$RF_GOLDEN" gen "$fixture" > "$rf_expected"; echo "wrote $rf_expected"; fi
  if [ $has_lcd = 1 ]; then "$LCD_GOLDEN" gen "$fixture" > "$lcd_expected"; echo "wrote $lcd_expected"; fi
  exit 0
fi
args=()
while IFS= read -r a || [ -n "$a" ]; do a="${a%$'\r'}"; [ -n "$a" ] && args+=(--do "$a"); done < "$actions"
log="$(mktemp)"
trap 'rm -f "$log"' EXIT
"$PLUGIN_RUN" "$here" --fixture "$fixture" "${args[@]}" > "$log" 2>/dev/null || echo "(plugin_run exited non-zero)"
status=0
if [ $has_rf = 1 ]; then "$RF_GOLDEN" check "$fixture" "$rf_expected" "$log" || status=1; fi
if [ $has_lcd = 1 ]; then "$LCD_GOLDEN" check "$fixture" "$lcd_expected" "$log" || status=1; fi
exit $status
