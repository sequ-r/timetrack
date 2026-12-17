#!/usr/bin/env bash
# Idempotent, non-interactive development environment setup for TimeTrack.
# Installs the Linux GUI build libraries, headless Wayland GUI smoke-test
# dependencies, cargo-deny, and locked crate dependencies matching CI.
set -euo pipefail

# Ensure non-interactive bash shells (via BASH_ENV) apply ~/.bashrc exports.
if [ -f "$HOME/.bashrc" ]; then
  sed -i '/case \$- in/,/esac/d' "$HOME/.bashrc" 2>/dev/null || true
fi

CARGO_BIN="${CARGO_HOME:-$HOME/.cargo}/bin"
mkdir -p "$CARGO_BIN"
touch "$HOME/.bashrc"
PATH_EXPORT="export PATH=\"$CARGO_BIN:\$PATH\""
grep -qxF "$PATH_EXPORT" "$HOME/.bashrc" || echo "$PATH_EXPORT" >> "$HOME/.bashrc"
export PATH="$CARGO_BIN:$PATH"

# Install Linux GUI libraries and headless Wayland smoke-test dependencies
# (mirrors GUI_LIBS and GUI_RIG in .github/workflows/ci.yml).
if command -v apt-get >/dev/null 2>&1; then
  SUDO=""
  if [ "$(id -u)" -ne 0 ] && command -v sudo >/dev/null 2>&1; then
    SUDO="sudo"
  fi

  PKGS=(
    libxkbcommon-dev
    libxkbcommon-x11-dev
    libfreetype-dev
    libfontconfig-dev
    sway
    fonts-dejavu-core
    mesa-vulkan-drivers
  )
  MISSING=()
  for pkg in "${PKGS[@]}"; do
    if ! dpkg-query -W -f='${Status}' "$pkg" 2>/dev/null | grep -q 'install ok installed'; then
      MISSING+=("$pkg")
    fi
  done

  if [ "${#MISSING[@]}" -gt 0 ]; then
    $SUDO apt-get update -qq
    $SUDO env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "${MISSING[@]}"
  fi
fi

# Ensure rustfmt and clippy components are present when rustup manages the toolchain.
if command -v rustup >/dev/null 2>&1; then
  INSTALLED_COMPONENTS="$(rustup component list --installed 2>/dev/null || true)"
  for comp in rustfmt clippy; do
    if ! printf '%s\n' "$INSTALLED_COMPONENTS" | grep -q "^${comp}"; then
      rustup component add "$comp"
    fi
  done
fi

# Install cargo-deny (required by CI's blocking `cargo deny check bans licenses sources`).
if ! command -v cargo-deny >/dev/null 2>&1; then
  CARGO_DENY_VER="0.22.3"
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64|Linux-amd64) TARGET="x86_64-unknown-linux-musl" ;;
    Linux-aarch64|Linux-arm64) TARGET="aarch64-unknown-linux-musl" ;;
    *) TARGET="" ;;
  esac

  if [ -n "$TARGET" ]; then
    TARBALL="cargo-deny-${CARGO_DENY_VER}-${TARGET}.tar.gz"
    BASE_URL="https://github.com/EmbarkStudios/cargo-deny/releases/download/${CARGO_DENY_VER}"
    TMP_DIR="$(mktemp -d)"
    trap 'rm -rf "$TMP_DIR"' EXIT
    curl -fsSL "${BASE_URL}/${TARBALL}" -o "$TMP_DIR/$TARBALL"
    EXPECTED_SHA="$(curl -fsSL "${BASE_URL}/${TARBALL}.sha256" | awk '{print $1}')"
    printf '%s  %s\n' "$EXPECTED_SHA" "$TMP_DIR/$TARBALL" | sha256sum -c - >/dev/null
    tar -xzf "$TMP_DIR/$TARBALL" -C "$TMP_DIR"
    install -m 0755 "$TMP_DIR/cargo-deny-${CARGO_DENY_VER}-${TARGET}/cargo-deny" "$CARGO_BIN/cargo-deny"
    rm -rf "$TMP_DIR"
    trap - EXIT
  else
    cargo install --locked cargo-deny --version "$CARGO_DENY_VER"
  fi
fi

# Warm the Cargo registry cache for locked offline/fast builds.
cargo fetch --locked
