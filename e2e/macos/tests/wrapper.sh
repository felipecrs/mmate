#!/bin/sh
# Runs on a macOS runner in CI (.github/workflows/ci.yaml), and in the macOS VM, as the test account (e2e/macos/run.sh
# copies it there with the mmate to test).
# What `mmate install desktop` makes of a Claude Code app, and whether macOS still sees the same app
# once it is installed again. macOS ties each privacy grant (Documents, Chrome's data, Full Disk
# Access) to the app's designated requirement; when that changes, the grant stops working (issue #12).
set -eu
MMATE="${MMATE:?the mmate to test}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
# Never the account's own mmate folders.
export MMATE_STATE="$work/state" MMATE_CONFIG="$work/config"
mkdir -p "$MMATE_STATE" "$MMATE_CONFIG"
fail=0
ok() { echo "ok: $*"; }
bad() { echo "FAIL: $*"; fail=1; }

# A stand-in for the Claude Code app Claude Desktop downloads: the same bundle id, a Mach-O inside it.
app="$work/claude-code/2.1.0/claude.app"
mkdir -p "$app/Contents/MacOS"
cat > "$app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.anthropic.claude-code</string>
<key>CFBundleExecutable</key><string>claude</string>
<key>CFBundleName</key><string>claude</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
PLIST
cp /bin/echo "$app/Contents/MacOS/claude"
codesign --force --deep -s - "$app"
binary="$app/Contents/MacOS/claude"

# What macOS keeps a grant against.
requirement() { codesign -d -r- "$app" 2>&1 | sed -n 's/^#* *designated => //p'; }

"$MMATE" --version
"$MMATE" install desktop --binary "$binary"
if codesign --verify --deep --strict "$app" 2>"$work/verify"; then
    ok "the app verifies after install"
else
    bad "the app does not verify after install: $(cat "$work/verify")"
fi
if [ -x "$app/Contents/MacOS/claude.real" ] && [ "$(file -b "$binary" | cut -c1-6)" = "Mach-O" ]; then
    ok "the shim is a Mach-O, the original is beside it"
else
    bad "the shim or the original is missing"
fi
first="$(requirement)"
echo "requirement: $first"
# An ad hoc signature is the hash of the files by default: every reinstall would be a new app to macOS.
case "$first" in
    *cdhash*) bad "the requirement is a hash of the files, so every reinstall is a new app" ;;
    'identifier "com.anthropic.claude-code"') ok "the requirement is the app's identifier" ;;
    *) bad "unexpected requirement: $first" ;;
esac

# What a Claude Desktop update, or a new mmate, does: other files in the bundle, then another install.
cp /bin/ls "$app/Contents/MacOS/claude.real"
"$MMATE" install desktop --binary "$binary"
second="$(requirement)"
echo "requirement after a reinstall: $second"
# What macOS does with a grant: the requirement saved when it was made must still match the app.
if [ -n "$first" ] && [ "$first" = "$second" ] && codesign --verify --strict -R="$first" "$app" 2> /dev/null; then
    ok "the app is the same one to macOS after a reinstall"
else
    bad "the app changed its identity on a reinstall, so a grant made before it stops working"
fi

"$MMATE" uninstall desktop --binary "$binary"
codesign --verify --deep --strict "$app" 2>/dev/null && ok "the app verifies after uninstall" \
    || bad "the app does not verify after uninstall"
exit "$fail"
