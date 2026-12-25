# Local development setup

Everything needed to get the full stack — server, CLI, Hub web client,
Storybook, and the C# SDK — running from a clean clone. This page is
operational only; for what the code actually does and why, see
[`avalon-docs: architecture/README.md`](https://github.com/avalon-initiative/avalon-docs/blob/main/architecture/README.md) (linked from each section below, not
repeated here).

## Prerequisites

- **Rust** (stable toolchain; no `rust-toolchain.toml` pins a specific
  version, workspace edition is 2021) — `cargo`, `rustc`.
- **Docker** with the `docker compose` CLI plugin — used only to run
  Postgres locally; the app itself runs natively via `make start`.
- **Node.js and npm** only if you also work on the Hub applications, which live in
  [`avalon-hub`](https://github.com/avalon-initiative/avalon-hub) and have their own setup there.

None of these are enforced by a version-lock file in the repo today; if you
hit a version-specific build failure, it's worth ticketing so a pin can be
added.

## 1. Postgres

```bash
docker compose up -d
```

Starts a single `postgres` container (see `docker-compose.yml`) with the
`avalon` role, password, and database already created via the image's
standard `POSTGRES_USER`/`POSTGRES_PASSWORD`/`POSTGRES_DB` env vars, exposed
on the default port `5432`, backed by a named volume so data survives a
restart.

**It worked if:** `docker compose ps` shows `avalon-postgres` as `healthy`.

## 2. Environment

```bash
cp .env.compose.example .env
```

`.env.compose.example` is pre-filled with values that match
`docker-compose.yml` exactly (`DATABASE_URL=postgres://avalon:avalon@localhost:5432/avalon`,
plus the WebAuthn/network settings needed to boot) — no hand-editing needed
for this path. `.env.example` is the fuller, commented reference for every
variable the server reads (settlement signing key, recovery delay, retention
tier, ...) if you need to point at a different Postgres or change a default.

## 3. Migrate

```bash
make migrate
```

Applies every migration under `crates/server/db/migrations/` in order.

**It worked if:** the command exits 0 with no error; there's no separate
"list migrations" target, but `make db-reset` (drops and recreates the
schema, then reapplies everything — see below) is the fastest way to confirm
the full set applies cleanly from empty.

## 4. Start the server

```bash
make start
make status
```

`make start` runs `avalon-server` in the background; pid and logs live under
`_running/` (`_running/pids/avalon-server.pid`, `_running/logs/avalon-server.log`
— tail the log file if something doesn't come up). `make status` reports
whether it's running. `make stop` stops it, `make restart` does both.

**It worked if:** `make status` prints `running (pid ...)` and
`_running/logs/avalon-server.log` shows the server bound to
`AVALON_SERVER_ADDR` (`127.0.0.1:8080` by default) with no error.

## 5. Create an identity and inspect the ledger

```bash
make create-identity
make inspect-ledger
```

`make create-identity` registers a new self-custodied identity via
`avalon-cli` (a WebAuthn passkey ceremony plus its own Ed25519 signing key —
see [`avalon-docs: protocol/identity.md`](https://github.com/avalon-initiative/avalon-docs/blob/main/protocol/identity.md)).
`make inspect-ledger` pretty-prints the hash-chained settlement ledger
(`make inspect-ledger-full` includes each entry's payload).

**It worked if:** `make inspect-ledger` shows an `identity.created` entry for
the identity you just created, with `issuer = identity:<id>:self:created`.
`make outbox-status` should show zero pending entries once the outbox worker
has caught up — identity creation and its ledger entry are committed
atomically via an outbox pattern (see
[`avalon-docs: architecture/settlement.md`](https://github.com/avalon-initiative/avalon-docs/blob/main/architecture/settlement.md)).

To log back in with an identity `create-identity` already saved locally:

```bash
make login IDENTITY_ID=<uuid>
```

## 6. Hub applications

The Hub web app and the desktop/mobile app are in
[`avalon-hub`](https://github.com/avalon-initiative/avalon-hub); its README covers installing, running against this
server, and releasing. To point a Hub at the server you started in step 4, set
`VITE_AVALON_SERVER_URL` to the address `AVALON_SERVER_ADDR` binds, and make sure
`AVALON_WEBAUTHN_ORIGIN` and `AVALON_HUB_ORIGIN` in this repo's `.env` match the origin the
Hub is served from (`http://localhost:5173` by default).

The shared component library is in
[`avalon-common-ui`](https://github.com/avalon-initiative/avalon-common-ui) and is
installed as `@avalon-initiative/common-ui`; run its Storybook from that repository.

## 7. SDKs

The Rust, C# and TypeScript SDKs live in
[`avalon-sdks`](https://github.com/avalon-initiative/avalon-sdks) and are built and
tested from that repository; its README covers the toolchains.

## Everything at once

```bash
make check-all
```

Runs the Rust `check` target (fmt-check + lint + test + OpenAPI freshness + the
trust-anchors README check), the closest single local approximation of what CI runs.

## Resetting and live tests

```bash
make db-reset     # drop + recreate the public schema, reapply all migrations
make test-live    # the --ignored suite against private, isolated servers
```

`make test-live` runs the tests that are `#[ignore]`d by default because
they need a real server and database — a real WebAuthn ceremony over HTTP,
not a mock. It runs `scripts/live-tests.sh`, which reads `DATABASE_URL` and
the signing keys from `.env` (or `AVALON_ENV_FILE`), builds `avalon-server`,
then for each group starts its own `avalon-server` processes on
`127.0.0.1` (ports from `LIVE_PORT_BASE`, default 18000). Every process uses
its own throwaway Postgres schema, dropped afterwards, and has no bootstrap
or mirror peers beyond the ones a group wires between its own processes. It
does not need `make start`, and it never announces anything to a running node.

Groups: `core` (every test file that needs only one plain server),
`relay` (two DHT-enabled nodes plus one poll-only mirror: realtime relay and
reconnect, chat replication, mirror push, identity locator, node discovery),
`own-shard`, `cross-shard-login`, `aggregator`, `internal-role`,
`gateway-only`, `realtime-proxy`, `remote-settlement`, `remote-submit`,
`settlement-only` and `topology` (three nodes: neighbors versus known peers,
measured latency, mirror sources). Run a subset with `make test-live GROUPS="relay core"`,
narrow `core` with `LIVE_ONLY="mirror_watcher"`, pass a test-name filter with
`LIVE_TEST_ARGS=...`, and keep the schemas for inspection with
`LIVE_KEEP_SCHEMAS=1`. Server logs and per-test output are kept under
`$TMPDIR/avalon-live-tests-<pid>/`.

`make test-live-raw` is the bare `cargo test --workspace -- --ignored`
against whatever `AVALON_SERVER_URL` points at. The multi-process tests
(`realtime_*`, `mirror_push`, `chat_replication`, `remote_*`,
`settlement_only`, `gateway_only_deployment`, `internal_role_protocol`,
`cross_shard*`, `cross_node_login_*`, `identity_locator`) fail there unless
their extra processes and environment variables are set up by hand as each
test file's module comment describes. `nodes.rs` refuses a non-loopback
target because it announces made-up peers that the target would gossip on.
`milestone_1_three_node` targets the real dev fleet and is skipped unless
`AVALON_FLEET_TEST=1`.

The multi-process test files that create their own schema
(`internal_role_protocol`, `gateway_only_deployment`, `realtime_proxy`) apply
migrations to it with the current checksums; a schema left over from before a
migration file was edited reports "migration N was previously applied but has
been modified". Drop the schema (the script does this itself) rather than
editing the migration.

### Load tests

```bash
make load-test                                   # smoke scale, every scenario, seconds
LOAD_SCALE=full LOAD_REPEAT=3 make load-test     # a real run, several minutes per pass
make load-test SCENARIOS="flood-public sustained"
```

`scripts/load-tests.sh` starts its own `avalon-server` processes the same way
`scripts/live-tests.sh` does (shared helpers in `scripts/lib/harness.sh`:
`127.0.0.1`, one throwaway schema per scenario dropped afterwards, no
bootstrap peers unless the scenario builds its own mesh) and drives them with
`crates/loadtest`, a small Rust load generator. The generator refuses any
target that is not a loopback address (`LOADTEST_ALLOW_NON_LOOPBACK=1`
overrides that check), so it cannot be pointed at a running node or a peer.
Each scenario prints `METRIC` lines, `CHECK PASS/FAIL` lines and a `RESULT`
json line; the script exits non-zero if any check failed.

Environment: `LOAD_SCALE` (`smoke` default, or `full`), `LOAD_REPEAT` (repeat
the selected scenarios, for ranges on a noisy machine), `LOAD_PORT_BASE`
(default 19900; give parallel runs different bases), `LOAD_JSON` (append the
`RESULT` lines to a file), `LOAD_KEEP_SCHEMAS=1`, `LOAD_PROFILE=release`
(uses `target/release` binaries, build them first with
`cargo build --release -p avalon-server -p avalon-loadtest`) and
`AVALON_ENV_FILE`. Scenarios: `flood-public`, `flood-auth-principal`,
`flood-auth-ip`, `many-identities`, `announce-source`, `announce-cap`,
`announce-strict`, `mesh`, `concurrency`, `db-pool`, `db-pool-reads`,
`db-pool-writes`, `db-pool-large`, `slow-conn`, `oversized`, `sustained`. The
measured results and their interpretation are in
`avalon-docs/architecture/scalability.md`. CI runs the smoke
scale in a separate `load-smoke` job with a Postgres service container.

### `.env` loading in tests and live-verification code

Every `--ignored` live test, plus `crates/server/src/outbox.rs` and
`crates/server/src/mirror_watcher.rs`'s own test modules, load `.env`
through `avalon_devenv::load()` (`crates/devenv`) rather than
`dotenvy::dotenv()` directly. `dotenvy::dotenv()` searches *upward from the
process's current working directory* for a `.env` file — run from inside a
git worktree with no `.env` of its own, that search walks past the
worktree root and silently loads whatever `.env` it finds further up
(e.g. the main checkout's, with real infrastructure values). `avalon_devenv::load()`
instead resolves the workspace root deterministically from
`env!("CARGO_MANIFEST_DIR")` at compile time and loads `.env` from exactly
that path — so a worktree with no `.env` of its own gets no `.env` at all,
never someone else's.

`crates/server/src/main.rs`, `crates/server/src/bin/migrate.rs`, and
`crates/cli/src/main.rs` use the same helper, for the same reason: nothing
in this repo's own docs or `Makefile` targets relies on running those
binaries from a subdirectory and having them find an ancestor `.env`, so
there was no real workflow to preserve by keeping the ancestor search, only
the same footgun in production entry points too.

## Tearing down

```bash
make stop            # stop avalon-server
docker compose down   # stop and remove the Postgres container (add -v to also drop the volume/data)
```

## Logs and run state

Everything `make start` produces lives under `_running/` at the repo root
(gitignored): `_running/pids/avalon-server.pid` and
`_running/logs/avalon-server.log`. `make clean` removes it along with Rust
build artifacts; `make clean-all` also removes `node_modules`, JS build
output, and the C# `bin`/`obj` directories.

`avalon-server` logs via `tracing` — every line in
`_running/logs/avalon-server.log` (or stdout/stderr if you run the binary
directly) goes through it. Each HTTP request logs one line at `info` with
its request id, method, path (never the query), status and latency, and
every 5xx also leaves a line at `error`. An API error logs its cause under
the same request id, a 5xx at `error` and a 4xx at `debug`; an answer with
no such cause, like a rate limiter's 429, has only the request line.
`POST /nodes/log-level` changes the filter at runtime. Two env vars control
logging, both read at startup (no rebuild needed to change either):

- `RUST_LOG` — standard `tracing-subscriber` env-filter syntax, e.g.
  `RUST_LOG=debug` or `RUST_LOG=avalon_server=debug,tower_http=info` to
  raise this crate's own verbosity without drowning in dependency noise.
  Defaults to `info` if unset, `tower_http` included: it writes the
  per-request line, inside a span (request id, method, path) that comes
  from `avalon_server`.
- `AVALON_LOG_FORMAT=json` — switches from the default human-readable
  (colored, dev-friendly) format to one JSON object per line, the shape a
  log aggregator (Grafana/Loki, Datadog, CloudWatch, etc.) expects. Leave
  unset for local development; set it in any deployment that ships logs
  somewhere.

### Structured fields, not just message text

Log lines for events worth alerting on (equivocation detection being the
sharpest example — see
[`equivocation-response.md`](../projects/backend-server/for-maintainers/equivocation-response.md)) carry their own
data as `tracing` fields (`network_id`, `tree_size`, `event`, ...), not
folded into the message string — with `AVALON_LOG_FORMAT=json`, those
become real top-level JSON keys, not something an aggregator has to regex
out of prose. A stable `event` field (e.g. `event = "equivocation_detected"`)
is the intended thing to alert on — the message text next to it is free to
get reworded later without breaking an alert rule built against the field.
This repo doesn't ship any alerting/paging integration itself, deliberately
out of scope — the fields exist so a hoster who forwards
`avalon-server`'s logs to their own aggregator can build one there.

### Sharing logs when filing an issue

Never paste raw log text straight into a filed GitHub issue — it may still
carry ANSI color codes from the human-readable format, and worse, it can
easily contain a real secret that ended up in a log line (a `DATABASE_URL`,
a signing key, a bearer token). Run `avalon logs export` first:

```bash
avalon logs export                              # _running/logs/avalon-server.log, whole file
avalon logs export --tail 200                    # just the last 200 lines
avalon logs export --since 2026-01-01T00:00:00Z  # only lines from that point on
avalon logs export --file /path/to/other.log
```

It strips ANSI codes, redacts known-sensitive values (the literal value of
any secret-shaped env var — `DATABASE_URL`,
`AVALON_SETTLEMENT_SIGNING_KEY`, `AVALON_SETTLEMENT_SUBMIT_KEY`,
`AVALON_ADMIN_TOKEN`, `AVALON_INTERNAL_ROLE_KEY`,
`AVALON_MANAGED_HOSTING_VERIFY_KEY` — that happens to be set in the
exporting shell's own environment, plus a shape-based fallback for
`postgres://user:pass@...` credentials and `Bearer <token>` headers that
didn't have a matching env var set), and normalizes the output to one
line-delimited JSON object per line regardless of source format — the
attachment a maintainer gets always has the same shape. Redaction is
best-effort, not a guarantee: it only catches what it's specifically built
to recognize, so still skim the output before attaching it anywhere.
