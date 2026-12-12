#!/usr/bin/env bash
# Run one golden case (name prefix lcd_ or led_ selects the checker).
#   PLUGIN_RUN=/path/to/plugin_run [LCD_GOLDEN=...] [LED_GOLDEN=...] [EMULATE_DISPLAY=1] tools/run_case.sh <name> [gen|check]
#
# The actions of an lcd_ case use the host display actions `image:<display>:<jpeg>` and
# `brightness:<display>:<percent>`. While the harness does not know them the case is reported
# as PENDING (exit status 0), unless EMULATE_DISPLAY=1, which runs a patched copy of the plugin
# (tools/emulate_display.mjs) so the display code paths are still exercised.
set -euo pipefail
here="$(cd "$(dirname "$0")/.." && pwd)"
name="$1"; mode="${2:-check}"
PLUGIN_RUN="${PLUGIN_RUN:-plugin_run}"
case "$name" in
  lcd_*) GOLDEN="${LCD_GOLDEN:-$here/tools/lcd-golden/target/debug/lcd-golden}" ;;
  led_*) GOLDEN="${LED_GOLDEN:-$here/tools/led-golden/target/debug/led-golden}" ;;
  *) echo "unknown case prefix: $name" >&2; exit 2 ;;
esac
fixture="$here/tests/fixtures/$name.json"
expected="$here/tests/expected/$name.txt"
actions="$here/tests/fixtures/$name.actions"
cd "$here"   # image paths in the actions are relative to the plugin directory
if [ "$mode" = gen ]; then "$GOLDEN" gen "$fixture" > "$expected"; echo "wrote $expected"; exit 0; fi

# Does the harness know every display action this case uses?
supported=1
for kind in image brightness; do
  if grep -q "^$kind:" "$actions"; then
    probe_out="$("$PLUGIN_RUN" "$here" --fixture "$fixture" --do "$kind:lcd:0" 2>&1 || true)"
    case "$probe_out" in *"unknown action"*) supported=0 ;; esac
  fi
done

plugin="$here"; scratch=""
if [ "$supported" = 0 ]; then
  if [ "${EMULATE_DISPLAY:-0}" != 1 ]; then
    echo "PENDING (harness has no image:/brightness: action; set EMULATE_DISPLAY=1 to emulate)"; exit 0
  fi
  scratch="$(mktemp -d)"; trap 'rm -rf "$scratch"' EXIT
  mapfile -t mapped < <(node "$here/tools/emulate_display.mjs" "$here" "$actions" "$scratch")
  plugin="$scratch"; args=(); for a in "${mapped[@]}"; do args+=(--do "$a"); done
  echo "(emulated display actions)"
else
  args=(); while IFS= read -r a || [ -n "$a" ]; do a="${a%$'\r'}"; [ -n "$a" ] && args+=(--do "$a"); done < "$actions"
fi

log="$(mktemp)"
trap 'rm -f "$log"; [ -z "$scratch" ] || rm -rf "$scratch"' EXIT
"$PLUGIN_RUN" "$plugin" --fixture "$fixture" ${args[@]+"${args[@]}"} > "$log" 2>/dev/null || echo "(plugin_run exited non-zero)"
"$GOLDEN" check "$fixture" "$expected" "$log"
