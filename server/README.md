# Relay Hub

Relay Hub is the self-hosted server for the Relay iPhone app. It stores the Apple Health data Relay uploads, serves it to your AI assistant over MCP and to your browser as a private web UI, and queues meals logged by the assistant or in the browser so Relay can write them back to Apple Health. Neither the assistant nor the browser touches your iPhone or Apple Health directly.

```text
AI assistant ──MCP──▶ Relay Hub ◀──upload health data / pull and acknowledge writes── Relay (iPhone) ◀──▶ Apple Health
     Browser ──web──▶ (SQLite: samples, sleep, workouts, daily statistics, write queue)
```

- **Reading:** Relay uploads every HealthKit quantity type, sleep stages, mindful sessions, stand hours, heart rate notifications, workouts and food entries. It also sends HealthKit's own daily statistics, which merge overlapping sources such as iPhone and Apple Watch, so totals are not double-counted. Deletions in Apple Health are mirrored.
- **Writing:** the assistant calls `log_meal`. On its next sync, Relay saves the meal to Apple Health as one food entry, acknowledges it, and uploads it back with the rest of your nutrition.

Relay Hub is a single Rust binary (`relay-hub`) with SQLite, the web UI and the agent plugin built in. Run it with Docker on an always-on machine, as below, or use the **[Relay Hub desktop app](../desktop/README.md)** for macOS, Windows and Linux, which runs the same hub with a menu bar icon and a guided setup for Tailscale, pairing and AI apps.

## Run it

You need Docker with Compose on an always-on machine in your tailnet.

```sh
cd server
cp .env.example .env
openssl rand -hex 32          # paste as RELAY_HUB_MCP_TOKEN in .env
chmod 600 .env
docker compose up -d --build
curl http://127.0.0.1:8787/healthz   # {"status":"ok"}
```

Compose builds from the repository root, because the hub is part of the Cargo workspace there; the image itself is a ~50 MB distroless image with only the `relay-hub` binary. Its `HEALTHCHECK` runs `relay-hub healthcheck`, so the image needs no shell, curl or Python.

Compose publishes the port on `127.0.0.1` only. Expose it to your tailnet over HTTPS with Tailscale Serve. Relay only connects over HTTPS, and Serve provides the `*.ts.net` certificate:

```sh
sudo tailscale serve --bg --https=8443 http://127.0.0.1:8787
tailscale serve status
```

Your hub address is then `https://<machine>.<tailnet>.ts.net:8443`. Use Serve, not Funnel: the hub is meant for your tailnet only. HTTPS certificates must be enabled for the tailnet.

Data lives in the `relay-hub-data` volume (`/data/relay-hub.sqlite3`). Back it up while the hub runs with `docker compose exec relay-hub relay-hub backup /data/backup.sqlite3`, which writes a consistent copy, then `docker compose cp relay-hub:/data/backup.sqlite3 .` to take it off the volume.

**Upgrading from the Python hub:** pull and run `docker compose up -d --build`. The Rust hub uses the same database schema, the same volume (owned by the same user, 10001), the same settings and the same API, so paired iPhones, web sessions, connected agents and your data carry over untouched.

### Settings

| Variable | Default | Purpose |
| --- | --- | --- |
| `RELAY_HUB_MCP_TOKEN` or `RELAY_HUB_MCP_TOKEN_FILE` | required | Bearer token for MCP clients, at least 32 characters. |
| `RELAY_HUB_TIMEZONE` | `UTC` | IANA zone for "today" and for records without a time zone of their own. |
| `RELAY_HUB_TAILSCALE_LOGINS` | empty | Optional comma-separated allowlist of Tailscale Serve identities, e.g. `you@github`. When set, every request except `/healthz` must arrive through Serve from one of these users. Serve strips client-supplied copies of the header. Requests from the host itself or from tagged devices are then refused. |
| `RELAY_HUB_PAIRING_MINUTES` | `10` | Lifetime of a pairing code. |
| `RELAY_HUB_DATABASE` | `relay-hub.sqlite3` (`/data/relay-hub.sqlite3` in the image) | The SQLite database. |
| `RELAY_HUB_HOST`, `RELAY_HUB_PORT` | `127.0.0.1`, `8787` (`0.0.0.0` in the image) | Where `relay-hub serve` listens. |
| `RELAY_HUB_PUBLISH_PORT` | `8787` | Host port bound on `127.0.0.1` by `compose.yaml`. |
| `RELAY_HUB_PUBLIC_URL` | empty | Your hub address, such as `https://<machine>.<tailnet>.ts.net:8443`. Turns on OAuth sign-in, one-click MCP install links, and the Claude Code and Codex plugin. Without it, MCP clients use the token. |

