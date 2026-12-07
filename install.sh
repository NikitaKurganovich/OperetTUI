#!/usr/bin/env bash
set -euo pipefail

PLUGIN_ID="io.github.nikitakurganovich.operettui"
PLUGIN_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/omarchy/plugins/$PLUGIN_ID"

REPO="${OPERETTUI_REPO:-NikitaKurganovich/OperetTUI}"
REF="${OPERETTUI_REF:-main}"
SYSTEM_INSTALL=0
PREFIX="${HOME}/.local"
PREFIX_EXPLICIT=0
REPO_EXPLICIT=0
REF_EXPLICIT=0
WITH_OMARCHY=0
WITH_OMARCHY_EXPLICIT=0
ENABLE_PLUGIN=0
BAR_SECTION=""
UPGRADE_MODE=0
CHECK_MODE=0
FORCE_BUILD=0
BIND_SHORTCUT=0
UNBIND_SHORTCUT=0

usage() {
  cat <<'USAGE'
Install, check, or upgrade the OperetTUI binary (and optionally the Omarchy Shell bar plugin).

Remote usage:
  curl -fsSL https://raw.githubusercontent.com/NikitaKurganovich/OperetTUI/main/install.sh | bash
  curl -fsSL https://raw.githubusercontent.com/NikitaKurganovich/OperetTUI/main/install.sh | bash -s -- --system
  curl -fsSL https://raw.githubusercontent.com/NikitaKurganovich/OperetTUI/main/install.sh | bash -s -- --upgrade
  curl -fsSL https://raw.githubusercontent.com/NikitaKurganovich/OperetTUI/main/install.sh | bash -s -- --check

Local usage:
  ./install.sh [OPTIONS]

Options:
  --system              Install operettui system-wide into /usr/local/bin (uses sudo if needed)
  --prefix <DIR>        Install operettui binary into <DIR>/bin (default: ~/.local)
  --repo <OWNER/NAME>   GitHub repository or URL when installing remotely (default: NikitaKurganovich/OperetTUI)
  --ref <GIT_REF>       Branch, tag, or commit SHA to install/check remotely (default: main)
  --with-omarchy        Install or upgrade the Omarchy Shell bar plugin into ~/.config/omarchy/plugins/
  --enable              Enable the Omarchy plugin after installation (implies --with-omarchy)
  --section <SECTION>   Bar section (left|centerBegin|center|centerEnd|tray|right; implies --with-omarchy --enable)
  --bind-shortcut       Add SUPER+ALT+O and SUPER+CTRL+ALT+O shortcuts to Hyprland bindings.lua (implies --with-omarchy)
  --unbind-shortcut     Remove the managed OperetTUI shortcuts from Hyprland bindings.lua (implies --with-omarchy)
  --upgrade, --update   Upgrade existing binary (auto-detects install dir and installed Omarchy plugin)
  --check, --check-update
                        Check installed version/commit against target ref without modifying files
  --force               Rebuild and reinstall even if already on the target commit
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
      [[ $# -ge 2 ]] || { echo "error: missing value for --prefix" >&2; exit 1; }
      PREFIX="$2"
      PREFIX_EXPLICIT=1
      shift 2
      ;;
    --repo)
      [[ $# -ge 2 ]] || { echo "error: missing value for --repo" >&2; exit 1; }
      REPO="$2"
      REPO_EXPLICIT=1
      shift 2
      ;;
    --ref)
      [[ $# -ge 2 ]] || { echo "error: missing value for --ref" >&2; exit 1; }
      REF="$2"
      REF_EXPLICIT=1
      shift 2
      ;;
    --with-omarchy)
      WITH_OMARCHY=1
      WITH_OMARCHY_EXPLICIT=1
      shift
      ;;
    --enable)
      WITH_OMARCHY=1
      WITH_OMARCHY_EXPLICIT=1
      ENABLE_PLUGIN=1
      shift
      ;;
    --section)
      [[ $# -ge 2 ]] || { echo "error: missing value for --section" >&2; exit 1; }
      validate_section "$2"
      WITH_OMARCHY=1
      WITH_OMARCHY_EXPLICIT=1
      ENABLE_PLUGIN=1
      BAR_SECTION="$2"
      shift 2
      ;;
    --upgrade|--update)
      UPGRADE_MODE=1
      shift
      ;;
    --check|--check-update)
      CHECK_MODE=1
      shift
      ;;
    --force)
      FORCE_BUILD=1
      shift
      ;;
    --bind-shortcut)
      BIND_SHORTCUT=1
      WITH_OMARCHY=1
      WITH_OMARCHY_EXPLICIT=1
      shift
      ;;
    --unbind-shortcut)
      UNBIND_SHORTCUT=1
      WITH_OMARCHY=1
      WITH_OMARCHY_EXPLICIT=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option: $1" >&2
      usage >&2
      exit 1
      ;;
  esac
