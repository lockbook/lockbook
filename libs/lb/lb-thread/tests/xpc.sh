#!/bin/bash
# Exercise the real CLI and a sandboxed test client without touching a user's agent or vault.
set -euo pipefail
: "${LB_SIGN_IDENTITY:?Set this to the Lockbook Apple Development identity from security find-identity -p codesigning -v}"
cd "$(dirname "$0")"
domain="gui/$(id -u)"
name=group.app.lockbook.harness.test
export LB_XPC_TEST=1
extract_binary() {
    python3 -c 'import json,sys
for line in sys.stdin:
    artifact = json.loads(line)
    if artifact.get("executable"):
        print(artifact["executable"])'
}
cli=$(cargo build -p lockbook --message-format=json-render-diagnostics | extract_binary)
client=$(cargo test -p lb-thread --lib --no-run --message-format=json-render-diagnostics | extract_binary)

tmp=$(mktemp -d /private/tmp/lb-xpc.XXXXXXXX)
loaded=false
cleanup() {
    if $loaded; then launchctl bootout "$domain/$name"; fi
    cat "$tmp/service.log" 2>/dev/null || true
    rm -R "$tmp"
}
trap cleanup EXIT

cp "$cli" "$tmp/lockbook"
cp fake_claude.py "$tmp/claude"
cp fake_codex.py "$tmp/codex"
cp fake_agy.py "$tmp/agy"
cd "$tmp"
mkdir project Client.app Client.app/Contents Client.app/Contents/MacOS
touch project/private.txt
git -C project init --quiet --initial-branch=xpc
git -C project -c user.name=Test -c user.email=test@example.org -c core.hooksPath=/dev/null \
    -c commit.gpgsign=false commit --quiet --allow-empty -m fixture
export LB_XPC_PROJECT="$tmp/project"
cp "$client" Client.app/Contents/MacOS/probe
cat >Client.app/Contents/Info.plist <<EOF_APP
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>probe</string>
<key>CFBundleIdentifier</key><string>app.lockbook.harness-test</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
EOF_APP
cat >client.plist <<EOF_ENT
<plist version="1.0"><dict>
<key>com.apple.security.app-sandbox</key><true/>
<key>com.apple.security.application-groups</key><array><string>group.app.lockbook</string></array>
</dict></plist>
EOF_ENT
cat >service.plist <<EOF_SERVICE
<plist version="1.0"><dict>
<key>Label</key><string>$name</string>
<key>MachServices</key><dict><key>$name</key><true/></dict>
<key>ProgramArguments</key><array>
<string>$tmp/lockbook</string><string>harness</string><string>serve</string>
</array>
<key>StandardErrorPath</key><string>$tmp/service.log</string>
<key>EnvironmentVariables</key><dict>
<key>PATH</key><string>$tmp:/usr/bin:/bin</string>
<key>CLAUDE_CONFIG_DIR</key><string>$tmp/fake-claude-sessions</string>
<key>HOME</key><string>$tmp</string>
<key>TMPDIR</key><string>$tmp</string>
</dict>
</dict></plist>
EOF_SERVICE

service() {
    codesign --force --sign "$LB_SIGN_IDENTITY" --identifier "$1" lockbook
    launchctl bootstrap "$domain" "$tmp/service.plist"
    loaded=true
}
probe() {
    codesign --force --sign "$LB_SIGN_IDENTITY" --identifier "$1" --entitlements client.plist Client.app
    Client.app/Contents/MacOS/probe --ignored --exact "xpc::tests::$2" --nocapture | tee result.log
    grep -q "test result: ok. 1 passed" result.log
}

probe app.lockbook.harness-test rejected
service app.lockbook.wrong
probe app.lockbook.harness-test rejected
launchctl bootout "$domain/$name"
loaded=false

if [[ -n "${LB_XPC_OTHER_IDENTITY:-}" ]]; then
    LB_SIGN_IDENTITY="$LB_XPC_OTHER_IDENTITY" service app.lockbook.cli
    probe app.lockbook.harness-test rejected
    launchctl bootout "$domain/$name"
    loaded=false
fi

service app.lockbook.cli
probe app.lockbook.wrong rejected
if [[ -n "${LB_XPC_OTHER_IDENTITY:-}" ]]; then
    # Do not ask macOS to open another team's sandbox container.
    cp "$client" impostor
    codesign --force --sign "$LB_XPC_OTHER_IDENTITY" --identifier app.lockbook.harness-test impostor
    ./impostor --ignored --exact xpc::tests::rejected --nocapture | tee result.log
    grep -q "test result: ok. 1 passed" result.log
fi
probe app.lockbook.harness-test paired | while IFS= read -r line; do
    echo "$line"
    if [[ "$line" == *"RESTART CLI" ]]; then launchctl kickstart -k "$domain/$name"; fi
done
test -f "$(find "$tmp/fake-agy-sessions" -name '*.cancelled' -print -quit)"