## Pair the iPhone

```sh
docker compose exec relay-hub relay-hub pair-device --name "My iPhone"
```

This prints a one-time code such as `K7QM-2XRD`. In Relay, tap **Connect your Relay Hub**, enter your hub address and the code, then choose Health access.

- The code works once and expires after 10 minutes. After 10 wrong codes within 15 minutes, every open code is revoked. Create a new one; it works immediately.
- The iPhone receives its own device token. Only its SHA-256 hash is stored on the hub. The MCP token never goes on the phone.
- List or revoke devices: `relay-hub devices`, `relay-hub revoke-device <id>`.

The first sync imports the last 30 days. Choose the last year or all history under **Settings → History** in Relay.

## Web UI

Open your hub address, `https://<machine>.<tailnet>.ts.net:8443`, in a browser on your tailnet. The web UI uses the same look as the Relay app and shows:

- **Today:** steps, active energy, exercise, resting heart rate, last night's sleep and sync freshness, with a seven-day chart and recent workouts.
- **Data:** every type Relay uploaded, grouped as in the app. Each type has daily totals or averages with their range over 7, 30 or 90 days, a table view, and its latest readings. Sleep shows each night's stages; workouts list every session.
- **Meals:** daily nutrition, the food log, and meals queued through the hub with their Apple Health status. **Log a meal** queues a meal exactly like the assistant's `log_meal`, and **Cancel** works like `cancel_entry`.
- **Hub:** sync status, the paired iPhone, connected AI apps, the meal queue and this browser's sign-in. **Connect an AI app** installs Relay Hub in Claude Code, Codex, Cursor, VS Code or any other MCP app, and lists the apps you approved.

The browser calls the same tools as an MCP client, so both always show the same numbers and follow the same rules. Health data itself only comes from Apple Health: the only thing the web UI can add is a meal, which Relay saves to Apple Health on its next sync and then uploads back with the rest of your nutrition.

Sign in with a one-time code:

```sh
docker compose exec relay-hub relay-hub web-login --name "MacBook"
```

Enter the code on the sign-in page. Like a pairing code, it works once and expires after `RELAY_HUB_PAIRING_MINUTES`; wrong guesses count toward the same limit as pairing codes.

- The browser gets its own session token in an `HttpOnly`, `Secure`, `SameSite=Strict` cookie. Only its SHA-256 hash is stored. Neither the MCP token nor a device token signs in to the web UI, and a browser session cannot use MCP or the device API.
- A session ends after 30 days without use, when you sign out, or when you revoke it: `relay-hub web-sessions`, `relay-hub revoke-web-session <id>`.
- Every page is served with a strict Content Security Policy and cannot be framed. Requests that change something must carry a header that other sites cannot send.

## Connect an AI assistant

The MCP endpoint is `https://<machine>.<tailnet>.ts.net:8443/mcp` (streamable HTTP, stateless, JSON responses). The machine running the assistant must be on your tailnet.

### Claude Code and Codex: the Relay Hub plugin

With `RELAY_HUB_PUBLIC_URL` set, open **Hub → Connect an AI app** in the web UI. **Install in Claude Code** and **Install in Codex** open the agent with the install command typed in (`claude-cli://` and `codex://` links); the page also shows the commands to paste into a terminal:

```sh
claude plugin install relay-hub --marketplace https://<machine>.<tailnet>.ts.net:8443/agents.git

codex plugin marketplace add https://<machine>.<tailnet>.ts.net:8443/agents.git
codex plugin add relay-hub@relay-hub
```

The hub serves this marketplace itself, as a read-only Git repository at `/agents.git`. Its one plugin, `relay-hub`, holds the MCP server and a `health` skill that teaches the agent to check sync freshness, prefer daily statistics, keep units, log meals safely and keep health data out of code and commits. It contains no secret.

