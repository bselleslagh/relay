# Validation

The iOS suite covers:

- HTTPS-only hub addresses, pairing-code validation and the Relay Hub client: health check, pairing, token handling, type registration, uploads, the write queue, revocation and refusal messages.
- Protected checkpoints isolated by backend, server and account/device, preservation of earlier-version checkpoints, and tolerant decoding.
- History windows and rescans, the anchor and statistics-day commit order, and deletion-only batches.
- The generated catalog (units, aggregation styles, percentages), type registration, quantity, category and dietary payloads, invalid numeric values, the meal-to-HealthKit mapping and error classification.

UI tests cover server choice, onboarding, navigation, backend-specific meal logging and accessibility text sizes.

Test API responses are synthetic URLProtocol fixtures and are never sent to a real server. Test results, device logs and health-data snapshots are intentionally excluded from this repository.

## Dual-server compatibility verification — 10 November 2026

The current changes restore Open Wearables invitation pairing, token refresh, original payloads and the original 71-type quantity catalog alongside Relay Hub. Upgrade tests use injected credential stores and temporary checkpoint directories; they never access personal credentials or records.

On the Omarchy Linux server, nine compatibility tests passed using Swift 6.2: original credential decoding, backend selection, unsent checkpoint round-tripping, accepted-only anchor advancement, deletion journals, rejected receipts, pairing and token-refresh retries. The portable run compiled the actual Foundation model, receipt and pending-delivery sources. Network tests used the actual Open Wearables client with FoundationNetworking, an unused Keychain stub, and the two iOS-only URLSession configuration assignments omitted. All network responses were synthetic URLProtocol fixtures and the test container had networking disabled.

All app and test Swift files passed syntax parsing. The Xcode project includes the restored client, payload adapter, catalog resource and regression tests. The restored catalog is byte-identical to the original catalog in `eccb1f0`.

The complete iOS build, HealthKit/Keychain upgrade tests and UI tests **have not run for this change**: Xcode is unavailable on this Linux machine. Before releasing, ask me to run those checks in an authorized Mac build location, using the same bundle identifier to test a real upgrade. The existing Mac checkout and deployed Hub were not changed for this app-only work.

## Relay Hub in Rust and the desktop app

Relay Hub was rewritten in Rust (`server/`), and the desktop app (`desktop/`, Tauri v2) embeds it. `cargo test --workspace` passes 162 tests, and `cargo fmt --check` and `cargo clippy -D warnings` are clean. The tests port every behavior the 97 Python tests covered (pairing and its rate limit, sessions, OAuth 2.1 with PKCE and rotating refresh tokens, the device API, uploads, sleep and summaries, nutrition, the write queue and its races, MCP over JSON-RPC, the web UI's headers and sign-in, migrations from schema versions 1, 2 and 3) and add the desktop mode, the stdio MCP server, the Docker health check and real `git clone` and `git clone --depth 1` runs against `/agents.git`.

Parity with the Python hub was checked directly before it was removed: on databases written by either implementation, all fourteen read and queue tools returned identical results from both, stored rows and the schema matched byte for byte, idempotency fingerprints and the plugin repository's commit id are identical, and the Python hub's HTTP, OAuth and MCP responses (status codes, headers, error bodies, tool schemas) were captured and reproduced.

The release binaries were smoke-tested on Linux: `relay-hub serve` (pairing, uploads, MCP tools, cloning the plugin marketplace, `mcp-stdio`), the Docker image (healthy on a read-only root filesystem with all capabilities dropped), and the desktop app on WebKitGTK with a temporary data folder (first-run configuration, the embedded hub, the window signed in through its bootstrap cookie, `relay-desktop mcp-stdio`, clean shutdown). macOS and Windows builds run in the `Rust` workflow.

## Docker setup removed — 8 December 2026

Relay Hub now runs only in the desktop app. The Dockerfile, `compose.yaml`, `.env.example`, the CI Docker job, the `relay-hub healthcheck` command and `RELAY_HUB_MCP_TOKEN_FILE` were removed; the `relay-hub` command stays for development and maintenance. On Linux, `cargo fmt --check` and `cargo clippy --workspace --all-targets -D warnings` are clean and `cargo test --workspace` passes 180 tests, including `serve` answering `/healthz` from the real binary.

## Previous iOS and server verification

The public configuration built without warnings and passed all 35 iOS tests on iPhone 17 Pro Simulator with Xcode 27: 31 unit/integration tests and four UI tests. Tests used the example bundle identifier and did not contact a real server.

`server/tests` passed all 62 pytest tests. They cover:

- pairing codes (single use, expiry, revocation after repeated guesses, hashed storage) and token separation between MCP clients and devices;
- the optional tailnet identity allowlist and type registration;
- validation of every upload collection, including registered units, local days from time zones or offsets, and trimmed metadata;
- deletions across record kinds (with the days they affect, so the app refreshes those statistics) and daily statistics;
- data types, raw samples, sleep sessions with naps, overlapping sources and union-based minutes, workouts, nutrition totals and the food log;
- migration of a preview database that keeps pairing and the write queue;
- every write-queue transition, including a cancellation that races a write, and all MCP tools.

## End-to-end runs

Simulator runs used a local HTTPS Relay Hub and a throwaway certificate authority trusted only by that simulator. Temporary seeding code, which is not in the repository, wrote steps, heart rate, weight, sleep stages and a workout to the simulator's Health store.

Relay paired, requested access in one Health sheet, registered 128 types and uploaded everything:

- Through MCP, `get_daily_summary` returned HealthKit's step totals (7,500 and 2,000), heart rate average/min/max and active energy.
- `get_sleep` returned the night dated by wake-up day, with stages. `get_workouts` returned a 45-minute run with 450 kcal and 7.5 km. `get_samples` returned the weight.
- Deleting a step sample in Apple Health removed it on the hub, and the day's total dropped to 1,200 after the next sync.
- A meal logged with `log_meal` was saved to Apple Health as one food entry with five nutrients and acknowledged with its HealthKit IDs. It came back as a food entry whose samples carry the queue entry ID.
- Earlier runs showed that re-delivery creates no duplicate, and that cancelling a written meal removes it from Apple Health and from the hub's totals.

A final run after the second review repeated pairing, the permission sheet and a full sync against a fresh hub with the final code. Blood pressure types reported "authorization not determined" on the iOS 27 simulator even after allowing all types. Relay now lists such types as not shared instead of treating them as sync failures.

## Public configuration

The app starts without a server address. Demo mode uses an example domain and synthetic counts. Signing settings are local overrides; background-task identifiers and the Keychain service follow the configured app bundle identifier.

## Device verification

Simulator tests do not establish reliable background delivery on a physical iPhone. Validate pairing, HealthKit permissions, the first import, locked-device recovery, Wi-Fi-only behavior and network reconnection against your own Relay Hub behind Tailscale Serve.
