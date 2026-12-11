#!/usr/bin/env bash
set -euo pipefail

DRY_RUN="${1:-}"
NOTES=$(gh release view "$TAG" --json body --jq '.body // ""' 2>/dev/null || true)
if [ -z "$NOTES" ]; then
  echo "No release notes found for $TAG"
  exit 0
fi

ISSUES=$(echo "$NOTES" | grep -oE '\(#[0-9]+\)' | grep -oE '[0-9]+' | sort -u || true)
if [ -z "$ISSUES" ]; then
  echo "No referenced issues in $TAG"
  exit 0
fi

IS_PRERELEASE=false
case "$TAG" in
  *-*) IS_PRERELEASE=true ;;
esac

for num in $ISSUES; do
  if [ "$DRY_RUN" = "--dry-run" ]; then
    echo "[dry-run] Would comment on #$num for $TAG (prerelease=$IS_PRERELEASE)"
    continue
  fi
  gh issue comment "$num" --body "Fixed in [$TAG](https://github.com/$GH_REPO/releases/tag/$TAG)." || true
  if [ "$IS_PRERELEASE" = "false" ]; then
    gh issue close "$num" --reason completed || true
  fi
done