Then sign in once: in Claude Code run `/mcp`, choose `relay-hub` and pick Authenticate; in Codex run `codex mcp login relay-hub`. Your browser opens the hub, where you approve the agent while signed in to the web UI.

- The hub is its own OAuth 2.1 authorization server: apps register themselves, use PKCE, and may only return to the computer they run on (`http://localhost` or `http://127.0.0.1` redirect URIs).
- Each approval is one grant with its own tokens. Access tokens last an hour and refresh tokens rotate on every use; only their hashes are stored. An app unused for 90 days signs in again.
- **Hub → Connect an AI app** lists connected apps and disconnects them, as do `relay-hub agents` and `relay-hub revoke-agent <id>`.

### Other MCP apps, with OAuth

On **Hub → Connect an AI app**, **Other MCP apps** provides the hub's `/mcp` URL with a copy button and ready-to-use setup for clients that sign in with OAuth:

- **Cursor:** one-click `cursor://anysphere.cursor-deeplink/mcp/install?...` button or `~/.cursor/mcp.json` (`url`). Cursor may send its web callback instead of its `localhost` one, which the hub refuses; if sign-in fails, use the token with `${env:RELAY_HUB_MCP_TOKEN}`.
- **VS Code:** one-click `vscode:mcp/install?...` button or `mcp.json` (`servers` with `"type": "http"` and `url`). The Copilot CLI reads `~/.copilot/mcp-config.json` instead; use the standard block there.
- **Gemini CLI:** `gemini mcp add --transport http --scope user relay-hub <hub>/mcp` or `~/.gemini/settings.json` (`httpUrl`), then `/mcp auth relay-hub`.
- **Windsurf:** the file that Cascade's **Open MCP config file** opens (`serverUrl`).
- **Claude Desktop:** `claude_desktop_config.json` with `npx -y mcp-remote <hub>/mcp` (Node.js 20.18.1 or later) so the connection and loopback OAuth callback stay on your tailnet computer rather than Anthropic's cloud servers. When Claude Desktop runs on the hub's own computer, no bridge is needed: `relay-hub mcp-stdio` serves MCP over stdin/stdout straight from the database (see below), and the desktop app shows that configuration for its own `relay-desktop mcp-stdio`.
- **Any other MCP app:** a standard `mcpServers` JSON block (`"type": "http"`, `url`).

### Any MCP client, with the token

Clients without OAuth, or an agent on the hub host itself (`http://127.0.0.1:8787/mcp`), send the token as `Authorization: Bearer <RELAY_HUB_MCP_TOKEN>`. Keep it in your client's secret configuration, never in a repository.

Claude Code:

```sh
claude mcp add --transport http relay-hub https://<machine>.<tailnet>.ts.net:8443/mcp \
  --header "Authorization: Bearer $RELAY_HUB_MCP_TOKEN"
```

JSON configuration (Claude Code `.mcp.json` expands `${VAR}` from the environment):

```json
{
  "mcpServers": {
    "relay-hub": {
      "type": "http",
      "url": "https://<machine>.<tailnet>.ts.net:8443/mcp",
      "headers": { "Authorization": "Bearer ${RELAY_HUB_MCP_TOKEN}" }
    }
  }
}
```

On the hub's own computer, Claude Desktop (or any stdio MCP client) can start the hub's MCP server itself, with the same tools and no token or network involved:

```json
{
  "mcpServers": {
    "relay-hub": {
      "command": "/usr/local/bin/relay-hub",
      "args": ["mcp-stdio"],
      "env": { "RELAY_HUB_DATABASE": "/path/to/relay-hub.sqlite3", "RELAY_HUB_TIMEZONE": "Europe/Brussels" }
    }
  }
}
```

Codex (`~/.codex/config.toml`):

```toml
[mcp_servers.relay-hub]
url = "https://<machine>.<tailnet>.ts.net:8443/mcp"
bearer_token_env_var = "RELAY_HUB_MCP_TOKEN"
```

### Reading tools

