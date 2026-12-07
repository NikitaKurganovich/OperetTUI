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
UPGRADE_MODE=0
FORCE_BUILD=0
STAMP_COMMIT=""

usage() {
  cat <<'USAGE'
Install or upgrade the OperetTUI Omarchy Shell bar widget plugin locally.

Usage: install.sh [OPTIONS]
  --system              Install operettui binary system-wide into /usr/local/bin (plugin stays per-user)
  --prefix <DIR>        Install operettui binary into <DIR>/bin (default: ~/.local)
  --skip-cargo-install  Do not build or install the operettui Rust binary
  --enable              Enable the widget in Omarchy after installation
  --section <SECTION>   Bar section (left|centerBegin|center|centerEnd|tray|right; implies --enable)
  --upgrade, --update   Upgrade binary and plugin in place
  --force               Force rebuild/reinstall even if already up to date
  --commit <SHA>        Record commit stamp in plugin directory
  -h, --help            Show this help message
USAGE
}

validate_section() {
  local section="$1"
  case "$section" in
    left|centerBegin|center|centerEnd|tray|right) ;;
    *)
      echo "error: invalid --section '$section' (expected: left, centerBegin, center, centerEnd, tray, or right)" >&2
      exit 1
      ;;
  esac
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
      validate_section "$2"
      ENABLE_PLUGIN=1
      BAR_SECTION="$2"
      shift 2
      ;;
    --upgrade|--update)
      UPGRADE_MODE=1
      shift
      ;;
    --force)
      FORCE_BUILD=1
      shift
      ;;
    --commit)
      [[ $# -ge 2 ]] || { echo "missing value for --commit" >&2; exit 1; }
      STAMP_COMMIT="$2"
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
  if (( UPGRADE_MODE )); then
    INSTALLER_ARGS+=(--upgrade)
  fi
  if (( FORCE_BUILD )); then
    INSTALLER_ARGS+=(--force)
  fi
  "$REPO_ROOT/install.sh" "${INSTALLER_ARGS[@]}" </dev/null
fi

DEST_PARENT="$(dirname -- "$DEST_DIR")"
mkdir -p "$DEST_PARENT"

STAGE_DIR="$DEST_PARENT/.operettui-stage.$$"
BACKUP_DIR="$DEST_PARENT/.operettui-backup.$$"

cleanup() {
  if [[ -d "$STAGE_DIR" ]]; then
    rm -rf "$STAGE_DIR"
  fi
}
trap cleanup EXIT

rm -rf "$STAGE_DIR" "$BACKUP_DIR"
mkdir -p "$STAGE_DIR/extensions/omarchy-shell"
chmod 0755 "$STAGE_DIR"

cp "$REPO_ROOT/manifest.json" "$STAGE_DIR/manifest.json"
cp -R "$SCRIPT_DIR/." "$STAGE_DIR/extensions/omarchy-shell/"
rm -rf "$STAGE_DIR/extensions/omarchy-shell/tests"

if [[ -n "$STAMP_COMMIT" ]]; then
  printf '%s\n' "$STAMP_COMMIT" > "$STAGE_DIR/.operettui-commit"
fi

if command -v omarchy >/dev/null 2>&1; then
  omarchy plugin validate "$STAGE_DIR" </dev/null
fi

WAS_INSTALLED=0
if [[ -e "$DEST_DIR" || -L "$DEST_DIR" ]]; then
  WAS_INSTALLED=1
  mv "$DEST_DIR" "$BACKUP_DIR"
fi

if ! mv "$STAGE_DIR" "$DEST_DIR"; then
  if (( WAS_INSTALLED )) && [[ -e "$BACKUP_DIR" ]]; then
    mv "$BACKUP_DIR" "$DEST_DIR" || true
  fi
  echo "error: failed to install plugin into $DEST_DIR" >&2
  exit 1
fi
rm -rf "$BACKUP_DIR"

if (( WAS_INSTALLED )); then
  echo "Upgraded plugin at $DEST_DIR"
else
  echo "Installed plugin to $DEST_DIR"
fi

if command -v omarchy-shell >/dev/null 2>&1; then
  if (( WAS_INSTALLED )); then
    omarchy-shell shell reloadPlugins </dev/null >/dev/null || true
  fi
  omarchy-shell shell rescanPlugins </dev/null >/dev/null || true
fi

if (( ENABLE_PLUGIN )) && command -v omarchy >/dev/null 2>&1; then
  if command -v jq >/dev/null 2>&1; then
    for _ in {1..40}; do
      if omarchy plugin list --json </dev/null 2>/dev/null | jq -e --arg id "$PLUGIN_ID" 'any(.[]; .id == $id)' >/dev/null 2>&1; then
        break
      fi
      sleep 0.05
    done
  fi
  if [[ -n "$BAR_SECTION" ]]; then
    omarchy plugin enable "$PLUGIN_ID" --section "$BAR_SECTION" </dev/null
  else
    omarchy plugin enable "$PLUGIN_ID" </dev/null
  fi
fi
