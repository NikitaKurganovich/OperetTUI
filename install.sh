#!/usr/bin/env bash
set -euo pipefail

REPO="${OPERETTUI_REPO:-NikitaKurganovich/OperetTUI}"
REF="${OPERETTUI_REF:-main}"
SYSTEM_INSTALL=0
PREFIX="${HOME}/.local"
PREFIX_EXPLICIT=0
REPO_EXPLICIT=0
REF_EXPLICIT=0
WITH_OMARCHY=0
ENABLE_PLUGIN=0
BAR_SECTION=""

usage() {
  cat <<'USAGE'
Install the OperetTUI binary (and optionally the Omarchy Shell bar plugin).

Remote usage:
  curl -fsSL https://raw.githubusercontent.com/NikitaKurganovich/OperetTUI/main/install.sh | bash
  curl -fsSL https://raw.githubusercontent.com/NikitaKurganovich/OperetTUI/main/install.sh | bash -s -- --system

Local usage:
  ./install.sh [OPTIONS]

Options:
  --system              Install operettui system-wide into /usr/local/bin (uses sudo if needed)
  --prefix <DIR>        Install operettui binary into <DIR>/bin (default: ~/.local)
  --repo <OWNER/NAME>   GitHub repository to clone when installing remotely (default: NikitaKurganovich/OperetTUI)
  --ref <GIT_REF>       Branch or tag to install when cloning remotely (default: main)
  --with-omarchy        Install the Omarchy Shell bar plugin into ~/.config/omarchy/plugins/
  --enable              Enable the Omarchy plugin after installation (implies --with-omarchy)
  --section <SECTION>   Bar section when used with --enable (left|centerBegin|center|centerEnd|tray|right; implies --with-omarchy)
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
      shift
      ;;
    --enable)
      WITH_OMARCHY=1
      ENABLE_PLUGIN=1
      shift
      ;;
    --section)
      [[ $# -ge 2 ]] || { echo "error: missing value for --section" >&2; exit 1; }
      WITH_OMARCHY=1
      BAR_SECTION="$2"
      shift 2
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

if (( SYSTEM_INSTALL )); then
  PREFIX="/usr/local"
fi

if [[ -z "$PREFIX" ]]; then
  echo "error: --prefix cannot be empty" >&2
  exit 1
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "error: Rust toolchain (cargo) is required to build OperetTUI. Install via https://rustup.rs/ and retry." >&2
  exit 1
fi

BIN_DIR="${PREFIX%/}/bin"
SRC_DIR=""
TMP_DIR=""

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
  fi
fi

if [[ -z "$SRC_DIR" ]]; then
  if ! command -v git >/dev/null 2>&1; then
    echo "error: git is required for remote installation" >&2
    exit 1
  fi

  if [[ "$REPO" =~ ^https?:// ]]; then
    CLONE_URL="$REPO"
  elif [[ "$REPO" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]]; then
    CLONE_URL="https://github.com/${REPO}.git"
  else
    echo "error: invalid --repo value '$REPO' (expected OWNER/NAME or https:// URL)" >&2
    exit 1
  fi

  TMP_DIR="$(mktemp -d)"
  SRC_DIR="$TMP_DIR/operettui"
  echo "Cloning $CLONE_URL (ref: $REF)..."
  git clone --depth 1 --branch "$REF" "$CLONE_URL" "$SRC_DIR"
fi

echo "Building operettui (release)..."
cargo build --release --locked --manifest-path "$SRC_DIR/Cargo.toml"

BUILT_BIN="$SRC_DIR/target/release/operettui"
if [[ ! -x "$BUILT_BIN" ]]; then
  echo "error: expected built binary at $BUILT_BIN" >&2
  exit 1
fi

install_binary() {
  local src="$1"
  local dst_dir="$2"
  local dst="$dst_dir/operettui"

  if mkdir -p "$dst_dir" 2>/dev/null && [[ -w "$dst_dir" ]]; then
    install -m 0755 "$src" "$dst"
    return 0
  fi

  if command -v sudo >/dev/null 2>&1; then
    echo "Elevated permissions required to install into $dst_dir..."
    sudo mkdir -p "$dst_dir"
    sudo install -m 0755 "$src" "$dst"
    return 0
  fi

  echo "error: cannot write to $dst_dir and sudo is unavailable" >&2
  exit 1
}

install_binary "$BUILT_BIN" "$BIN_DIR"
echo "Installed operettui to $BIN_DIR/operettui"

if [[ ":${PATH}:" != *":${BIN_DIR}:"* ]]; then
  echo "Note: $BIN_DIR is not currently on PATH. Add it to your shell profile or pass --system."
fi

if (( WITH_OMARCHY )); then
  OMARCHY_ARGS=(--skip-cargo-install)
  if (( ENABLE_PLUGIN )); then
    OMARCHY_ARGS+=(--enable)
  fi
  if [[ -n "$BAR_SECTION" ]]; then
    OMARCHY_ARGS+=(--section "$BAR_SECTION")
  fi
  "$SRC_DIR/extensions/omarchy-shell/install.sh" "${OMARCHY_ARGS[@]}"
fi
