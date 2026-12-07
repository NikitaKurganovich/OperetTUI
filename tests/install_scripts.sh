#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

assert_contains() {
  local haystack="$1"
  local needle="$2"
  local label="${3:-expected output to contain '$needle'}"
  if [[ "$haystack" != *"$needle"* ]]; then
    echo "Output was:" >&2
    echo "$haystack" >&2
    fail "$label"
  fi
}

assert_file_contains() {
  local file="$1"
  local needle="$2"
  local label="${3:-expected $file to contain '$needle'}"
  [[ -f "$file" ]] || fail "missing file $file"
  if ! grep -Fq -- "$needle" "$file"; then
    echo "Contents of $file:" >&2
    cat "$file" >&2
    fail "$label"
  fi
}

echo "[1/8] Checking bash syntax..."
bash -n "$REPO_ROOT/install.sh" "$REPO_ROOT/extensions/omarchy-shell/install.sh"

TEST_TMP="$(mktemp -d)"
trap 'rm -rf "$TEST_TMP"' EXIT

TEST_HOME="$TEST_TMP/home"
STUB_BIN="$TEST_TMP/stub-bin"
SRC_WORK="$TEST_TMP/src-work"
REMOTE_BARE="$TEST_TMP/remote.git"
CARGO_COUNT_FILE="$TEST_TMP/cargo_count"
OMARCHY_LOG="$TEST_TMP/omarchy_calls.log"
OMARCHY_SHELL_LOG="$TEST_TMP/omarchy_shell_calls.log"
RESCANNED_FLAG="$TEST_TMP/rescanned"
PLUGIN_DIR="$TEST_HOME/.config/omarchy/plugins/io.github.nikitakurganovich.operettui"

mkdir -p "$TEST_HOME" "$STUB_BIN" "$SRC_WORK"
printf '0\n' > "$CARGO_COUNT_FILE"

cat > "$STUB_BIN/cargo" <<EOF
#!/usr/bin/env bash
set -euo pipefail
count=\$(cat "$CARGO_COUNT_FILE")
printf '%s\n' "\$((count + 1))" > "$CARGO_COUNT_FILE"
manifest=""
args=("\$@")
for (( i=0; i<\${#args[@]}; i++ )); do
  if [[ "\${args[\$i]}" == "--manifest-path" ]]; then
    manifest="\${args[\$((i + 1))]}"
  fi
done
src_dir="\$(dirname -- "\$manifest")"
mkdir -p "\$src_dir/target/release"
sha="\${OPERETTUI_GIT_SHA:-\$(git -C "\$src_dir" rev-parse HEAD 2>/dev/null || echo unknown)}"
cat > "\$src_dir/target/release/operettui" <<BIN
#!/usr/bin/env bash
if [[ "\\\${1:-}" == "--version" ]]; then
  echo "operettui 0.1.0 (\${sha:0:12})"
  exit 0
fi
echo "stub operettui \$*"
BIN
chmod +x "\$src_dir/target/release/operettui"
EOF

cat > "$STUB_BIN/omarchy" <<EOF
#!/usr/bin/env bash
set -euo pipefail
echo "\$*" >> "$OMARCHY_LOG"
case "\${1:-} \${2:-}" in
  "plugin validate")
    dir="\${3:?}"
    [[ -f "\$dir/manifest.json" ]]
    jq -e '.schemaVersion == 1 and .id and .entryPoints.barWidget' "\$dir/manifest.json" >/dev/null
    [[ -f "\$dir/\$(jq -r '.entryPoints.barWidget' "\$dir/manifest.json")" ]]
    [[ -z "\$(find "\$dir" -type l)" ]]
    ;;
  "plugin list")
    if [[ -f "$RESCANNED_FLAG" ]]; then
      echo '[{"id":"io.github.nikitakurganovich.operettui"}]'
    else
      echo '[]'
    fi
    ;;
  "plugin enable")
    ;;
  *)
    ;;
esac
EOF

cat > "$STUB_BIN/omarchy-shell" <<EOF
#!/usr/bin/env bash
set -euo pipefail
echo "\$*" >> "$OMARCHY_SHELL_LOG"
if [[ "\${1:-} \${2:-}" == "shell rescanPlugins" ]]; then
  touch "$RESCANNED_FLAG"
fi
EOF

chmod +x "$STUB_BIN/cargo" "$STUB_BIN/omarchy" "$STUB_BIN/omarchy-shell"

# Build a clean local git repo mirroring the working tree (without copying .git or target/)
tar -C "$REPO_ROOT" --exclude='.git' --exclude='./target' -cf - . | tar -C "$SRC_WORK" -xf -
git -C "$SRC_WORK" init -q -b main
git -C "$SRC_WORK" config user.name "Test Bot"
git -C "$SRC_WORK" config user.email "test@example.com"
git -C "$SRC_WORK" add -A
git -C "$SRC_WORK" commit -q -m "test snapshot 1"
SHA1="$(git -C "$SRC_WORK" rev-parse HEAD)"
git clone -q --bare "$SRC_WORK" "$REMOTE_BARE"

export HOME="$TEST_HOME"
export XDG_CONFIG_HOME="$TEST_HOME/.config"
PREFIX1="$TEST_TMP/prefix1"
TEST_PATH="$PREFIX1/bin:$STUB_BIN:/usr/bin:/bin"