done

if (( SYSTEM_INSTALL && PREFIX_EXPLICIT )); then
  echo "error: --system and --prefix cannot be used together" >&2
  exit 1
fi

if (( UPGRADE_MODE && CHECK_MODE )); then
  echo "error: --upgrade and --check cannot be used together" >&2
  exit 1
fi

if (( BIND_SHORTCUT && UNBIND_SHORTCUT )); then
  echo "error: --bind-shortcut and --unbind-shortcut cannot be used together" >&2
  exit 1
fi

if (( SYSTEM_INSTALL )); then
  PREFIX="/usr/local"
fi

if [[ -z "$PREFIX" ]]; then
  echo "error: --prefix cannot be empty" >&2
  exit 1
fi

find_existing_operettui() {
  local found=""
  if found="$(command -v operettui 2>/dev/null || true)" && [[ -n "$found" && -x "$found" ]]; then
    printf '%s\n' "$found"
    return 0
  fi
  local candidate
  for candidate in "/usr/local/bin/operettui" "${HOME}/.local/bin/operettui" "${HOME}/.cargo/bin/operettui"; do
    if [[ -x "$candidate" ]]; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done
  return 1
}

BIN_DIR="${PREFIX%/}/bin"
EXISTING_BIN=""

if (( UPGRADE_MODE && ! SYSTEM_INSTALL && ! PREFIX_EXPLICIT )); then
  if EXISTING_BIN="$(find_existing_operettui)"; then
    BIN_DIR="$(dirname -- "$EXISTING_BIN")"
    if [[ "$BIN_DIR" == "/usr/local/bin" ]]; then
      SYSTEM_INSTALL=1
      PREFIX="/usr/local"
    elif [[ "$(basename -- "$BIN_DIR")" == "bin" ]]; then
      PREFIX="$(dirname -- "$BIN_DIR")"
    fi
  fi
fi

if (( UPGRADE_MODE && ! WITH_OMARCHY_EXPLICIT )) && [[ -d "$PLUGIN_DIR" ]]; then
  WITH_OMARCHY=1
fi

if (( CHECK_MODE )) && (( ! SYSTEM_INSTALL && ! PREFIX_EXPLICIT )); then
  EXISTING_BIN="$(find_existing_operettui || true)"
  if [[ -n "$EXISTING_BIN" ]]; then
    BIN_DIR="$(dirname -- "$EXISTING_BIN")"
  fi
elif [[ -x "$BIN_DIR/operettui" ]]; then
  EXISTING_BIN="$BIN_DIR/operettui"
fi

INSTALLED_VERSION=""
INSTALLED_RAW_SHA=""
INSTALLED_CLEAN_SHA=""
INSTALLED_DIRTY=0

read_installed_info() {
  local bin_path="$1"
  INSTALLED_VERSION=""
  INSTALLED_RAW_SHA=""
  INSTALLED_CLEAN_SHA=""
  INSTALLED_DIRTY=0
  [[ -x "$bin_path" ]] || return 0

  local ver_out=""
  ver_out="$("$bin_path" --version </dev/null 2>/dev/null || true)"
  if [[ "$ver_out" =~ ^operettui[[:space:]]+([^[:space:]]+)[[:space:]]+\(([0-9a-fA-F]{7,40})(-dirty)?\) ]]; then
    INSTALLED_VERSION="${BASH_REMATCH[1]}"
    INSTALLED_RAW_SHA="$(printf '%s' "${BASH_REMATCH[2]}" | tr '[:upper:]' '[:lower:]')"
    if [[ -n "${BASH_REMATCH[3]:-}" ]]; then
      INSTALLED_DIRTY=1
    else
      INSTALLED_CLEAN_SHA="$INSTALLED_RAW_SHA"
    fi
  elif [[ "$ver_out" =~ ^operettui[[:space:]]+([^[:space:]]+) ]]; then
    INSTALLED_VERSION="${BASH_REMATCH[1]}"
  fi
}