Types can be named by HealthKit identifier, by key (`step_count`, `heart_rate_variability_sdnn`) or by title. Date ranges are local days in `RELAY_HUB_TIMEZONE`, at most 92 days per call. Every response includes `synced_at`: when Relay last finished reading all of Apple Health.

| Tool | What it does |
| --- | --- |
| `list_data_types` | Every type with data: key, title, group, unit, aggregation, record count, first and last record, and how far daily statistics reach. |
| `get_daily_summary` | HealthKit daily statistics per day: `sum` for cumulative types (steps, active energy, distance…), `average`/`min`/`max` for the rest (heart rate, weight…). Default: every type over the last 7 days. |
| `get_samples` | Raw readings for one type, newest first, with local time and source. Up to 5,000 per call, with a `truncated` flag. |
| `get_sleep` | One summary per night, dated by wake-up day: bedtime, wake time, minutes asleep, in bed, awake and per stage, plus naps. Overlapping samples are never counted twice. When iPhone and Apple Watch overlap, the source with most recorded sleep is reported, the other is named, and time in bed can come from the other source. |
| `get_workouts` | Workouts newest first: activity, duration, active energy, distance and heart rate. Optional activity filter. |
| `get_nutrition_totals` | Daily totals per nutrient. `not_in_totals_yet` lists meals that are queued, or saved but not uploaded back yet; `removal_pending` lists cancelled meals still counted. |
| `list_food_log` | What was eaten, newest first: food entries with nutrients, source app and Relay entry IDs. |
| `get_sync_status` | When each paired iPhone last pulled and uploaded, its write permission, and queue counts. |

### Meal logging tools

| Tool | What it does |
| --- | --- |
| `log_meal` | Queue a meal: `energy_kcal`, `protein_g`, `carbohydrates_g`, `fat_g` (required); `consumed_at` (ISO 8601 with offset, default now, at most 30 days back), `name`, `meal_type` (breakfast, lunch, dinner, snack), `fiber_g`, `sugar_g`, `idempotency_key` (optional). Returns the entry and plausibility warnings, such as energy that does not match 4P+4C+9F. |
| `list_pending` | Entries Relay still has to act on: writes, plus removals after a cancellation. |
| `list_recent` | Recent entries with their Apple Health status, optionally filtered by status. |
| `cancel_entry` | Cancels an entry that never reached the phone. If Relay may already have saved it, Relay removes it from Apple Health on its next sync. |

Entry statuses: `pending` → `written`, or `failed` with an error. Relay reports `failed` only for problems that would recur, such as an invalid value; anything transient stays `pending` and is retried. `cancel_entry` produces `cancelled` before delivery. After delivery, and for failed entries, it produces `delete_requested` → `deleted`, so Relay verifies that nothing is left in Apple Health. A cancellation that races an in-flight write wins: Relay removes the samples on the next round. Removals are delivered before new writes.

Nutrient keys include their unit: `energy_kcal`, `protein_g`, `carbohydrates_g`, `fat_g`, `fiber_g`, `sugar_g` (these six are writable), plus `saturated_fat_g`, `sodium_mg`, `cholesterol_mg`, `caffeine_mg` and `water_ml`. Other dietary types (vitamins, minerals) are available through `get_daily_summary` and `get_samples`.

## How Relay writes to Apple Health

Each meal becomes one `HKCorrelationTypeIdentifierFood` entry with one quantity sample per nutrient, all at `consumed_at`. Every object carries:

- `RelayWriteID`: the queue entry ID, so samples trace back to the entry. It is also uploaded back as `write_id`.
- `HKMetadataKeySyncIdentifier` (`relay-hub.<id>` and `relay-hub.<id>.<nutrient>`) with `HKMetadataKeySyncVersion`, so a repeated save replaces instead of duplicating.
- `HKMetadataKeyFoodType` (name), `RelayMealType`, `HKMetadataKeyTimeZone` and `HKMetadataKeyWasUserEntered`.

Before saving, Relay looks for an existing entry with the same `RelayWriteID` and acknowledges that one instead. A crash between saving and acknowledging therefore never creates a duplicate. Relay requests write access only for the six writable types. If access is missing, entries stay `pending` and `get_sync_status` shows the reported access.

## Web routes

