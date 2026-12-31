#!/usr/bin/env bash
set -euo pipefail

PLUGIN_ID="io.github.nikitakurganovich.operettui"
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/../.." && pwd)"
DEST_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/omarchy/plugins/$PLUGIN_ID"
BINDINGS_FILE="${XDG_CONFIG_HOME:-$HOME/.config}/hypr/bindings.lua"

SKIP_CARGO=0 SYSTEM_INSTALL=0 PREFIX="" ENABLE_PLUGIN=0 BAR_SECTION=""
UPGRADE_MODE=0 FORCE_BUILD=0 STAMP_COMMIT="" BIND_SHORTCUT=0 UNBIND_SHORTCUT=0

die() { echo "error: $*" >&2; exit 1; }

while (( $# > 0 )); do
  case "$1" in
    --system) SYSTEM_INSTALL=1; shift ;;
    --prefix) [[ $# -ge 2 ]] || die "missing value for --prefix"; PREFIX="$2"; shift 2 ;;
    --skip-cargo-install) SKIP_CARGO=1; shift ;;
    --enable) ENABLE_PLUGIN=1; shift ;;
    --section)
      [[ $# -ge 2 ]] || die "missing value for --section"
      case "$2" in left|centerBegin|center|centerEnd|tray|right) ;; *) die "invalid --section '$2'" ;; esac
      ENABLE_PLUGIN=1; BAR_SECTION="$2"; shift 2 ;;
    --upgrade|--update) UPGRADE_MODE=1; shift ;;
    --force) FORCE_BUILD=1; shift ;;
    --commit) [[ $# -ge 2 ]] || die "missing value for --commit"; STAMP_COMMIT="$2"; shift 2 ;;
    --bind-shortcut) BIND_SHORTCUT=1; shift ;;
    --unbind-shortcut) UNBIND_SHORTCUT=1; shift ;;
    -h|--help) echo "Usage: install.sh [--system|--prefix DIR] [--skip-cargo-install] [--enable] [--section SEC] [--bind-shortcut|--unbind-shortcut] [--upgrade] [--force]"; exit 0 ;;
    *) die "unknown option: $1" ;;
  esac
done

if (( SYSTEM_INSTALL )) && [[ -n "$PREFIX" ]]; then die "--system and --prefix cannot be used together"; fi
if (( BIND_SHORTCUT && UNBIND_SHORTCUT )); then die "--bind-shortcut and --unbind-shortcut cannot be used together"; fi

if (( !SKIP_CARGO )); then
  ARGS=()
  if (( SYSTEM_INSTALL )); then ARGS+=(--system); fi
  if [[ -n "$PREFIX" ]]; then ARGS+=(--prefix "$PREFIX"); fi
  if (( UPGRADE_MODE )); then ARGS+=(--upgrade); fi
  if (( FORCE_BUILD )); then ARGS+=(--force); fi
  "$REPO_ROOT/install.sh" "${ARGS[@]}" </dev/null
fi

DEST_PARENT="$(dirname -- "$DEST_DIR")"
mkdir -p "$DEST_PARENT"
STAGE_DIR="$DEST_PARENT/.operettui-stage.$$"
BACKUP_DIR="$DEST_PARENT/.operettui-backup.$$"
trap 'rm -rf "$STAGE_DIR"' EXIT

rm -rf "$STAGE_DIR" "$BACKUP_DIR"
mkdir -p "$STAGE_DIR/extensions/omarchy-shell"
chmod 0755 "$STAGE_DIR"
cp "$REPO_ROOT/manifest.json" "$STAGE_DIR/manifest.json"
cp -R "$SCRIPT_DIR/." "$STAGE_DIR/extensions/omarchy-shell/"
rm -rf "$STAGE_DIR/extensions/omarchy-shell/tests"
if [[ -n "$STAMP_COMMIT" ]]; then printf '%s\n' "$STAMP_COMMIT" > "$STAGE_DIR/.operettui-commit"; fi
if command -v omarchy >/dev/null 2>&1; then omarchy plugin validate "$STAGE_DIR" </dev/null; fi

WAS_INSTALLED=0
if [[ -e "$DEST_DIR" || -L "$DEST_DIR" ]]; then WAS_INSTALLED=1; mv "$DEST_DIR" "$BACKUP_DIR"; fi
if ! mv "$STAGE_DIR" "$DEST_DIR"; then
  if (( WAS_INSTALLED )) && [[ -e "$BACKUP_DIR" ]]; then mv "$BACKUP_DIR" "$DEST_DIR" || true; fi
  die "failed to install plugin into $DEST_DIR"
fi
rm -rf "$BACKUP_DIR"
if (( WAS_INSTALLED )); then echo "Upgraded plugin at $DEST_DIR"; else echo "Installed plugin to $DEST_DIR"; fi

if command -v omarchy-shell >/dev/null 2>&1; then
  if (( WAS_INSTALLED )); then omarchy-shell shell reloadPlugins </dev/null >/dev/null || true; fi
  omarchy-shell shell rescanPlugins </dev/null >/dev/null || true
fi

if (( ENABLE_PLUGIN )) && command -v omarchy >/dev/null 2>&1; then
  if command -v jq >/dev/null 2>&1; then
    for _ in {1..40}; do
      omarchy plugin list --json </dev/null 2>/dev/null | jq -e --arg id "$PLUGIN_ID" 'any(.[]; .id == $id)' >/dev/null 2>&1 && break
      sleep 0.05
    done
  fi
  if [[ -n "$BAR_SECTION" ]]; then omarchy plugin enable "$PLUGIN_ID" --section "$BAR_SECTION" </dev/null
  else omarchy plugin enable "$PLUGIN_ID" </dev/null
  fi
