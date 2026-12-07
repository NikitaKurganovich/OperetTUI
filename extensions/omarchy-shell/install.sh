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
BIND_SHORTCUT=0
UNBIND_SHORTCUT=0

usage() {
  cat <<'USAGE'
Install or upgrade the OperetTUI Omarchy Shell bar widget plugin locally.

Usage: install.sh [OPTIONS]
  --system              Install operettui binary system-wide into /usr/local/bin (plugin stays per-user)
  --prefix <DIR>        Install operettui binary into <DIR>/bin (default: ~/.local)
  --skip-cargo-install  Do not build or install the operettui Rust binary
  --enable              Enable the widget in Omarchy after installation
  --section <SECTION>   Bar section (left|centerBegin|center|centerEnd|tray|right; implies --enable)
  --bind-shortcut       Add SUPER+ALT+O (toggle panel) and SUPER+CTRL+ALT+O (quick toggle) to Hyprland bindings.lua
  --unbind-shortcut     Remove the managed OperetTUI shortcut block from Hyprland bindings.lua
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
    --bind-shortcut)
      BIND_SHORTCUT=1
      shift
      ;;
    --unbind-shortcut)
      UNBIND_SHORTCUT=1
      shift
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

if (( BIND_SHORTCUT && UNBIND_SHORTCUT )); then
  echo "error: --bind-shortcut and --unbind-shortcut cannot be used together" >&2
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

BINDINGS_FILE="${XDG_CONFIG_HOME:-$HOME/.config}/hypr/bindings.lua"

reload_hyprland() {
  if ! command -v hyprctl >/dev/null 2>&1; then
    return 0
  fi
  if [[ -z "${HYPRLAND_INSTANCE_SIGNATURE:-}" && "${OPERETTUI_FORCE_HYPRCTL_RELOAD:-0}" != "1" ]]; then
    return 0
  fi
  hyprctl reload </dev/null >/dev/null 2>&1 || true
}

validate_lua_syntax() {
  local file="$1"
  if command -v luac >/dev/null 2>&1; then
    luac -p "$file" </dev/null
  fi
}

has_managed_block() {
  local file="$1"
  [[ -f "$file" ]] || return 1
  grep -qE '^[[:space:]]*--[[:space:]]*operettui[[:space:]]*$' "$file" \
    && grep -qE '^[[:space:]]*--[[:space:]]*end operettui[[:space:]]*$' "$file"
}

strip_managed_block() {
  local src="$1"
  local dst="$2"
  if [[ ! -f "$src" ]]; then
    : > "$dst"
    return 0
  fi
  if ! has_managed_block "$src"; then
    awk '
      { lines[++n] = $0 }
      END {
        while (n > 0 && lines[n] ~ /^[[:space:]]*$/) n--
        for (i = 1; i <= n; i++) print lines[i]
      }
    ' "$src" > "$dst"
    return 0
  fi
  awk '
    /^[[:space:]]*--[[:space:]]*operettui[[:space:]]*$/ { in_block = 1; next }
    in_block && /^[[:space:]]*--[[:space:]]*end operettui[[:space:]]*$/ { in_block = 0; next }
    !in_block { lines[++n] = $0 }
    END {
      while (n > 0 && lines[n] ~ /^[[:space:]]*$/) n--
      for (i = 1; i <= n; i++) print lines[i]
    }
  ' "$src" > "$dst"
}

