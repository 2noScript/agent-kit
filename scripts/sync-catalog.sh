#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SPEC_FILE="$ROOT_DIR/specs/catalog.json"

TARGETS=(
  "$ROOT_DIR/packages/rust/src/catalog.json"
  "$ROOT_DIR/packages/typescript/src/catalog.json"
  "$ROOT_DIR/packages/python/src/agent_kit/catalog.json"
)

if [[ ! -f "$SPEC_FILE" ]]; then
  echo "Missing spec file: $SPEC_FILE" >&2
  exit 1
fi

validate_json() {
  if command -v jq >/dev/null 2>&1; then
    jq empty "$SPEC_FILE" >/dev/null
  elif command -v python3 >/dev/null 2>&1; then
    python3 -m json.tool "$SPEC_FILE" >/dev/null
  elif command -v bun >/dev/null 2>&1; then
    bun -e "JSON.parse(require('node:fs').readFileSync('$SPEC_FILE', 'utf8'))"
  fi
}

validate_json

check_only=false
if [[ "${1:-}" == "--check" ]]; then
  check_only=true
elif [[ -n "${1:-}" ]]; then
  echo "Usage: $0 [--check]" >&2
  exit 2
fi

if $check_only; then
  drifted=0
  for target in "${TARGETS[@]}"; do
    if [[ ! -f "$target" ]] || ! cmp -s "$SPEC_FILE" "$target"; then
      echo "OUT OF SYNC: ${target#"$ROOT_DIR/"}" >&2
      drifted=1
    fi
  done
  if [[ "$drifted" -ne 0 ]]; then
    exit 1
  fi
  echo "catalog.json is in sync across all packages"
  exit 0
fi

for target in "${TARGETS[@]}"; do
  mkdir -p "$(dirname "$target")"
  cp "$SPEC_FILE" "$target"
  echo "synced ${target#"$ROOT_DIR/"}"
done