echo "[2/8] Checking fast failure on invalid options..."
if PATH="$TEST_PATH" bash "$REPO_ROOT/install.sh" --system --prefix "$PREFIX1" >/dev/null 2>&1; then
  fail "expected --system + --prefix to fail"
fi
if PATH="$TEST_PATH" bash "$REPO_ROOT/install.sh" --section bogus >/dev/null 2>&1; then
  fail "expected invalid --section to fail"
fi
if PATH="$TEST_PATH" bash "$REPO_ROOT/install.sh" --repo -bad --ref main >/dev/null 2>&1; then
  fail "expected invalid --repo to fail"
fi

echo "[3/8] Checking piped remote install with --with-omarchy --section right..."
out_install="$(cat "$REPO_ROOT/install.sh" | PATH="$TEST_PATH" bash -s -- --prefix "$PREFIX1" --repo "file://$REMOTE_BARE" --ref main --with-omarchy --section right 2>&1)"
assert_contains "$out_install" "Installed operettui to $PREFIX1/bin/operettui"
assert_contains "$out_install" "Installed plugin to $PLUGIN_DIR"
assert_file_contains "$PLUGIN_DIR/.operettui-commit" "$SHA1"
assert_file_contains "$OMARCHY_LOG" "plugin validate"
assert_file_contains "$OMARCHY_LOG" "plugin enable io.github.nikitakurganovich.operettui --section right"
assert_file_contains "$OMARCHY_SHELL_LOG" "shell rescanPlugins"
[[ "$(cat "$CARGO_COUNT_FILE")" == "1" ]] || fail "expected cargo_count=1, got $(cat "$CARGO_COUNT_FILE")"

echo "[4/8] Checking idempotent skip when already up to date..."
out_skip="$(cat "$REPO_ROOT/install.sh" | PATH="$TEST_PATH" bash -s -- --prefix "$PREFIX1" --repo "file://$REMOTE_BARE" --ref main --with-omarchy 2>&1)"
assert_contains "$out_skip" "already up to date (${SHA1:0:12})"
[[ "$(cat "$CARGO_COUNT_FILE")" == "1" ]] || fail "expected cargo_count to stay 1 when up to date"

echo "[5/8] Checking --check before and after remote update..."
out_check_clean="$(PATH="$TEST_PATH" bash "$REPO_ROOT/install.sh" --prefix "$PREFIX1" --repo "file://$REMOTE_BARE" --ref main --check 2>&1)"
assert_contains "$out_check_clean" "Status:    Up to date"

# Push a new commit to the bare remote
echo "# bump" >> "$SRC_WORK/README.md"
git -C "$SRC_WORK" add README.md
git -C "$SRC_WORK" commit -q -m "test snapshot 2"
SHA2="$(git -C "$SRC_WORK" rev-parse HEAD)"
git -C "$SRC_WORK" push -q "$REMOTE_BARE" main

out_check_update="$(PATH="$TEST_PATH" bash "$REPO_ROOT/install.sh" --prefix "$PREFIX1" --repo "file://$REMOTE_BARE" --ref main --check 2>&1)"
assert_contains "$out_check_update" "Status:    Update available"
assert_contains "$out_check_update" "${SHA2:0:12}"
[[ "$(cat "$CARGO_COUNT_FILE")" == "1" ]] || fail "--check must not invoke cargo"

echo "[6/8] Checking remote --upgrade auto-detects prefix and existing Omarchy plugin..."
out_upgrade="$(cat "$REPO_ROOT/install.sh" | PATH="$TEST_PATH" bash -s -- --upgrade --repo "file://$REMOTE_BARE" --ref main 2>&1)"
assert_contains "$out_upgrade" "Upgraded operettui at $PREFIX1/bin/operettui"
assert_contains "$out_upgrade" "Upgraded plugin at $PLUGIN_DIR"
assert_file_contains "$PLUGIN_DIR/.operettui-commit" "$SHA2"
assert_file_contains "$OMARCHY_SHELL_LOG" "shell reloadPlugins"
[[ "$("$PREFIX1/bin/operettui" --version)" == "operettui 0.1.0 (${SHA2:0:12})" ]] || fail "upgraded binary reports wrong version"
[[ "$(cat "$CARGO_COUNT_FILE")" == "2" ]] || fail "expected cargo_count=2 after upgrade"

echo "[7/8] Checking --force rebuilds even when up to date..."
out_force="$(PATH="$TEST_PATH" bash "$REPO_ROOT/install.sh" --upgrade --force --repo "file://$REMOTE_BARE" --ref main 2>&1)"
assert_contains "$out_force" "Upgraded operettui at $PREFIX1/bin/operettui"
[[ "$(cat "$CARGO_COUNT_FILE")" == "3" ]] || fail "expected cargo_count=3 after --force"

echo "[8/8] Checking local extensions/omarchy-shell/install.sh --skip-cargo-install..."
out_local_plugin="$(PATH="$TEST_PATH" bash "$REPO_ROOT/extensions/omarchy-shell/install.sh" --skip-cargo-install 2>&1)"
assert_contains "$out_local_plugin" "Upgraded plugin at $PLUGIN_DIR"

echo "All 8 installer script test suites passed!"
