#!/usr/bin/env bash
# Documentation guardrails: relative links/anchors, ADR status/index, retired phrases.
# Invoked by scripts/check-arch.sh (and so by CI's arch job).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if ! command -v python3 >/dev/null 2>&1; then
  echo "FAIL: python3 is required for scripts/check-docs.sh" >&2
  exit 1
fi

exec python3 "$ROOT/scripts/check-docs.py" "$ROOT"
