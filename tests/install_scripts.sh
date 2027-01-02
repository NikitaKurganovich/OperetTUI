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

echo "[1/12] Checking bash syntax..."
bash -n "$REPO_ROOT/install.sh" "$REPO_ROOT/extensions/omarchy-shell/install.sh"

unset HYPRLAND_INSTANCE_SIGNATURE || true

TEST_TMP="$(mktemp -d)"
trap 'rm -rf "$TEST_TMP"' EXIT

TEST_HOME="$TEST_TMP/home"
STUB_BIN="$TEST_TMP/stub-bin"
SRC_WORK="$TEST_TMP/src-work"
REMOTE_BARE="$TEST_TMP/remote.git"
CARGO_COUNT_FILE="$TEST_TMP/cargo_count"
OMARCHY_LOG="$TEST_TMP/omarchy_calls.log"
OMARCHY_SHELL_LOG="$TEST_TMP/omarchy_shell_calls.log"
HYPRCTL_LOG="$TEST_TMP/hyprctl_calls.log"
RESCANNED_FLAG="$TEST_TMP/rescanned"
PLUGIN_DIR="$TEST_HOME/.config/omarchy/plugins/io.github.nikitakurganovich.operettui"
BINDINGS_FILE="$TEST_HOME/.config/hypr/bindings.lua"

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

cat > "$STUB_BIN/hyprctl" <<EOF
#!/usr/bin/env bash
set -euo pipefail
echo "\$*" >> "$HYPRCTL_LOG"
EOF

chmod +x "$STUB_BIN/cargo" "$STUB_BIN/omarchy" "$STUB_BIN/omarchy-shell" "$STUB_BIN/hyprctl"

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

echo "[2/12] Checking fast failure on invalid options..."
if PATH="$TEST_PATH" bash "$REPO_ROOT/install.sh" --system --prefix "$PREFIX1" >/dev/null 2>&1; then
  fail "expected --system + --prefix to fail"
fi
if PATH="$TEST_PATH" bash "$REPO_ROOT/install.sh" --section bogus >/dev/null 2>&1; then
  fail "expected invalid --section to fail"
fi
if PATH="$TEST_PATH" bash "$REPO_ROOT/install.sh" --repo -bad --ref main >/dev/null 2>&1; then
  fail "expected invalid --repo to fail"
fi
if PATH="$TEST_PATH" bash "$REPO_ROOT/install.sh" --bind-shortcut --unbind-shortcut >/dev/null 2>&1; then
  fail "expected --bind-shortcut + --unbind-shortcut to fail"
fi

echo "[3/12] Checking piped remote install with --with-omarchy --section right..."
out_install="$(cat "$REPO_ROOT/install.sh" | PATH="$TEST_PATH" bash -s -- --prefix "$PREFIX1" --repo "file://$REMOTE_BARE" --ref main --with-omarchy --section right 2>&1)"
assert_contains "$out_install" "Installed operettui to $PREFIX1/bin/operettui"
assert_contains "$out_install" "Installed plugin to $PLUGIN_DIR"
assert_file_contains "$PLUGIN_DIR/.operettui-commit" "$SHA1"
assert_file_contains "$OMARCHY_LOG" "plugin validate"
assert_file_contains "$OMARCHY_LOG" "plugin enable io.github.nikitakurganovich.operettui --section right"
assert_file_contains "$OMARCHY_SHELL_LOG" "shell rescanPlugins"
[[ "$(cat "$CARGO_COUNT_FILE")" == "1" ]] || fail "expected cargo_count=1, got $(cat "$CARGO_COUNT_FILE")"

echo "[4/12] Checking idempotent skip when already up to date..."
out_skip="$(cat "$REPO_ROOT/install.sh" | PATH="$TEST_PATH" bash -s -- --prefix "$PREFIX1" --repo "file://$REMOTE_BARE" --ref main --with-omarchy 2>&1)"
assert_contains "$out_skip" "already up to date (${SHA1:0:12})"
[[ "$(cat "$CARGO_COUNT_FILE")" == "1" ]] || fail "expected cargo_count to stay 1 when up to date"

echo "[5/12] Checking --check before and after remote update..."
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

echo "[6/12] Checking remote --upgrade auto-detects prefix and existing Omarchy plugin..."
out_upgrade="$(cat "$REPO_ROOT/install.sh" | PATH="$TEST_PATH" bash -s -- --upgrade --repo "file://$REMOTE_BARE" --ref main 2>&1)"
assert_contains "$out_upgrade" "Upgraded operettui at $PREFIX1/bin/operettui"
assert_contains "$out_upgrade" "Upgraded plugin at $PLUGIN_DIR"
assert_file_contains "$PLUGIN_DIR/.operettui-commit" "$SHA2"
assert_file_contains "$OMARCHY_SHELL_LOG" "shell reloadPlugins"
[[ "$("$PREFIX1/bin/operettui" --version)" == "operettui 0.1.0 (${SHA2:0:12})" ]] || fail "upgraded binary reports wrong version"
[[ "$(cat "$CARGO_COUNT_FILE")" == "2" ]] || fail "expected cargo_count=2 after upgrade"

echo "[7/12] Checking --force rebuilds even when up to date..."
out_force="$(PATH="$TEST_PATH" bash "$REPO_ROOT/install.sh" --upgrade --force --repo "file://$REMOTE_BARE" --ref main 2>&1)"
assert_contains "$out_force" "Upgraded operettui at $PREFIX1/bin/operettui"
[[ "$(cat "$CARGO_COUNT_FILE")" == "3" ]] || fail "expected cargo_count=3 after --force"