commits_match() {
  local a
  local b
  a="$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')"
  b="$(printf '%s' "$2" | tr '[:upper:]' '[:lower:]')"
  if (( ${#a} < 7 || ${#b} < 7 )); then
    return 1
  fi
  [[ "$b" == "$a"* || "$a" == "$b"* ]]
}

ensure_cargo() {
  if ! command -v cargo >/dev/null 2>&1 && [[ -x "${HOME}/.cargo/bin/cargo" ]]; then
    PATH="${HOME}/.cargo/bin:${PATH}"
    export PATH
  fi
  if ! command -v cargo >/dev/null 2>&1; then
    echo "error: Rust toolchain (cargo) is required to build OperetTUI. Install via https://rustup.rs/ and retry." >&2
    exit 1
  fi
}

resolve_repo_url() {
  local raw="$1"
  if [[ -z "$raw" || "$raw" == -* || "$raw" =~ [[:cntrl:][:space:]] ]]; then
    echo "error: invalid --repo value '$raw'" >&2
    exit 1
  fi
  if [[ "$raw" =~ ^(https?|file)://.+ ]]; then
    printf '%s\n' "$raw"
  elif [[ "$raw" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]]; then
    printf 'https://github.com/%s.git\n' "$raw"
  elif [[ -d "$raw" ]]; then
    printf '%s\n' "$raw"
  else
    echo "error: invalid --repo value '$raw' (expected OWNER/NAME, https://, file:// URL, or local directory)" >&2
    exit 1
  fi
}

resolve_remote_sha() {
  local url="$1"
  local ref="$2"
  local ls_out=""
  if ! ls_out="$(GIT_TERMINAL_PROMPT=0 git ls-remote "$url" "refs/heads/$ref" "refs/tags/$ref" "refs/tags/${ref}^{}" </dev/null 2>/dev/null)"; then
    echo "error: failed to query remote repository '$url'" >&2
    exit 1
  fi

  local peeled=""
  local tag=""
  local head=""
  local line sha refname
  while IFS= read -r line; do
    [[ -n "$line" ]] || continue
    sha="${line%%$'\t'*}"
    refname="${line#*$'\t'}"
    sha="$(printf '%s' "$sha" | tr '[:upper:]' '[:lower:]')"
    [[ "$sha" =~ ^[0-9a-f]{7,40}$ ]] || continue
    case "$refname" in
      "refs/tags/${ref}^{}") peeled="$sha" ;;
      "refs/tags/${ref}") tag="$sha" ;;
      "refs/heads/${ref}") head="$sha" ;;
    esac
  done <<<"$ls_out"

  if [[ -n "$peeled" ]]; then
    printf '%s\n' "$peeled"
    return 0
  fi
  if [[ -n "$tag" ]]; then
    printf '%s\n' "$tag"
    return 0
  fi
  if [[ -n "$head" ]]; then
    printf '%s\n' "$head"
    return 0
  fi
  if [[ "$ref" =~ ^[0-9a-fA-F]{7,40}$ ]]; then
    printf '%s\n' "$(printf '%s' "$ref" | tr '[:upper:]' '[:lower:]')"
    return 0
  fi

  echo "error: git ref '$ref' not found in $url" >&2
  return 1
}

resolve_real_path() {
  local target="$1"
  if command -v realpath >/dev/null 2>&1; then
    realpath "$target" 2>/dev/null || printf '%s\n' "$target"
    return 0
  fi
  local dir base
  dir="$(dirname -- "$target")"
  base="$(basename -- "$target")"
  if [[ -d "$dir" ]]; then
    printf '%s/%s\n' "$(cd -- "$dir" && pwd -P)" "$base"
  else
    printf '%s\n' "$target"
  fi
}

if [[ -n "$EXISTING_BIN" ]]; then
  read_installed_info "$EXISTING_BIN"
fi

SRC_DIR=""
TMP_DIR=""
IS_LOCAL_SOURCE=0

cleanup() {
  if [[ -n "$TMP_DIR" && -d "$TMP_DIR" ]]; then
    rm -rf "$TMP_DIR"
  fi
}
trap cleanup EXIT

if (( ! REPO_EXPLICIT && ! REF_EXPLICIT )) && [[ -n "${BASH_SOURCE[0]:-}" ]] && [[ -f "${BASH_SOURCE[0]}" ]]; then
  CANDIDATE_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
  if [[ -f "$CANDIDATE_DIR/Cargo.toml" ]]; then
    SRC_DIR="$CANDIDATE_DIR"
    IS_LOCAL_SOURCE=1
  fi
fi

REMOTE_SHA=""
CLONE_URL=""
REF_IS_RAW_SHA=0
BUILT_COMMIT=""

if (( IS_LOCAL_SOURCE )); then
  LOCAL_SHA=""
  LOCAL_DIRTY=0
  if command -v git >/dev/null 2>&1 && git -C "$SRC_DIR" rev-parse --is-inside-work-tree </dev/null >/dev/null 2>&1; then
    LOCAL_SHA="$(git -C "$SRC_DIR" rev-parse HEAD </dev/null 2>/dev/null || true)"
    if [[ -n "$(git -C "$SRC_DIR" status --porcelain --untracked-files=no </dev/null 2>/dev/null || true)" ]]; then
      LOCAL_DIRTY=1
    fi
  fi

  if (( CHECK_MODE )); then
    if [[ -z "$EXISTING_BIN" ]]; then
      echo "Installed: none"
      if [[ -n "$LOCAL_SHA" ]]; then
        echo "Source:    $SRC_DIR (${LOCAL_SHA:0:12}$( (( LOCAL_DIRTY )) && printf '%s' '-dirty' ))"
      else
        echo "Source:    $SRC_DIR"
      fi
      echo "Status:    Not installed"
      exit 0
    fi
    echo "Installed: $EXISTING_BIN (${INSTALLED_VERSION:-unknown} / ${INSTALLED_RAW_SHA:-unknown}$( (( INSTALLED_DIRTY )) && printf '%s' '-dirty' ))"
    if [[ -n "$LOCAL_SHA" ]]; then
      echo "Source:    $SRC_DIR (${LOCAL_SHA:0:12}$( (( LOCAL_DIRTY )) && printf '%s' '-dirty' ))"
      if (( ! LOCAL_DIRTY )) && [[ -n "$INSTALLED_CLEAN_SHA" ]] && commits_match "$INSTALLED_CLEAN_SHA" "$LOCAL_SHA"; then
        echo "Status:    Up to date"
      else
        echo "Status:    Update available"
        echo "Upgrade:   $SRC_DIR/install.sh --upgrade"
      fi
    else
      echo "Source:    $SRC_DIR"
      echo "Status:    Unknown commit (local directory)"
    fi
    exit 0
  fi

  if (( ! LOCAL_DIRTY )) && [[ -n "$LOCAL_SHA" ]]; then
    BUILT_COMMIT="$LOCAL_SHA"
  fi
else
  if ! command -v git >/dev/null 2>&1; then
    echo "error: git is required for remote installation and update checks" >&2
    exit 1
  fi

  if [[ -z "$REF" || "$REF" == -* || "$REF" =~ [[:cntrl:][:space:]] ]]; then
    echo "error: invalid --ref value '$REF'" >&2
    exit 1
  fi

  CLONE_URL="$(resolve_repo_url "$REPO")"
  REMOTE_SHA="$(resolve_remote_sha "$CLONE_URL" "$REF")"

  BINARY_UP_TO_DATE=0
  if [[ -n "$EXISTING_BIN" && -n "$INSTALLED_CLEAN_SHA" ]] && commits_match "$INSTALLED_CLEAN_SHA" "$REMOTE_SHA"; then
    BINARY_UP_TO_DATE=1
  fi

  PLUGIN_UP_TO_DATE=0
  if (( WITH_OMARCHY )) && [[ -d "$PLUGIN_DIR" && -f "$PLUGIN_DIR/.operettui-commit" ]]; then
    STAMP_SHA="$(tr -d '[:space:]' < "$PLUGIN_DIR/.operettui-commit" 2>/dev/null || true)"
    if [[ -n "$STAMP_SHA" ]] && commits_match "$STAMP_SHA" "$REMOTE_SHA"; then
      PLUGIN_UP_TO_DATE=1
    fi
  fi

  if (( CHECK_MODE )); then
    if [[ -n "$EXISTING_BIN" ]]; then
      echo "Installed: $EXISTING_BIN (${INSTALLED_VERSION:-unknown} / ${INSTALLED_RAW_SHA:-unknown}$( (( INSTALLED_DIRTY )) && printf '%s' '-dirty' ))"
    else
      echo "Installed: none"
    fi
    echo "Remote:    ${REPO}@${REF} (${REMOTE_SHA:0:12})"
    if (( BINARY_UP_TO_DATE )) && (( ! WITH_OMARCHY || PLUGIN_UP_TO_DATE )); then
      echo "Status:    Up to date"
    else
      echo "Status:    Update available"
      if [[ "$REPO" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]]; then
        echo "Upgrade:   curl -fsSL https://raw.githubusercontent.com/${REPO}/${REF}/install.sh | bash -s -- --upgrade"
      else
        echo "Upgrade:   install.sh --upgrade --repo $REPO --ref $REF"
      fi
    fi
    exit 0
  fi

  if (( ! FORCE_BUILD && BINARY_UP_TO_DATE )) && (( ! WITH_OMARCHY || PLUGIN_UP_TO_DATE )) && (( ! BIND_SHORTCUT && ! UNBIND_SHORTCUT )); then
    echo "operettui is already up to date (${REMOTE_SHA:0:12})."
    exit 0
  fi

  ensure_cargo

  TMP_DIR="$(mktemp -d)"
  SRC_DIR="$TMP_DIR/operettui"
  echo "Cloning $CLONE_URL (ref: $REF)..."
  if ! GIT_TERMINAL_PROMPT=0 git clone --depth 1 --branch "$REF" "$CLONE_URL" "$SRC_DIR" </dev/null 2>/dev/null; then
    if [[ "$REF" =~ ^[0-9a-fA-F]{7,40}$ ]]; then
      rm -rf "$SRC_DIR"
      mkdir -p "$SRC_DIR"
      git init -q "$SRC_DIR" </dev/null
      git -C "$SRC_DIR" remote add origin "$CLONE_URL" </dev/null
      GIT_TERMINAL_PROMPT=0 git -C "$SRC_DIR" fetch --depth 1 origin "$REF" </dev/null
      git -C "$SRC_DIR" checkout -q --detach FETCH_HEAD </dev/null
    else
      echo "error: failed to clone $CLONE_URL (ref: $REF)" >&2
      exit 1
    fi
  fi

  BUILT_COMMIT="$(git -C "$SRC_DIR" rev-parse HEAD </dev/null 2>/dev/null || printf '%s' "$REMOTE_SHA")"
  export OPERETTUI_GIT_SHA="$BUILT_COMMIT"
fi

ensure_cargo

echo "Building operettui (release)..."
cargo build --release --locked --manifest-path "$SRC_DIR/Cargo.toml" </dev/null

BUILT_BIN="$SRC_DIR/target/release/operettui"
if [[ ! -x "$BUILT_BIN" ]]; then
  echo "error: expected built binary at $BUILT_BIN" >&2
  exit 1
fi

install_binary() {
  local src="$1"
  local dst_dir="$2"
  local dst="$dst_dir/operettui"
  local tmp_dst="$dst_dir/.operettui.tmp.$$"

  if mkdir -p "$dst_dir" 2>/dev/null && [[ -w "$dst_dir" ]]; then
    install -m 0755 "$src" "$tmp_dst" || { rm -f "$tmp_dst"; return 1; }
    mv -f "$tmp_dst" "$dst" || { rm -f "$tmp_dst"; return 1; }
    return 0
  fi

  if command -v sudo >/dev/null 2>&1; then
    echo "Elevated permissions required to install into $dst_dir..."
    if [[ -r /dev/tty ]]; then
      sudo mkdir -p "$dst_dir" </dev/tty
      sudo install -m 0755 "$src" "$tmp_dst" </dev/tty || { sudo rm -f "$tmp_dst" </dev/tty || true; return 1; }
      sudo mv -f "$tmp_dst" "$dst" </dev/tty || { sudo rm -f "$tmp_dst" </dev/tty || true; return 1; }
      return 0
    fi
    if sudo -n mkdir -p "$dst_dir" 2>/dev/null \
      && sudo -n install -m 0755 "$src" "$tmp_dst" 2>/dev/null \
      && sudo -n mv -f "$tmp_dst" "$dst" 2>/dev/null; then
      return 0
    fi
    sudo -n rm -f "$tmp_dst" 2>/dev/null || true
    echo "error: cannot write to $dst_dir without interactive sudo TTY" >&2
    exit 1
  fi

  echo "error: cannot write to $dst_dir and sudo is unavailable" >&2
  exit 1
}

WAS_INSTALLED=0
OLD_LABEL="${INSTALLED_RAW_SHA:-${INSTALLED_VERSION:-unknown}}"
if (( INSTALLED_DIRTY )) && [[ -n "${INSTALLED_RAW_SHA:-}" ]]; then
  OLD_LABEL="${OLD_LABEL}-dirty"
fi
if [[ -e "$BIN_DIR/operettui" || -L "$BIN_DIR/operettui" ]]; then
  WAS_INSTALLED=1
fi

install_binary "$BUILT_BIN" "$BIN_DIR"

NEW_LABEL=""
read_installed_info "$BIN_DIR/operettui"
NEW_LABEL="${INSTALLED_RAW_SHA:-${INSTALLED_VERSION:-installed}}"
if (( INSTALLED_DIRTY )); then
  NEW_LABEL="${NEW_LABEL}-dirty"
fi

if (( WAS_INSTALLED )); then
  echo "Upgraded operettui at $BIN_DIR/operettui ($OLD_LABEL -> $NEW_LABEL)"
else
  echo "Installed operettui to $BIN_DIR/operettui ($NEW_LABEL)"
fi

if PATH_BIN="$(command -v operettui 2>/dev/null || true)" && [[ -n "$PATH_BIN" ]]; then
  REAL_PATH_BIN="$(resolve_real_path "$PATH_BIN")"
  REAL_DST_BIN="$(resolve_real_path "$BIN_DIR/operettui")"
  if [[ "$REAL_PATH_BIN" != "$REAL_DST_BIN" ]]; then
    echo "Warning: 'operettui' on PATH resolves to $PATH_BIN, which shadows $BIN_DIR/operettui." >&2
  fi
fi

if [[ ":${PATH}:" != *":${BIN_DIR}:"* ]]; then
  echo "Note: $BIN_DIR is not currently on PATH. Add it to your shell profile or pass --system."
fi

if (( WITH_OMARCHY )); then
  OMARCHY_ARGS=(--skip-cargo-install)
  if (( UPGRADE_MODE )); then
    OMARCHY_ARGS+=(--upgrade)
  fi
  if (( FORCE_BUILD )); then
    OMARCHY_ARGS+=(--force)
  fi
  if (( ENABLE_PLUGIN )); then
    OMARCHY_ARGS+=(--enable)
  fi
  if [[ -n "$BAR_SECTION" ]]; then
    OMARCHY_ARGS+=(--section "$BAR_SECTION")
  fi
  if [[ -n "$BUILT_COMMIT" ]]; then
    OMARCHY_ARGS+=(--commit "$BUILT_COMMIT")
  fi
  if (( BIND_SHORTCUT )); then
    OMARCHY_ARGS+=(--bind-shortcut)
  elif (( UNBIND_SHORTCUT )); then
    OMARCHY_ARGS+=(--unbind-shortcut)
  fi
  "$SRC_DIR/extensions/omarchy-shell/install.sh" "${OMARCHY_ARGS[@]}" </dev/null
elif [[ -d "$PLUGIN_DIR" ]]; then
  echo "Note: Omarchy plugin exists at $PLUGIN_DIR. Re-run with --with-omarchy (or --upgrade) to keep it updated."
fi