fi

reload_hyprland() {
  command -v hyprctl >/dev/null 2>&1 || return 0
  [[ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" || "${OPERETTUI_FORCE_HYPRCTL_RELOAD:-0}" == "1" ]] || return 0
  hyprctl reload </dev/null >/dev/null 2>&1 || true
}

validate_lua() { ! command -v luac >/dev/null 2>&1 || luac -p "$1" </dev/null; }

strip_managed_block() {
  [[ -f "$1" ]] || { : > "$2" || return 1; return 3; }
  awk '
    /^[[:space:]]*--[[:space:]]*operettui[[:space:]]*$/ { if (in_b) invalid = 1; in_b = 1; found = 1; next }
    /^[[:space:]]*--[[:space:]]*end operettui[[:space:]]*$/ { if (!in_b) invalid = 1; in_b = 0; next }
    !in_b { lines[++n] = $0 }
    END {
      if (invalid || in_b) exit 1
      while (n > 0 && lines[n] ~ /^[[:space:]]*$/) n--
      for (i = 1; i <= n; i++) print lines[i]
      if (!found) exit 3
    }
  ' "$1" > "$2"
}

has_binding_conflict() {
  [[ -f "$1" ]] || return 1
  awk -v target="$2" -v sq="'" '
    function norm(raw,    p, n, i, j, t, o) {
      gsub(/[[:space:]]+/, "", raw); raw = toupper(raw); if (raw == "") return ""
      n = split(raw, p, "+")
      for (i = 1; i <= n; i++) for (j = i + 1; j <= n; j++) if (p[i] > p[j]) { t = p[i]; p[i] = p[j]; p[j] = t }
      o = p[1]; for (i = 2; i <= n; i++) o = o "+" p[i]; return o
    }
    BEGIN { q = "\"[^\"]*\"|" sq "[^" sq "]*" sq; found = 0 }
    /^[[:space:]]*--/ { next }
    /\.bind(_hold)?[[:space:]]*\(/ || /bind[[:space:]]*\(/ {
      line = $0
      while (match(line, q)) {
        if (norm(substr(line, RSTART + 1, RLENGTH - 2)) == target) { found = 1; exit 0 }
        line = substr(line, RSTART + RLENGTH)
      }
    }
    END { exit(found ? 0 : 1) }
  ' "$1"
}

if (( BIND_SHORTCUT )); then
  dir="$(dirname -- "$BINDINGS_FILE")"; mkdir -p "$dir"
  tmp_base="$dir/.bindings.lua.base.$$"; tmp_out="$dir/.bindings.lua.out.$$"
  strip_status=0
  strip_managed_block "$BINDINGS_FILE" "$tmp_base" || strip_status=$?
  if (( strip_status != 0 && strip_status != 3 )); then
    rm -f "$tmp_base" "$tmp_out"
    die "malformed OperetTUI shortcut markers or failed to read $BINDINGS_FILE; fix them before binding or unbinding"
  fi
  add_panel=1 add_quick=1
  if has_binding_conflict "$tmp_base" "ALT+O+SUPER"; then
    echo "Warning: SUPER + ALT + O is already bound in $BINDINGS_FILE; skipping panel shortcut." >&2; add_panel=0
  fi
  if has_binding_conflict "$tmp_base" "ALT+CTRL+O+SUPER"; then
    echo "Warning: SUPER + CTRL + ALT + O is already bound in $BINDINGS_FILE; skipping quick-toggle shortcut." >&2; add_quick=0
  fi
  if (( add_panel || add_quick )); then
    cp "$tmp_base" "$tmp_out"
    if [[ -s "$tmp_out" ]]; then printf '\n' >> "$tmp_out"; fi
    {
      echo '-- operettui'
      if (( add_panel )); then echo 'o.bind("SUPER + ALT + O", "OperetTUI VPN", { panel = "io.github.nikitakurganovich.operettui" })'; fi
      if (( add_quick )); then echo 'o.bind("SUPER + CTRL + ALT + O", "OperetTUI VPN quick toggle", { ipc = "io.github.nikitakurganovich.operettui.quickToggle" })'; fi
      echo '-- end operettui'
    } >> "$tmp_out"
    validate_lua "$tmp_out" || { rm -f "$tmp_base" "$tmp_out"; die "generated $BINDINGS_FILE failed Lua syntax check"; }
    mv -f "$tmp_out" "$BINDINGS_FILE"
    echo "Bound OperetTUI shortcut(s) in $BINDINGS_FILE"
    reload_hyprland
  fi
  rm -f "$tmp_base" "$tmp_out"
elif (( UNBIND_SHORTCUT )); then
  if [[ ! -f "$BINDINGS_FILE" ]]; then
    echo "No managed OperetTUI shortcut block found in $BINDINGS_FILE"
  else
    tmp_out="$(dirname -- "$BINDINGS_FILE")/.bindings.lua.out.$$"
    strip_status=0
    strip_managed_block "$BINDINGS_FILE" "$tmp_out" || strip_status=$?
    if (( strip_status == 3 )); then
      rm -f "$tmp_out"
      echo "No managed OperetTUI shortcut block found in $BINDINGS_FILE"
    elif (( strip_status != 0 )); then
      rm -f "$tmp_out"
      die "malformed OperetTUI shortcut markers or failed to read $BINDINGS_FILE; fix them before binding or unbinding"
    else
      validate_lua "$tmp_out" || { rm -f "$tmp_out"; die "updated $BINDINGS_FILE failed Lua syntax check"; }
      mv -f "$tmp_out" "$BINDINGS_FILE"
      echo "Removed OperetTUI shortcut(s) from $BINDINGS_FILE"
      reload_hyprland
    fi
  fi
fi