Used by the web UI. All routes are same-origin; `POST` routes require the header `X-Relay-Hub: web`.

| Route | Purpose |
| --- | --- |
| `GET /` and `GET /web/<file>` | The page and its assets, which contain no data. |
| `GET /web/api/session` | `{"signed_in"}`, plus `name`, `time_zone` and `version` when signed in. |
| `POST /web/api/sign-in` | `{"code"}` → `201` and the session cookie; `403` invalid code; `429` too many wrong codes. |
| `POST /web/api/sign-out` | Ends this browser's session. |
| `POST /web/api/tools/<tool>` | Calls one of the MCP tools above with a JSON object of arguments and returns its result. `401` without a session; `400`/`422` with `{"error"}` for invalid arguments. |
| `GET /web/api/agents` | Connected apps, the MCP address, one-click install links and client configurations, and the plugin marketplace address. |
| `POST /web/api/agents/<id>/revoke` | Disconnects an agent. |
| `GET /web/api/connect/<request>` | An agent's pending sign-in: its name and where the browser returns. `404` once answered or after 10 minutes. |
| `POST /web/api/connect/<request>` | `{"allow": true\|false}` → `{"redirect"}`, the agent's own address with a one-time code, or `access_denied`. |

With `RELAY_HUB_PUBLIC_URL` set, the hub also serves OAuth discovery (`/.well-known/oauth-authorization-server`, `/.well-known/oauth-protected-resource/mcp`), `/register`, `/authorize`, `/token` and `/revoke`, and the plugin marketplace at `/agents.git` (Git smart HTTP, fetch only).

## Device API

Used by the Relay app. All routes except `/healthz` and `/v1/pair` need `Authorization: Bearer <device token>`.

| Route | Body | Response |
| --- | --- | --- |
| `GET /healthz` | | `{"status": "ok"}` |
| `POST /v1/pair` | `{"code", "device_name"}` | `201 {"device_id", "token", "name", "time_zone"}`; `403` invalid code; `429` too many wrong codes |
| `GET /v1/device` | | `{"device_id", "name", "time_zone", "server_time", "actionable_writes"}` |
| `POST /v1/types` | `{"types": [{"id", "kind", "title", "group", "unit", "aggregation"}]}` | `{"registered", "rejected"}` |
| `POST /v1/health` | `{"batch_id", "quantities", "categories", "workouts", "meals", "deleted", "daily", "complete"}`, at most 8 MiB | `{"batch_id", "accepted": {...}, "rejected": [{"collection", "index", "reason"}], "deleted_days": {type: [day]}}` |
| `POST /v1/writes/pull` | `{"kinds": ["meal"], "write_access": {"meal": "authorized"}, "app_version"}` | `{"writes": [{"id", "kind", "action": "write"\|"delete", "revision", "created_at", "data"}]}`, removals first, then oldest first, at most 200 |
| `POST /v1/writes/{id}/ack` | `{"result": "written"\|"failed"\|"deleted", "healthkit_ids", "error"}` | `{"id", "status"}`; `409` for an impossible transition |

Relay registers its types before uploading. A quantity must use its registered unit; anything else is rejected rather than stored with a wrong meaning.

Every uploaded record shares `uuid`, `start`, `end`, `time_zone`, `utc_offset` and `source` (`name`, `bundle_id`, `device`). On top of that:

| Collection | Extra fields |
| --- | --- |
| `quantities` | `type`, `value`, `unit`, `metadata`, and for food `food_name`, `meal_type` and `write_id`. |
| `categories` | `type`, `value`, `label` (for example `rem` or `stood`), `metadata`. |
| `workouts` | `activity`, `duration_s`, `energy_kcal`, `distance_m`, `avg_heart_rate`/`min_heart_rate`/`max_heart_rate`, `events`. |
| `meals` | HealthKit food correlations: `food_name`, `meal_type`, `write_id` and their `sample_uuids`. |
| `daily` | `{"type", "date", "time_zone", "sum" \| "average", "minimum", "maximum"}`. A day sent with no values removes that day's statistic. |

Validation and storage:

- Records are validated one by one, so one bad record cannot block a page. Over-long names and metadata are shortened rather than rejected.
- Uploads are upserts by HealthKit UUID, so resending is harmless. Deleted UUIDs are hidden from every view, and `deleted_days` tells the app which days' statistics to recompute.
- A batch the hub refuses outright (HTTP 400/413/422) is skipped by the app and shown as an issue, so it cannot block other data. The app keeps pages small enough that this should not happen: 500 records, 50 workouts, at most 200 events per workout.
- Relay sends `"complete": true` once every type has been read to the end. That sets the device's sync time.
- Local days use the record's IANA time zone, else its UTC offset, else `RELAY_HUB_TIMEZONE`.

## Known limitations

- **One iPhone.** Pair a single device. Pulls are not claimed per device, so two paired devices could both save the same meal.
- **Reinstalling or re-pairing** starts a new import. Records deleted from Apple Health while Relay was disconnected stay on the hub.
- **The Tailscale allowlist** only adds protection when nothing but Tailscale Serve can reach the port. Other processes on the host could send the header themselves. Tokens are still required either way.
- **Delivery latency.** iOS decides when Relay runs in the background. Meals logged while Relay is closed may wait until the next background opportunity or until you open the app.
- **Not uploaded:** clinical records, medications, ECG waveforms, audiograms, reproductive health and symptoms, state of mind, workout routes and high-frequency workout series.

## Commands

| Command | What it does |
| --- | --- |
| `relay-hub serve` | Run the MCP endpoint, the device API and the web UI. Needs `RELAY_HUB_MCP_TOKEN`. |
| `relay-hub pair-device [--name N]` | Create a one-time code to pair the Relay app. |
| `relay-hub devices [--all]`, `relay-hub revoke-device <id>` | List and revoke paired devices. |
| `relay-hub web-login [--name N]` | Create a one-time code to sign in a browser to the web UI. |
| `relay-hub web-sessions [--all]`, `relay-hub revoke-web-session <id>` | List and sign out browsers. |
| `relay-hub agents [--all]`, `relay-hub revoke-agent <id>` | List and disconnect agents signed in with OAuth. |
| `relay-hub generate-token` | Print a random token for `RELAY_HUB_MCP_TOKEN`. |
| `relay-hub backup <file>` | Write a consistent copy of the database while the server runs. |
| `relay-hub mcp-stdio` | Serve MCP over stdin/stdout for a local client such as Claude Desktop. |
| `relay-hub healthcheck [--url U]` | Exit 0 when the local server answers `/healthz` (Docker's `HEALTHCHECK`). |

## Development

The hub is the `relay-hub` crate in the repository's Cargo workspace: a library (`relay_hub`, which the desktop app embeds) and the `relay-hub` binary. You need Rust 1.88 or later; the build needs no other system packages, because SQLite and the IANA time zone database are compiled in.

```sh
cargo test --workspace
cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings
RELAY_HUB_MCP_TOKEN=$(cargo run -q -p relay-hub -- generate-token) RELAY_HUB_DATABASE=./dev.sqlite3 cargo run -p relay-hub -- serve
```

The tests use temporary SQLite files and call the router in-process; a few start the real binary or a real server on a random local port, and one clones the plugin marketplace with `git` (skipped when Git is missing). They never contact a network service. `RelayTests/HubTests.swift` checks that the iPhone app's nutrient catalog matches `server/src/nutrients.rs`.

The web UI lives in `server/web`: plain HTML, CSS and JavaScript modules with no build step and no external requests. They are compiled into the binary, so rebuild (`cargo run`) after editing them. Sign in to a development server with `RELAY_HUB_DATABASE=./dev.sqlite3 cargo run -p relay-hub -- web-login` and open `http://127.0.0.1:8787`. `cargo run -p relay-hub --example desktop_preview` serves the dashboard as the desktop app shows it, signed in, with its setup page.

To try agent sign-in and the plugin locally, add `RELAY_HUB_PUBLIC_URL=http://127.0.0.1:8787` when you start the server; plain `http` is accepted for `localhost` and `127.0.0.1` only. The plugin's files live in `server/plugin` (the skill) and `server/src/agents.rs` (manifests and the Git repository). Their version follows their content, so agents pick up changes with `claude plugin marketplace update` or `codex plugin marketplace upgrade`.
