#!/usr/bin/env bash
set -euo pipefail

PLUGIN_ID="io.github.nikitakurganovich.operettui"
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/../.." && pwd)"
DEST_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/omarchy/plugins/$PLUGIN_ID"

SKIP_CARGO=0
SYSTEM_INSTALL=0
PREFIX=""
ENABLE_PLUGIN=0
BAR_SECTION=""

usage() {
  cat <<'USAGE'
Install the OperetTUI Omarchy Shell bar widget plugin locally.

Usage: install.sh [OPTIONS]
  --system              Install operettui binary system-wide into /usr/local/bin (plugin stays per-user)
  --prefix <DIR>        Install operettui binary into <DIR>/bin (default: ~/.local)
  --skip-cargo-install  Do not build or install the operettui Rust binary
  --enable              Enable the widget in Omarchy after installation
  --section <SECTION>   Bar section when used with --enable (left|centerBegin|center|centerEnd|tray|right)
  -h, --help            Show this help message
USAGE
}

while (( $# > 0 )); do
  case "$1" in
    --system)
      SYSTEM_INSTALL=1
      shift
      ;;
    --prefix)
      [[ $# -ge 2 ]] || { echo "missing value for --prefix" >&2; exit 1; }
      PREFIX="$2"
      shift 2
      ;;
    --skip-cargo-install)
      SKIP_CARGO=1
      shift
      ;;
    --enable)
      ENABLE_PLUGIN=1
      shift
      ;;
    --section)
      [[ $# -ge 2 ]] || { echo "missing value for --section" >&2; exit 1; }
      BAR_SECTION="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

if (( SYSTEM_INSTALL )) && [[ -n "$PREFIX" ]]; then
  echo "error: --system and --prefix cannot be used together" >&2
  exit 1
fi

if (( ! SKIP_CARGO )); then
  INSTALLER_ARGS=()
  if (( SYSTEM_INSTALL )); then
    INSTALLER_ARGS+=(--system)
  elif [[ -n "$PREFIX" ]]; then
    INSTALLER_ARGS+=(--prefix "$PREFIX")
  fi
  "$REPO_ROOT/install.sh" "${INSTALLER_ARGS[@]}"
fi

STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR"' EXIT

mkdir -p "$STAGE_DIR/extensions/omarchy-shell"
cp "$REPO_ROOT/manifest.json" "$STAGE_DIR/manifest.json"
cp -R "$SCRIPT_DIR/." "$STAGE_DIR/extensions/omarchy-shell/"
rm -rf "$STAGE_DIR/extensions/omarchy-shell/tests"

if command -v omarchy >/dev/null 2>&1; then
  omarchy plugin validate "$STAGE_DIR"
fi

mkdir -p "$(dirname -- "$DEST_DIR")"
rm -rf "$DEST_DIR"
cp -R "$STAGE_DIR" "$DEST_DIR"
echo "Installed plugin to $DEST_DIR"

if command -v omarchy-shell >/dev/null 2>&1; then
  omarchy-shell shell rescanPlugins >/dev/null || true
fi

if (( ENABLE_PLUGIN )) && command -v omarchy >/dev/null 2>&1; then
  if [[ -n "$BAR_SECTION" ]]; then
    omarchy plugin enable "$PLUGIN_ID" --section "$BAR_SECTION"
  else
    omarchy plugin enable "$PLUGIN_ID"
  fi
fi