echo "[8/12] Checking local extensions/omarchy-shell/install.sh --skip-cargo-install..."
out_local_plugin="$(PATH="$TEST_PATH" bash "$REPO_ROOT/extensions/omarchy-shell/install.sh" --skip-cargo-install 2>&1)"
assert_contains "$out_local_plugin" "Upgraded plugin at $PLUGIN_DIR"

echo "[9/12] Checking --bind-shortcut writes managed block and reloads Hyprland..."
mkdir -p "$(dirname -- "$BINDINGS_FILE")"
cat > "$BINDINGS_FILE" <<'LUA'
-- user header
o.bind("SUPER + O", "Pop window out", hl.dsp.window.pin())
LUA
out_bind="$(OPERETTUI_FORCE_HYPRCTL_RELOAD=1 PATH="$TEST_PATH" bash "$REPO_ROOT/extensions/omarchy-shell/install.sh" --skip-cargo-install --bind-shortcut 2>&1)"
assert_contains "$out_bind" "Bound OperetTUI shortcut(s)"
assert_file_contains "$BINDINGS_FILE" "-- operettui"
assert_file_contains "$BINDINGS_FILE" 'o.bind("SUPER + ALT + O", "OperetTUI VPN", { panel = "io.github.nikitakurganovich.operettui" })'
assert_file_contains "$BINDINGS_FILE" 'o.bind("SUPER + CTRL + ALT + O", "OperetTUI VPN quick toggle", { ipc = "io.github.nikitakurganovich.operettui.quickToggle" })'
assert_file_contains "$BINDINGS_FILE" "-- end operettui"
assert_file_contains "$HYPRCTL_LOG" "reload"

echo "[10/12] Checking --bind-shortcut is idempotent on re-run..."
OPERETTUI_FORCE_HYPRCTL_RELOAD=1 PATH="$TEST_PATH" bash "$REPO_ROOT/extensions/omarchy-shell/install.sh" --skip-cargo-install --bind-shortcut >/dev/null
block_count="$(grep -c '^-- operettui$' "$BINDINGS_FILE")"
[[ "$block_count" == "1" ]] || fail "expected exactly 1 managed block, found $block_count"

echo "[11/12] Checking --unbind-shortcut removes managed block and preserves user binds..."
out_unbind="$(OPERETTUI_FORCE_HYPRCTL_RELOAD=1 PATH="$TEST_PATH" bash "$REPO_ROOT/extensions/omarchy-shell/install.sh" --skip-cargo-install --unbind-shortcut 2>&1)"
assert_contains "$out_unbind" "Removed OperetTUI shortcut(s)"
assert_file_contains "$BINDINGS_FILE" 'o.bind("SUPER + O", "Pop window out", hl.dsp.window.pin())'
if grep -q 'operettui' "$BINDINGS_FILE"; then
  fail "expected managed operettui block to be removed"
fi

echo "[12/12] Checking --bind-shortcut skips conflicting user SUPER + ALT + O binding..."
cat > "$BINDINGS_FILE" <<'LUA'
o.bind("ALT + SUPER + O", "Existing custom binding", "notify-send custom")
LUA
out_conflict="$(OPERETTUI_FORCE_HYPRCTL_RELOAD=1 PATH="$TEST_PATH" bash "$REPO_ROOT/extensions/omarchy-shell/install.sh" --skip-cargo-install --bind-shortcut 2>&1)"
assert_contains "$out_conflict" "already bound"
assert_file_contains "$BINDINGS_FILE" 'o.bind("ALT + SUPER + O", "Existing custom binding", "notify-send custom")'
if grep -q 'OperetTUI VPN"' "$BINDINGS_FILE"; then
  fail "expected conflicting SUPER + ALT + O panel binding to be skipped"
fi
assert_file_contains "$BINDINGS_FILE" 'o.bind("SUPER + CTRL + ALT + O", "OperetTUI VPN quick toggle"'

echo "Checking unbind without a managed block is a no-op..."
printf '%s\n' '-- user bindings' 'o.bind("SUPER + X", "User binding", "command")' > "$BINDINGS_FILE"
cp "$BINDINGS_FILE" "$TEST_TMP/expected-bindings.lua"
out_no_block="$(PATH="$TEST_PATH" bash "$REPO_ROOT/extensions/omarchy-shell/install.sh" --skip-cargo-install --unbind-shortcut 2>&1)"
assert_contains "$out_no_block" "No managed OperetTUI shortcut block found"
cmp -s "$BINDINGS_FILE" "$TEST_TMP/expected-bindings.lua" || fail "unbind changed bindings without a managed block"

echo "Checking malformed shortcut markers preserve bindings on bind and unbind..."
for markers in missing-end stray-end nested; do
  case "$markers" in
    missing-end) printf '%s\n' '-- operettui' 'o.bind("SUPER + X", "User binding", "command")' > "$BINDINGS_FILE" ;;
    stray-end) printf '%s\n' '-- end operettui' 'o.bind("SUPER + X", "User binding", "command")' > "$BINDINGS_FILE" ;;
    nested) printf '%s\n' '-- operettui' '-- operettui' 'o.bind("SUPER + X", "User binding", "command")' '-- end operettui' > "$BINDINGS_FILE" ;;
  esac
  cp "$BINDINGS_FILE" "$TEST_TMP/expected-bindings.lua"
  for action in --bind-shortcut --bind-shortcut --unbind-shortcut; do
    if out_malformed="$(PATH="$TEST_PATH" bash "$REPO_ROOT/extensions/omarchy-shell/install.sh" --skip-cargo-install "$action" 2>&1)"; then
      fail "expected $action to reject $markers markers"
    fi
    assert_contains "$out_malformed" "malformed OperetTUI shortcut markers"
    cmp -s "$BINDINGS_FILE" "$TEST_TMP/expected-bindings.lua" || fail "$action changed bindings with $markers markers"
  done
done

echo "All installer script test suites passed!"