has_binding_conflict() {
  local file="$1"
  local target_sig="$2"
  [[ -f "$file" ]] || return 1
  awk -v target="$target_sig" -v sq="'" '
    function norm_chord(raw,    parts, n, i, j, tmp, out) {
      gsub(/[[:space:]]+/, "", raw)
      raw = toupper(raw)
      if (raw == "") return ""
      n = split(raw, parts, "+")
      for (i = 1; i <= n; i++) {
        for (j = i + 1; j <= n; j++) {
          if (parts[i] > parts[j]) {
            tmp = parts[i]; parts[i] = parts[j]; parts[j] = tmp
          }
        }
      }
      out = parts[1]
      for (i = 2; i <= n; i++) out = out "+" parts[i]
      return out
    }
    BEGIN {
      q_re = "\"[^\"]*\"|" sq "[^" sq "]*" sq
      found = 0
    }
    /^[[:space:]]*--/ { next }
    /\.bind(_hold)?[[:space:]]*\(/ || /bind[[:space:]]*\(/ {
      line = $0
      while (match(line, q_re)) {
        quoted = substr(line, RSTART + 1, RLENGTH - 2)
        if (norm_chord(quoted) == target) {
          found = 1
          exit 0
        }
        line = substr(line, RSTART + RLENGTH)
      }
    }
    END { exit(found ? 0 : 1) }
  ' "$file"
}

bind_hyprland_shortcuts() {
  local dir tmp_base tmp_out
  dir="$(dirname -- "$BINDINGS_FILE")"
  mkdir -p "$dir"
  tmp_base="$dir/.bindings.lua.base.$$"
  tmp_out="$dir/.bindings.lua.out.$$"

  strip_managed_block "$BINDINGS_FILE" "$tmp_base"

  local add_panel=1
  local add_quick=1

  if has_binding_conflict "$tmp_base" "ALT+O+SUPER"; then
    echo "Warning: SUPER + ALT + O is already bound in $BINDINGS_FILE; skipping panel shortcut." >&2
    add_panel=0
  fi
  if has_binding_conflict "$tmp_base" "ALT+CTRL+O+SUPER"; then
    echo "Warning: SUPER + CTRL + ALT + O is already bound in $BINDINGS_FILE; skipping quick-toggle shortcut." >&2
    add_quick=0
  fi

  if (( ! add_panel && ! add_quick )); then
    rm -f "$tmp_base" "$tmp_out"
    return 0
  fi

  cp "$tmp_base" "$tmp_out"
  if [[ -s "$tmp_out" ]]; then
    printf '\n' >> "$tmp_out"
  fi
  {
    printf '%s\n' '-- operettui'
    if (( add_panel )); then
      printf '%s\n' 'o.bind("SUPER + ALT + O", "OperetTUI VPN", { panel = "io.github.nikitakurganovich.operettui" })'
    fi
    if (( add_quick )); then
      printf '%s\n' 'o.bind("SUPER + CTRL + ALT + O", "OperetTUI VPN quick toggle", { ipc = "io.github.nikitakurganovich.operettui.quickToggle" })'
    fi
    printf '%s\n' '-- end operettui'
  } >> "$tmp_out"

  if ! validate_lua_syntax "$tmp_out"; then
    rm -f "$tmp_base" "$tmp_out"
    echo "error: generated $BINDINGS_FILE failed Lua syntax check; leaving existing file untouched" >&2
    exit 1
  fi

  mv -f "$tmp_out" "$BINDINGS_FILE"
  rm -f "$tmp_base"
  echo "Bound OperetTUI shortcut(s) in $BINDINGS_FILE"
  reload_hyprland
}

unbind_hyprland_shortcuts() {
  if ! has_managed_block "$BINDINGS_FILE"; then
    echo "No managed OperetTUI shortcut block found in $BINDINGS_FILE"
    return 0
  fi
  local dir tmp_out
  dir="$(dirname -- "$BINDINGS_FILE")"
  tmp_out="$dir/.bindings.lua.out.$$"

  strip_managed_block "$BINDINGS_FILE" "$tmp_out"
  if ! validate_lua_syntax "$tmp_out"; then
    rm -f "$tmp_out"
    echo "error: updated $BINDINGS_FILE failed Lua syntax check; leaving existing file untouched" >&2
    exit 1
  fi

  mv -f "$tmp_out" "$BINDINGS_FILE"
  echo "Removed OperetTUI shortcut(s) from $BINDINGS_FILE"
  reload_hyprland
}

if (( BIND_SHORTCUT )); then
  bind_hyprland_shortcuts
elif (( UNBIND_SHORTCUT )); then
  unbind_hyprland_shortcuts
fi
