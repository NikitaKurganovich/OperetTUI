#!/usr/bin/env bash
set -euo pipefail

PLUGIN_ID="io.github.nikitakurganovich.operettui"
PLUGIN_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/omarchy/plugins/$PLUGIN_ID"
REPO="${OPERETTUI_REPO:-NikitaKurganovich/OperetTUI}"
REF="${OPERETTUI_REF:-main}"
PREFIX="${HOME}/.local"
SYSTEM_INSTALL=0 PREFIX_EXPLICIT=0 REPO_EXPLICIT=0 REF_EXPLICIT=0
WITH_OMARCHY=0 WITH_OMARCHY_EXPLICIT=0 ENABLE_PLUGIN=0 BAR_SECTION=""
UPGRADE_MODE=0 CHECK_MODE=0 FORCE_BUILD=0 BIND_SHORTCUT=0 UNBIND_SHORTCUT=0

die() { echo "error: $*" >&2; exit 1; }

usage() {
  cat <<'USAGE'
Install, check, or upgrade OperetTUI (and optionally the Omarchy Shell bar plugin).
Usage: install.sh [--system|--prefix DIR] [--repo OWNER/NAME] [--ref REF]
                  [--with-omarchy] [--enable] [--section SECTION]
                  [--bind-shortcut|--unbind-shortcut] [--upgrade|--check] [--force]
USAGE
}

while (( $# > 0 )); do
  case "$1" in
    --system) SYSTEM_INSTALL=1; shift ;;
    --prefix) [[ $# -ge 2 ]] || die "missing value for --prefix"; PREFIX="$2"; PREFIX_EXPLICIT=1; shift 2 ;;
    --repo) [[ $# -ge 2 ]] || die "missing value for --repo"; REPO="$2"; REPO_EXPLICIT=1; shift 2 ;;
    --ref) [[ $# -ge 2 ]] || die "missing value for --ref"; REF="$2"; REF_EXPLICIT=1; shift 2 ;;
    --with-omarchy) WITH_OMARCHY=1; WITH_OMARCHY_EXPLICIT=1; shift ;;
    --enable) WITH_OMARCHY=1; WITH_OMARCHY_EXPLICIT=1; ENABLE_PLUGIN=1; shift ;;
    --section)
      [[ $# -ge 2 ]] || die "missing value for --section"
      case "$2" in left|centerBegin|center|centerEnd|tray|right) ;; *) die "invalid --section '$2'" ;; esac
      WITH_OMARCHY=1; WITH_OMARCHY_EXPLICIT=1; ENABLE_PLUGIN=1; BAR_SECTION="$2"; shift 2 ;;
    --upgrade|--update) UPGRADE_MODE=1; shift ;;
    --check|--check-update) CHECK_MODE=1; shift ;;
    --force) FORCE_BUILD=1; shift ;;
    --bind-shortcut) BIND_SHORTCUT=1; WITH_OMARCHY=1; WITH_OMARCHY_EXPLICIT=1; shift ;;
    --unbind-shortcut) UNBIND_SHORTCUT=1; WITH_OMARCHY=1; WITH_OMARCHY_EXPLICIT=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown option: $1" ;;
  esac
done

if (( SYSTEM_INSTALL && PREFIX_EXPLICIT )); then die "--system and --prefix cannot be used together"; fi
if (( UPGRADE_MODE && CHECK_MODE )); then die "--upgrade and --check cannot be used together"; fi
if (( BIND_SHORTCUT && UNBIND_SHORTCUT )); then die "--bind-shortcut and --unbind-shortcut cannot be used together"; fi
if (( SYSTEM_INSTALL )); then PREFIX="/usr/local"; fi
[[ -n "$PREFIX" ]] || die "--prefix cannot be empty"

find_existing() {
  local p
  p="$(command -v operettui 2>/dev/null || true)"
  [[ -n "$p" && -x "$p" ]] && { printf '%s\n' "$p"; return 0; }
  for p in /usr/local/bin/operettui "$HOME/.local/bin/operettui" "$HOME/.cargo/bin/operettui"; do
    [[ -x "$p" ]] && { printf '%s\n' "$p"; return 0; }
  done
  return 1
}

