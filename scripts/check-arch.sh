#!/usr/bin/env bash
# Mechanical architectural checks enforced in CI and locally.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

fail=0

echo "== 1. Retired D-Bus-service phrases =="
RETIRED_PATTERNS=(
  "Shared D-Bus contract"
  "Dual-served beside D-Bus"
  "Dual-serves beside D-Bus"
  "owns the bus connection"
  "issue D-Bus calls"
  "The D-Bus interface implementation"
)
for pattern in "${RETIRED_PATTERNS[@]}"; do
  if matches=$(grep -rnF -- "$pattern" \
    crates/timetrack-proto/Cargo.toml \
    crates/timetrack-service/src \
    crates/timetrack-gui/src); then
    echo "FAIL: retired D-Bus-service phrase '$pattern' found:" >&2
    echo "$matches" >&2
    fail=1
  fi
done

echo "== 2. Tray backend isolation (macos must not import windows) =="
if matches=$(grep -rnF -- "backend_windows" crates/timetrack-tray/src/backend_macos.rs); then
  echo "FAIL: backend_macos.rs references backend_windows:" >&2
  echo "$matches" >&2
  fail=1
fi

echo "== 3. Production module line-count ceiling (<= 900 non-test lines) =="
# Allowlisted legacy large modules tracked for future decomposition.
ALLOWLIST=(
  "crates/timetrack-core/src/ics.rs"
  "crates/timetrack-service/src/caldav.rs"
  "crates/timetrack-service/src/sync/merge.rs"
  "crates/timetrack-proto/src/lib.rs"
)

is_allowlisted() {
  local f="$1"
  for allowed in "${ALLOWLIST[@]}"; do
    if [ "$f" = "$allowed" ]; then
      return 0
    fi
  done
  return 1
}

while IFS= read -r -d '' file; do
  rel="${file#./}"
  case "$rel" in
    */tests.rs|*/tests/*|*/testsupport.rs) continue ;;
  esac
  # Count lines before an inline `mod tests {` block if present.
  prod_lines=$(awk '/^mod tests \{/{if (count > 0) count--; exit} {count++} END{print count+0}' "$rel")
  if [ "$prod_lines" -gt 900 ]; then
    if ! is_allowlisted "$rel"; then
      echo "FAIL: $rel has $prod_lines non-test lines (> 900 limit)" >&2
      fail=1
    else
      echo "NOTE: $rel ($prod_lines lines) is on the temporary allowlist"
    fi
  fi
done < <(find crates -path '*/src/*.rs' -print0 | sort -z)

echo "== 4. Dependency boundaries (no zbus 6 in service, no tokio in workspace) =="
if cargo tree -p timetrack-service -i zbus@6.3.0 >/dev/null 2>&1; then
  echo "FAIL: timetrack-service must not depend on zbus 6.x" >&2
  cargo tree -p timetrack-service -i zbus@6.3.0 >&2 || true
  fail=1
fi

tokio_tree=$(cargo tree -i tokio 2>/dev/null || true)
if [ -n "$tokio_tree" ]; then
  echo "FAIL: workspace dependency graph must not pull in tokio:" >&2
  echo "$tokio_tree" >&2
  fail=1
fi

if [ "$fail" != 0 ]; then
  echo "Architectural checks FAILED." >&2
  exit 1
fi
echo "All architectural checks passed."
