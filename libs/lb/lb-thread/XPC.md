# macOS coding agents

[CLI setup and removal](../../../docs/cli.md#local-coding-agents-in-the-sandboxed-mac-app)
are independent of the app. Only the CLI enables the `service` feature.
The release job signs the universal CLI with Developer ID Application and
submits it for notarization before packaging. A plain Cargo build or
`lbdev releaser apple cli-build` needs separate signing for this feature.

## Boundary

- The sandboxed app runs the existing host. It alone accesses the vault,
  leases and writes the thread, applies folder grants and read-only limits,
  collects user decisions, imports images and syncs. The wire format is
  separate from the unchanged `.thread` JSON lines.
- The per-user CLI resolves executables and sessions locally. It handles
  models, Git, process groups, generated files, Claude transcripts and task
  output. Requests cannot supply an executable, environment or vault path.
  The selected project sets the working directory. It does **not** confine
  an unsandboxed agent. Provider permissions, macOS privacy controls and the
  user's trust in local tools still matter.
- Each run owns one XPC session. Native replies pair each command with its
  result. One outstanding `Next` pulls a batch of `Frame` values and images
  while control requests stay available. Messages are capped at 64 MiB.
  Only the protocol number goes out before a verified compatible reply.
  Increment it for incompatible wire changes.
- Claude SDK tools and Codex dynamic calls use the host's existing request
  frames. Codex discovery and Antigravity MCP can call the app during
  startup. The CLI hosts Antigravity's existing authenticated loopback
  HTTP endpoint for one run. Its bearer stays with the CLI and agent.
  Requests return over XPC to the app's thread-scoped handler, which uses
  the local run's permissions and refreshes grants for each request. No
  vault key or database location crosses XPC.
- Losing either peer ends the run. Outstanding approvals expire, open turns
  fail or stop, and another send opens a fresh connection and resumes the
  last recorded native session when possible. A tool may already have taken
  effect when the connection broke. Approval IDs are scoped to a single
  connection so a late answer cannot authorize a new process's request.

## Signing and review

No additional app entitlement is required. The Release app already has App
Sandbox and the [App Groups entitlement](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.application-groups)
for `group.app.lockbook`. Its child Mach name is `group.app.lockbook.harness`.
The CLI needs neither group container access nor a Mach lookup exception.
The app needs no inbound network entitlement, sandbox exception or bundled
helper. The CLI's HTTP endpoint binds only to `127.0.0.1` and is revoked on
disconnect. The app and CLI communicate exclusively over XPC.

The app, listener and every accepted session require the
[same signing team and the exact peer identifier](https://developer.apple.com/documentation/xpc/xpc_peer_requirement_create_team_identity).
Lockbook's team is `39ZS78S25U`, app identifier `app.lockbook`, CLI identifier
`app.lockbook.cli`. Apple's team check accommodates
[Store re-signing](https://developer.apple.com/documentation/technotes/tn3161-inside-code-signing-certificates/).
An ad hoc CLI cannot pair with the shipping app.

[App Review Guidelines](https://developer.apple.com/app-store/review/guidelines/)
§§2.4.5 and 2.5.2 make sandbox boundaries, external execution, background
work, packaging and updates review risks. Reviewers may view an optional
service as circumventing sandboxing or requiring another install under
§§3.2.2(x) and 4.2.3. Ask about §4.7 for third-party capabilities. Before
submission, verify provider disclosure and explicit consent for sending
personal data to AI under §5.1.2(i), distinct from project trust and tool
approvals. Show independent operation, exact setup and removal, and a
throwaway project and account. Technical success does not imply approval.

## Verification

With Xcode 26 or newer and a development identity on the app's team, run
from the repository root

```sh
LB_SIGN_IDENTITY='<identity SHA-1>' libs/lb/lb-thread/tests/xpc.sh
cargo test -p lb-thread --features service
```

Optionally set `LB_XPC_OTHER_IDENTITY` to a development identity on a second
team to test Team ID mismatches in both directions.

The script uses a test-only service name and client signing identifier,
a temporary launch agent, an in-memory vault and all three Python fixtures.
It verifies the unavailable and wrong-identity cases, the version handshake,
Git metadata, models, tools, rewinds, task output, images, stopping a turn and
restarting the CLI during an approval. It never needs vendor credentials.
Verify a Store-signed build with the released CLI and real logins in a
disposable project before distribution.