BIN_DIR="${PREFIX%/}/bin"
EXISTING_BIN=""
if (( (UPGRADE_MODE || CHECK_MODE) && !SYSTEM_INSTALL && !PREFIX_EXPLICIT )); then
  if EXISTING_BIN="$(find_existing || true)" && [[ -n "$EXISTING_BIN" ]]; then
    BIN_DIR="$(dirname -- "$EXISTING_BIN")"
    if [[ "$BIN_DIR" == "/usr/local/bin" ]]; then SYSTEM_INSTALL=1; PREFIX="/usr/local"; fi
  fi
elif [[ -x "$BIN_DIR/operettui" ]]; then
  EXISTING_BIN="$BIN_DIR/operettui"
fi
if (( UPGRADE_MODE && !WITH_OMARCHY_EXPLICIT )) && [[ -d "$PLUGIN_DIR" ]]; then WITH_OMARCHY=1; fi

INSTALLED_VER="" INSTALLED_SHA="" INSTALLED_CLEAN="" INSTALLED_DIRTY=0
read_installed() {
  INSTALLED_VER="" INSTALLED_SHA="" INSTALLED_CLEAN="" INSTALLED_DIRTY=0
  [[ -x "${1:-}" ]] || return 0
  local out="$("$1" --version </dev/null 2>/dev/null || true)"
  if [[ "$out" =~ ^operettui[[:space:]]+([^[:space:]]+)[[:space:]]+\(([0-9a-fA-F]{7,40})(-dirty)?\) ]]; then
    INSTALLED_VER="${BASH_REMATCH[1]}"
    INSTALLED_SHA="${BASH_REMATCH[2],,}"
    if [[ -n "${BASH_REMATCH[3]:-}" ]]; then INSTALLED_DIRTY=1; else INSTALLED_CLEAN="$INSTALLED_SHA"; fi
  elif [[ "$out" =~ ^operettui[[:space:]]+([^[:space:]]+) ]]; then
    INSTALLED_VER="${BASH_REMATCH[1]}"
  fi
}

commits_match() {
  local a="${1,,}" b="${2,,}"
  (( ${#a} >= 7 && ${#b} >= 7 )) && [[ "$b" == "$a"* || "$a" == "$b"* ]]
}

ensure_cargo() {
  if ! command -v cargo >/dev/null 2>&1 && [[ -x "$HOME/.cargo/bin/cargo" ]]; then export PATH="$HOME/.cargo/bin:$PATH"; fi
  command -v cargo >/dev/null 2>&1 || die "Rust toolchain (cargo) is required. Install via https://rustup.rs/"
}

resolve_repo() {
  local r="$1"
  [[ -n "$r" && "$r" != -* && ! "$r" =~ [[:cntrl:][:space:]] ]] || die "invalid --repo value '$r'"
  if [[ "$r" =~ ^(https?|file)://.+ ]] || [[ -d "$r" ]]; then printf '%s\n' "$r"
  elif [[ "$r" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]]; then printf 'https://github.com/%s.git\n' "$r"
  else die "invalid --repo value '$r'"
  fi
}

resolve_remote_sha() {
  local url="$1" ref="$2" out peeled="" tag="" head="" line sha name
  out="$(GIT_TERMINAL_PROMPT=0 git ls-remote "$url" "refs/heads/$ref" "refs/tags/$ref" "refs/tags/${ref}^{}" </dev/null 2>/dev/null)" || die "failed to query remote '$url'"
  while IFS= read -r line; do
    [[ -n "$line" ]] || continue
    sha="${line%%$'\t'*}"; sha="${sha,,}"; name="${line#*$'\t'}"
    [[ "$sha" =~ ^[0-9a-f]{7,40}$ ]] || continue
    case "$name" in
      "refs/tags/${ref}^{}") peeled="$sha" ;;
      "refs/tags/${ref}") tag="$sha" ;;
      "refs/heads/${ref}") head="$sha" ;;
    esac
  done <<<"$out"
  for sha in "$peeled" "$tag" "$head"; do [[ -n "$sha" ]] && { printf '%s\n' "$sha"; return 0; }; done
  [[ "$ref" =~ ^[0-9a-fA-F]{7,40}$ ]] && { printf '%s\n' "${ref,,}"; return 0; }
  die "git ref '$ref' not found in $url"
}

read_installed "$EXISTING_BIN"
SRC_DIR="" TMP_DIR="" IS_LOCAL=0 BUILT_COMMIT=""
trap '[[ -n "$TMP_DIR" ]] && rm -rf "$TMP_DIR"' EXIT

if (( !REPO_EXPLICIT && !REF_EXPLICIT )) && [[ -n "${BASH_SOURCE[0]:-}" && -f "${BASH_SOURCE[0]}" ]]; then
  CAND="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
  if [[ -f "$CAND/Cargo.toml" ]]; then SRC_DIR="$CAND"; IS_LOCAL=1; fi
fi

if (( IS_LOCAL )); then
  LOCAL_SHA="$(git -C "$SRC_DIR" rev-parse HEAD </dev/null 2>/dev/null || true)"
  LOCAL_DIRTY=0
  if [[ -n "$(git -C "$SRC_DIR" status --porcelain --untracked-files=no </dev/null 2>/dev/null || true)" ]]; then LOCAL_DIRTY=1; fi
  if (( CHECK_MODE )); then
    echo "Installed: ${EXISTING_BIN:-none}${EXISTING_BIN:+ (${INSTALLED_VER:-unknown} / ${INSTALLED_SHA:-unknown}$( (( INSTALLED_DIRTY )) && printf '%s' '-dirty' ))}"
    echo "Source:    $SRC_DIR${LOCAL_SHA:+ (${LOCAL_SHA:0:12}$( (( LOCAL_DIRTY )) && printf '%s' '-dirty' ))}"
    if [[ -z "$EXISTING_BIN" ]]; then echo "Status:    Not installed"
    elif (( !LOCAL_DIRTY )) && [[ -n "$LOCAL_SHA" && -n "$INSTALLED_CLEAN" ]] && commits_match "$INSTALLED_CLEAN" "$LOCAL_SHA"; then echo "Status:    Up to date"
    else echo "Status:    Update available"; echo "Upgrade:   $SRC_DIR/install.sh --upgrade"
    fi
    exit 0
  fi
  if (( !LOCAL_DIRTY )) && [[ -n "$LOCAL_SHA" ]]; then BUILT_COMMIT="$LOCAL_SHA"; fi
else
  command -v git >/dev/null 2>&1 || die "git is required for remote installation"
  [[ -n "$REF" && "$REF" != -* && ! "$REF" =~ [[:cntrl:][:space:]] ]] || die "invalid --ref value '$REF'"
  CLONE_URL="$(resolve_repo "$REPO")"
  REMOTE_SHA="$(resolve_remote_sha "$CLONE_URL" "$REF")"

  BIN_OK=0 PLUGIN_OK=0
  if [[ -n "$EXISTING_BIN" && -n "$INSTALLED_CLEAN" ]] && commits_match "$INSTALLED_CLEAN" "$REMOTE_SHA"; then BIN_OK=1; fi
  if (( WITH_OMARCHY )) && [[ -f "$PLUGIN_DIR/.operettui-commit" ]]; then
    STAMP="$(tr -d '[:space:]' < "$PLUGIN_DIR/.operettui-commit" 2>/dev/null || true)"
    if [[ -n "$STAMP" ]] && commits_match "$STAMP" "$REMOTE_SHA"; then PLUGIN_OK=1; fi
  fi

  if (( CHECK_MODE )); then
    echo "Installed: ${EXISTING_BIN:-none}${EXISTING_BIN:+ (${INSTALLED_VER:-unknown} / ${INSTALLED_SHA:-unknown}$( (( INSTALLED_DIRTY )) && printf '%s' '-dirty' ))}"
    echo "Remote:    ${REPO}@${REF} (${REMOTE_SHA:0:12})"
    if (( BIN_OK && (!WITH_OMARCHY || PLUGIN_OK) )); then echo "Status:    Up to date"
    else echo "Status:    Update available"; echo "Upgrade:   install.sh --upgrade --repo $REPO --ref $REF"
    fi
    exit 0
  fi
  if (( !FORCE_BUILD && BIN_OK && (!WITH_OMARCHY || PLUGIN_OK) && !BIND_SHORTCUT && !UNBIND_SHORTCUT )); then
    echo "operettui is already up to date (${REMOTE_SHA:0:12})."
    exit 0
  fi

  ensure_cargo
  TMP_DIR="$(mktemp -d)"
  SRC_DIR="$TMP_DIR/operettui"
  echo "Cloning $CLONE_URL (ref: $REF)..."
  if ! GIT_TERMINAL_PROMPT=0 git clone --depth 1 --branch "$REF" "$CLONE_URL" "$SRC_DIR" </dev/null 2>/dev/null; then
    [[ "$REF" =~ ^[0-9a-fA-F]{7,40}$ ]] || die "failed to clone $CLONE_URL (ref: $REF)"
    rm -rf "$SRC_DIR"; mkdir -p "$SRC_DIR"
    git init -q "$SRC_DIR" </dev/null
    git -C "$SRC_DIR" remote add origin "$CLONE_URL" </dev/null
    GIT_TERMINAL_PROMPT=0 git -C "$SRC_DIR" fetch --depth 1 origin "$REF" </dev/null
    git -C "$SRC_DIR" checkout -q --detach FETCH_HEAD </dev/null
  fi
  BUILT_COMMIT="$(git -C "$SRC_DIR" rev-parse HEAD </dev/null 2>/dev/null || printf '%s' "$REMOTE_SHA")"
  export OPERETTUI_GIT_SHA="$BUILT_COMMIT"
fi

ensure_cargo
echo "Building operettui (release)..."
cargo build --release --locked --manifest-path "$SRC_DIR/Cargo.toml" </dev/null
BUILT_BIN="$SRC_DIR/target/release/operettui"
[[ -x "$BUILT_BIN" ]] || die "expected built binary at $BUILT_BIN"

install_binary() {
  local src="$1" dir="$2" tmp="$2/.operettui.tmp.$$" dst="$2/operettui"
  if mkdir -p "$dir" 2>/dev/null && [[ -w "$dir" ]]; then
    install -m 0755 "$src" "$tmp" && mv -f "$tmp" "$dst" || { rm -f "$tmp"; return 1; }
    return 0
  fi
  command -v sudo >/dev/null 2>&1 || die "cannot write to $dir and sudo is unavailable"
  if [[ -r /dev/tty ]]; then
    sudo mkdir -p "$dir" </dev/tty && sudo install -m 0755 "$src" "$tmp" </dev/tty && sudo mv -f "$tmp" "$dst" </dev/tty && return 0
  elif sudo -n mkdir -p "$dir" 2>/dev/null && sudo -n install -m 0755 "$src" "$tmp" 2>/dev/null && sudo -n mv -f "$tmp" "$dst" 2>/dev/null; then
    return 0
  fi
  sudo -n rm -f "$tmp" 2>/dev/null || true
  die "cannot write to $dir without interactive sudo TTY"
}

WAS_INSTALLED=0
if [[ -e "$BIN_DIR/operettui" || -L "$BIN_DIR/operettui" ]]; then WAS_INSTALLED=1; fi
OLD_LABEL="${INSTALLED_SHA:-${INSTALLED_VER:-unknown}}"
if (( INSTALLED_DIRTY )) && [[ -n "$INSTALLED_SHA" ]]; then OLD_LABEL="${OLD_LABEL}-dirty"; fi
install_binary "$BUILT_BIN" "$BIN_DIR"
read_installed "$BIN_DIR/operettui"
NEW_LABEL="${INSTALLED_SHA:-${INSTALLED_VER:-installed}}"
if (( INSTALLED_DIRTY )); then NEW_LABEL="${NEW_LABEL}-dirty"; fi

if (( WAS_INSTALLED )); then echo "Upgraded operettui at $BIN_DIR/operettui ($OLD_LABEL -> $NEW_LABEL)"
else echo "Installed operettui to $BIN_DIR/operettui ($NEW_LABEL)"
fi

if (( WITH_OMARCHY )); then
  OMARCHY_ARGS=(--skip-cargo-install)
  if (( UPGRADE_MODE )); then OMARCHY_ARGS+=(--upgrade); fi
  if (( FORCE_BUILD )); then OMARCHY_ARGS+=(--force); fi
  if (( ENABLE_PLUGIN )); then OMARCHY_ARGS+=(--enable); fi
  if [[ -n "$BAR_SECTION" ]]; then OMARCHY_ARGS+=(--section "$BAR_SECTION"); fi
  if [[ -n "$BUILT_COMMIT" ]]; then OMARCHY_ARGS+=(--commit "$BUILT_COMMIT"); fi
  if (( BIND_SHORTCUT )); then OMARCHY_ARGS+=(--bind-shortcut); fi
  if (( UNBIND_SHORTCUT )); then OMARCHY_ARGS+=(--unbind-shortcut); fi
  "$SRC_DIR/extensions/omarchy-shell/install.sh" "${OMARCHY_ARGS[@]}" </dev/null
elif [[ -d "$PLUGIN_DIR" ]]; then
  echo "Note: Omarchy plugin exists at $PLUGIN_DIR. Re-run with --with-omarchy (or --upgrade) to keep it updated."
fi
