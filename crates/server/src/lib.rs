#[cfg(test)]
pub(crate) mod test_env {
    //! Serializes unit tests that mutate process-global environment variables.
    use std::sync::{Mutex, MutexGuard};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Hold the returned guard for the whole test body.
    pub(crate) fn guard() -> MutexGuard<'static, ()> {
        ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
pub(crate) mod test_logs {
    //! Captures what a test logs, as the JSON lines `AVALON_LOG_FORMAT=json` prints.
    use std::io::{self, Write};
    use std::sync::{Arc, Mutex, OnceLock};

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl Write for Buffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("log buffer lock").write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// What the current thread has logged since [`capture`], until this is dropped.
    pub(crate) struct CapturedLogs {
        buffer: Buffer,
        _default: tracing::subscriber::DefaultGuard,
    }

    impl CapturedLogs {
        pub(crate) fn lines(&self) -> Vec<serde_json::Value> {
            let bytes = self.buffer.0.lock().expect("log buffer lock").clone();
            bytes
                .split(|b| *b == b'\n')
                .filter(|line| !line.is_empty())
                .map(|line| serde_json::from_slice(line).expect("a JSON log line"))
                .collect()
        }

        /// The lines at `level` (`"ERROR"`, `"DEBUG"`, ...).
        pub(crate) fn at_level(&self, level: &str) -> Vec<serde_json::Value> {
            let mut lines = self.lines();
            lines.retain(|line| line["level"] == level);
            lines
        }
    }

    /// Captures this thread's logs under `filter`, a `RUST_LOG`-style string.
    pub(crate) fn capture(filter: &str) -> CapturedLogs {
        // With a single dispatcher alive, tracing caches a callsite another thread hits first as "never".
        static SECOND_DISPATCH: OnceLock<tracing::Dispatch> = OnceLock::new();
        SECOND_DISPATCH.get_or_init(|| tracing::Dispatch::new(tracing_subscriber::registry()));

        let buffer = Buffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
            .with_writer(move || writer.clone())
            .finish();
        CapturedLogs {
            buffer,
            _default: tracing::subscriber::set_default(subscriber),
        }
    }
}

pub mod achievements;
pub mod admin;
pub mod attestations;
pub mod auth;
pub mod author_cosign_gather;
pub mod authz;
pub mod backing_services;
pub mod blocks;
#[cfg(feature = "bundled-postgres")]
pub mod bundled_postgres;
pub mod bundled_prereq;
pub mod channels;
pub mod chat;
pub mod chat_replication;
pub mod cli_args;
pub mod connections;
pub mod continuation;
pub mod conversations;
pub mod core_author_guard;
pub mod cosign_gather;
pub mod cosign_verify;
pub mod cross_node_login;
pub mod cross_shard;
pub mod cross_shard_fetch;
pub mod device_pairing;
pub mod devices;
pub mod dht;
pub mod discovery;
pub mod equivocation;
pub mod error;
pub mod friends;
pub mod guild_events;
pub mod guild_messages;
pub mod guilds;
pub mod handlers;
pub mod idempotency;
pub mod identity_chain;
pub mod identity_locator;
pub mod integrator_data;
pub mod integrator_schema_mappings;
pub mod integrator_schemas;
pub mod integrators;
pub mod interest;
pub mod internal_role;
pub mod issuer_registration;
pub(crate) mod json_nul;
pub mod known_list;
pub(crate) mod log_throttle;
pub mod migrate;
pub mod mirror_push;
pub mod mirror_watcher;
pub mod mirrored_shard_keys;
pub mod name_claims;
pub mod neighbors;
pub mod network_coordinates;
pub mod node_auth;
pub mod node_http;
pub mod node_keys;
pub mod nodes;
pub mod op_trace;
pub mod openapi;
pub mod outbound_policy;
pub mod outbox;
pub mod overlay_routing;
pub mod passkeys;
pub mod peer_admission;
pub mod peer_paths;
pub mod presence;
pub mod principal_limits;
pub mod proto_schema;
pub mod reachability;
pub mod realtime_proxy;
pub mod realtime_relay;
pub mod rebuild;
pub mod recognitions;
pub mod recovery;
pub mod redis_limits;
pub mod registry;
pub mod relay;
pub mod relay_resilience;
pub mod replica;
pub mod replication;
pub(crate) mod request_log;
pub mod resources;
pub mod retention;
pub mod rollback;
pub mod run;
pub mod self_certifying_keys;
pub mod serve;
pub mod sessions;
pub mod settlement;
pub mod shutdown;
pub mod signature_gate;
pub mod state;
pub mod topology;
pub mod topology_access;
pub mod topology_limits;
pub mod topology_probe;
pub mod topology_trace;
pub mod transport_stats;
pub mod trusted_proxies;
pub mod version;
pub mod visibility;
pub mod witness_cosign;
pub mod witness_refresh;

use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderValue, Method, StatusCode};
use axum::routing::{delete, get, patch, post, put};
use axum::Router;
use state::AppState;
use tower::limit::ConcurrencyLimitLayer;
use tower_governor::governor::GovernorConfigBuilder;
use tower_governor::GovernorLayer;
use tower_http::cors::CorsLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::{DefaultOnResponse, TraceLayer};

/// The Hub (and any other browser client) is a different origin than
/// `avalon-server` by construction (Hub is a client, never
/// bundled with the backend), so every browser request here is
/// cross-origin and needs an explicit CORS grant or the browser blocks it
/// before the request is even sent. Origin is configurable via
/// `AVALON_HUB_ORIGIN` (comma-separated for more than one) since it varies
/// per deployment; defaults to the Hub's Vite dev server for local dev.
fn cors_layer_from_env() -> CorsLayer {
    let origins =
        std::env::var("AVALON_HUB_ORIGIN").unwrap_or_else(|_| "http://localhost:5173".to_string());
    let allowed: Vec<HeaderValue> = origins
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse()
                .unwrap_or_else(|_| panic!("AVALON_HUB_ORIGIN contains an invalid origin: {s}"))
        })
        .collect();

    CorsLayer::new()
        .allow_origin(allowed)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ])
        .allow_headers([
            axum::http::header::CONTENT_TYPE,
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderName::from_static(op_trace::TRACE_HEADER),
        ])
        .expose_headers([axum::http::HeaderName::from_static(op_trace::HOPS_HEADER)])
}

/// Issue #363, implementing #287's decision: hoster-configurable resource
/// limits, every one defaulted so an unconfigured node behaves exactly as
/// it always has — never "unlimited", never "fails to start".
const DEFAULT_MAX_CONCURRENT_REQUESTS: usize = 256;
const DEFAULT_RATE_LIMIT_PER_MINUTE: u64 = 3000;

pub(crate) fn max_concurrent_requests_from_env() -> usize {
    std::env::var("AVALON_MAX_CONCURRENT_REQUESTS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_MAX_CONCURRENT_REQUESTS)
}

pub(crate) fn rate_limit_per_minute_from_env() -> u64 {
    std::env::var("AVALON_RATE_LIMIT_PER_MINUTE")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_RATE_LIMIT_PER_MINUTE)
}

/// Matches hyper's own default once a timer is configured.
const DEFAULT_HEADER_READ_TIMEOUT_SECS: u64 = 30;
/// Bounds request body read plus handler processing; WebSocket upgrades
/// return immediately and are unaffected.
const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 30;
const DEFAULT_MAX_BODY_BYTES: usize = 2 * 1024 * 1024;
/// Node-coordination routes carry small, shape-fixed JSON, never arbitrary
/// user content.
const DEFAULT_NODE_COORDINATION_MAX_BODY_BYTES: usize = 256 * 1024;

/// `pub`, not `pub(crate)`: `crate::serve` is called from `main.rs`, a
/// separate crate, to configure hyper's connection builder directly.
pub fn header_read_timeout_from_env() -> std::time::Duration {
    let secs = std::env::var("AVALON_HTTP_HEADER_READ_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_HEADER_READ_TIMEOUT_SECS);
    std::time::Duration::from_secs(secs)
}

pub(crate) fn request_timeout_from_env() -> std::time::Duration {
    let secs = std::env::var("AVALON_HTTP_REQUEST_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_REQUEST_TIMEOUT_SECS);
    std::time::Duration::from_secs(secs)
}

pub(crate) fn max_body_bytes_from_env() -> usize {
    std::env::var("AVALON_HTTP_MAX_BODY_BYTES")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_MAX_BODY_BYTES)
}

pub(crate) fn node_coordination_max_body_bytes_from_env() -> usize {
    std::env::var("AVALON_NODE_COORDINATION_MAX_BODY_BYTES")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_NODE_COORDINATION_MAX_BODY_BYTES)
}

/// Route-level override for node-coordination routes — see
/// `crate::topology_access` for the `/nodes/probe`/`/nodes/trace` uses.
pub(crate) fn node_coordination_body_limit() -> DefaultBodyLimit {
    DefaultBodyLimit::max(node_coordination_max_body_bytes_from_env())
}

/// `redis_limiter` is `Some` only when `AVALON_REDIS_URL` is configured —
/// built by the caller (`main.rs`), since connecting to
/// Redis is async and this function isn't. `None` (the default) keeps
/// every layer below exactly as it's always been; see
/// `crate::redis_limits`'s own module doc comment for what changes when
/// it's `Some`.
///
/// The full router — every Gateway-facing route (identity/auth, social,
/// guilds, achievements, integrations) plus the Settlement (`/ledger/*`)
/// and node-mesh (`/nodes/*`) surface. This is what every roles
/// configuration other than a genuinely standalone Settlement node gets —
/// `combined` (the default) is unchanged from before this
/// change. See [`router_settlement_only`] for the reduced surface a
/// Settlement-only process serves instead.
pub fn router(state: AppState, redis_limiter: Option<redis_limits::RedisLimiterState>) -> Router {
    apply_common_layers(
        op_trace::mount(full_routes(state.clone()), state),
        redis_limiter,
    )
}

/// The node-credential check for this node, shared by every route that needs one.
fn node_auth_for(state: &AppState) -> node_auth::NodeAuth {
    node_auth::NodeAuth::new(
        state.peers.clone(),
        state.chain.network_id(),
        state.own_libp2p_peer_id.as_deref(),
        state::http_only(state.own_base_url.as_deref()),
    )
}

/// Layer that requires a node credential on one route, bounding its body to `max_body_bytes`.
fn node_auth_layer(
    auth: &node_auth::NodeAuth,
    max_body_bytes: usize,
) -> impl tower::Layer<
    axum::routing::Route,
    Service = impl tower::Service<
        axum::extract::Request,
        Response = axum::response::Response,
        Error = std::convert::Infallible,
        Future = impl Send,
    > + Clone
                  + Send
                  + Sync
                  + 'static,
> + Clone
       + Send
       + Sync
       + 'static {
    axum::middleware::from_fn_with_state(auth.route(max_body_bytes), node_auth::require_node_auth)
}

/// The route table a genuinely standalone Settlement node
/// serves — `/ledger/*` (read+write, `crate::settlement`), `/nodes/*`
/// (peer discovery, status, admin log-level — node-mesh plumbing, not
/// Gateway-facing) and `/mirror/notify` (push-based mirror-sync wake).
/// Deliberately excludes every WebAuthn/session/social/guild/achievement
/// route, plus `/nodes/relay` and `/nodes/replicate-chat` (both
/// presence/chat-relay concepts with no meaning on a node with no local
/// Gateway traffic) and `/internal/indexer/*` (Indexer role, its own
/// concern, not Settlement's). A request to any route this table doesn't
/// define gets axum's ordinary 404, not a panic or a route that happens to
/// work — see `crates/server/tests/settlement_only.rs` for the live check.
pub fn router_settlement_only(
    state: AppState,
    redis_limiter: Option<redis_limits::RedisLimiterState>,
) -> Router {
    apply_common_layers(
        op_trace::mount(settlement_only_routes(state.clone()), state),
        redis_limiter,
    )
}

/// The tail every router variant shares: tracing, CORS, and the
/// concurrency/rate-limit layer pair (in-process or Redis-backed,
/// depending on `redis_limiter`). Factored out of
/// [`router`]/[`router_settlement_only`] so a Settlement-only process gets
/// exactly the same operational posture (rate limits, request tracing,
/// CORS) as the combined binary, not a stripped-down one.
fn apply_common_layers(
    router: Router,
    redis_limiter: Option<redis_limits::RedisLimiterState>,
) -> Router {
    // Explicit default request-body limit (`crate::max_body_bytes_from_env`)
    // in place of axum's implicit 2 MiB — routes that need a smaller ceiling
    // (`crate::node_coordination_max_body_bytes_from_env`) override it with
    // their own `DefaultBodyLimit::max(...)` layer at the route level.
    let router = router.layer(axum::middleware::from_fn(json_nul::reject_nul));
    let router = router.layer(DefaultBodyLimit::max(max_body_bytes_from_env()));

    // Bounds request-body read plus handler processing; a WebSocket upgrade
    // handler returns almost immediately (the socket itself moves to a
    // spawned task), so live `/ws/*` connections are unaffected.
    let router = router.layer(TimeoutLayer::with_status_code(
        StatusCode::REQUEST_TIMEOUT,
        request_timeout_from_env(),
    ));

    let max_concurrent_requests = max_concurrent_requests_from_env();
    let rate_limit_per_minute = rate_limit_per_minute_from_env();
    let governor_config = GovernorConfigBuilder::default()
        .period(std::time::Duration::from_secs_f64(
            60.0 / rate_limit_per_minute as f64,
        ))
        .burst_size(rate_limit_per_minute as u32)
        .key_extractor(trusted_proxies::ClientIpKeyExtractor {
            proxies: std::sync::Arc::new(trusted_proxies::TrustedProxies::from_env()),
        })
        .finish()
        .expect("per_minute is always > 0, so period/burst_size are always non-zero");

    // Issue #545: `AVALON_REDIS_URL` swaps both resource-limit layers for
    // their Redis-backed equivalents (`crate::redis_limits`) — per-hoster
    // shared state across that operator's own processes, never network-
    // wide. Unset (the default), the in-process layers below are
    // unchanged from #363.
    let limited = match redis_limiter {
        Some(limiter) => router
            // Concurrency first, same relative order the in-process
            // layers already use below.
            .layer(axum::middleware::from_fn_with_state(
                limiter.clone(),
                redis_limits::concurrency_middleware,
            ))
            .layer(axum::middleware::from_fn_with_state(
                limiter,
                redis_limits::rate_limit_middleware,
            )),
        None => router
            // Issue #363: concurrency backpressures (bounded wait), never
            // silently drops a request without a response.
            .layer(ConcurrencyLimitLayer::new(max_concurrent_requests))
            // Issue #363: per-key GCRA rate limit, 429 + Retry-After past
            // the configured per-IP ceiling, keyed by the derived client address.
            .layer(GovernorLayer::new(governor_config)),
    };

    // Tracing and CORS wrap the limiters so a 429/503 they produce still
    // carries CORS headers — otherwise the browser reports a limited
    // request as an opaque network failure instead of a readable status.
    let trace = TraceLayer::new_for_http()
        .make_span_with(request_log::request_span)
        .on_response(DefaultOnResponse::new().level(tracing::Level::INFO));
    topology_access::apply_cors(limited.layer(trace), cors_layer_from_env())
}

/// Issue #664: the reduced route table for a genuinely standalone
/// Settlement node — see [`router_settlement_only`]'s own doc comment for
/// what's in/out and why.
fn settlement_only_routes(state: AppState) -> Router {
    let node_auth = node_auth_for(&state);
    Router::new()
        // Issue #211: public, unauthenticated mirror-facing transparency-log
        // reads.
        .route("/ledger/sth/latest", get(settlement::latest_sth))
        .route("/ledger/sth/{tree_size}", get(settlement::sth_at_tree_size))
        .route(
            "/ledger/proof/consistency",
            get(settlement::consistency_proof),
        )
        .route("/ledger/proof/inclusion", get(settlement::inclusion_proof))
        // Issue #299: bulk entry content, the read path a mirror needs.
        .route("/ledger/entries", get(settlement::list_entries))
        // Issue #313: node-to-node, bearer-authenticated write path.
        .route("/ledger/submit", post(settlement::submit_ledger_batch))
        // Issue #531: managed-hosting two-phase remote signing.
        .route("/ledger/prepare-batch", post(settlement::prepare_batch))
        .route("/ledger/finalize-batch", post(settlement::finalize_batch))
        // Issue #529: cross-shard root.
        .route(
            "/ledger/cross-shard-root",
            get(cross_shard::cross_shard_root),
        )
        // Issue #1192: per-owner shard family head.
        .route("/ledger/shard-family", get(cross_shard::shard_family))
        // Issue #526: forwarding-node discovery hint.
        .route(
            "/ledger/remote-submit-status",
            get(settlement::remote_submit_status),
        )
        // Issue #569: archive-confirmation gating's own read.
        .route("/ledger/mirror-progress", get(settlement::mirror_progress))
        // Issue #362: node-to-node peer discovery — no auth, same public
        // posture as the `/ledger/*` block above.
        .route(
            "/nodes/announce",
            post(nodes::announce).layer(node_coordination_body_limit()),
        )
        .route("/nodes/peers", get(nodes::list_peers))
        .route("/nodes/status", get(nodes::status))
        .route("/nodes/discover", get(nodes::discover))
        // Issue #658: hoster-only runtime log-level control.
        .route(
            "/nodes/log-level",
            get(admin::get_log_level)
                .post(admin::set_log_level)
                .layer(node_coordination_body_limit()),
        )
        // Issue #596: push-based mirror-sync notification.
        .route(
            "/mirror/notify",
            post(mirror_push::notify).layer(node_auth_layer(
                &node_auth,
                node_auth::MIRROR_NOTIFY_MAX_BODY_BYTES,
            )),
        )
        .merge(topology_access::mount(Router::new()))
        .with_state(state)
}

fn full_routes(state: AppState) -> Router {
    let node_auth = node_auth_for(&state);
    Router::new()
        .route("/identities/register/start", post(handlers::register_start))
        .route(
            "/identities/register/finish",
            post(handlers::register_finish),
        )
        .route("/sessions/start", post(handlers::session_start))
        .route("/sessions/finish", post(handlers::session_finish))
        .route("/sessions/logout", post(sessions::logout))
        .route("/me/sessions", get(sessions::list_sessions))
        .route("/me/sessions/{id}/revoke", post(sessions::revoke_session))
        // Issue #307: cross-device pairing, bootstrapping a session for a
        // client with no WebAuthn surface at all — see
        // `crate::device_pairing`'s module docs.
        .route("/auth/device/start", post(device_pairing::start_pairing))
        .route("/auth/device/poll", post(device_pairing::poll_pairing))
        .route(
            "/auth/device/approve",
            post(device_pairing::approve_pairing),
        )
        .route("/auth/device/deny", post(device_pairing::deny_pairing))
        // Epic #623, issue #634: cross-node login — see
        // `crate::cross_node_login`'s module docs.
        .route("/auth/cross-node/start", post(cross_node_login::start))
        .route("/auth/cross-node/poll", post(cross_node_login::poll))
        .route("/auth/cross-node/submit", post(cross_node_login::submit))
        .route("/auth/cross-node/deny", post(cross_node_login::deny))
        // Epic #623, issue #639's own gap: an approval screen needs to
        // read a pending request's context before deciding — see
        // `crate::cross_node_login::lookup`'s own doc comment.
        .route("/auth/cross-node/lookup", get(cross_node_login::lookup))
        .route("/me", get(handlers::me).patch(handlers::update_profile))
        .route("/me/history", get(handlers::my_history))
        .route("/me/achievements", get(attestations::list_my_achievements))
        .route(
            "/me/guild-announcements",
            get(guild_messages::list_my_guild_announcements),
        )
        .route("/identities/profiles", get(handlers::list_profiles))
        .route(
            "/identities/{id}/profile",
            get(handlers::get_identity_profile),
        )
        // Epic #623, issue #635: identity locator — see
        // `crate::identity_locator`'s module docs.
        .route(
            "/identities/{id}/locations",
            get(identity_locator::get_locations),
        )
        .route("/me/presence", put(presence::update_my_presence))
        .route(
            "/presence/{identity_id}",
            put(presence::update_integrator_presence),
        )
        .route("/presence", get(presence::get_presence))
        .route("/ws/presence", get(presence::presence_ws))
        .route("/ws/messages", get(chat::chat_ws))
        .route(
            "/friends/requests",
            get(friends::list_friend_requests).post(friends::create_friend_request),
        )
        .route(
            "/friends/requests/{id}/accept",
            post(friends::accept_friend_request),
        )
        .route(
            "/friends/requests/{id}",
            delete(friends::decline_or_withdraw_friend_request),
        )
        .route("/friends", get(friends::list_friends))
        .route("/friends/{identity_id}", delete(friends::remove_friend))
        .route("/friends/handle/{handle}", get(friends::resolve_handle))
        .route("/people/discover", get(discovery::discover_people))
        .route("/identities/search", get(discovery::search_identities))
        .route(
            "/blocks",
            get(blocks::list_blocks).post(blocks::create_block),
        )
        .route("/blocks/{identity_id}", delete(blocks::remove_block))
        .route(
            "/conversations",
            get(conversations::list_my_conversations).post(conversations::create_conversation),
        )
        .route(
            "/conversations/{id}/messages",
            get(conversations::list_messages).post(conversations::send_message),
        )
        .route(
            "/me/devices/grants",
            get(devices::list_device_grants).post(devices::request_device_grant),
        )
        .route("/me/devices/grants/{id}", get(devices::get_device_grant))
        .route(
            "/me/devices/grants/{id}/approve",
            post(devices::approve_device_grant),
        )
        .route("/me/devices", get(devices::list_devices))
        .route("/me/devices/{id}", patch(devices::rename_device))
        .route("/me/devices/{id}/revoke", post(devices::revoke_device))
        .route(
            "/me/passkeys/register/start",
            post(passkeys::register_start),
        )
        .route(
            "/me/passkeys/register/finish",
            post(passkeys::register_finish),
        )
        .route("/me/passkeys", get(passkeys::list_passkeys))
        .route("/me/passkeys/{id}", patch(passkeys::rename_passkey))
        .route("/me/passkeys/{id}/revoke", post(passkeys::revoke_passkey))
        .route(
            "/me/rollback/candidates",
            get(rollback::list_rollback_candidates),
        )
        .route(
            "/me/rollback/{event_id}/reverse",
            post(rollback::reverse_event),
        )
        // Issue #201: social recovery. Guardian configuration and the
        // caller's own status are session-authenticated (`/me/...`);
        // `/recovery/requests/start` and `/finish` are the one deliberate
        // exception (see `crate::recovery` module docs — the caller by
        // definition has no valid session for the identity being
        // recovered). `/recovery/requests/:id` (GET) and
        // `/identities/:id/recovery/status` are public by design, per the
        // ticket's "mandatory *public* time-delay" invariant.
        .route(
            "/me/recovery/guardians",
            get(recovery::get_guardians).put(recovery::set_guardians),
        )
        .route("/me/recovery/status", get(recovery::my_recovery_status))
        .route(
            "/me/recovery/guardian-requests",
            get(recovery::guardian_requests),
        )
        .route("/me/recovery/guardian-of", get(recovery::guardian_of))
        .route(
            "/me/recovery/guardian-of/{identity_id}",
            delete(recovery::resign_guardian),
        )
        .route("/recovery/requests/start", post(recovery::start_request))
        .route("/recovery/requests/finish", post(recovery::finish_request))
        .route("/recovery/requests/{id}", get(recovery::get_request))
        .route(
            "/recovery/requests/{id}/approve",
            post(recovery::approve_request),
        )
        .route(
            "/recovery/requests/{id}/cancel",
            post(recovery::cancel_request),
        )
        .route(
            "/recovery/requests/{id}/finalize",
            post(recovery::finalize_request),
        )
        .route(
            "/identities/{id}/recovery/status",
            get(recovery::identity_recovery_status),
        )
        // #290: `/integrations` is the single canonical path for every
        // integrator endpoint. #293 introduced it alongside a `/games`
        // back-compat alias; #290 generalized the whole vocabulary, so the
        // alias (and its read-redirect handlers) is gone rather than left
        // as the one remaining games-only spelling in the public API.
        .route(
            "/integrations",
            post(integrators::register_integrator).get(integrators::list_integrators),
        )
        .route("/integrations/{slug}", get(integrators::get_integrator))
        // Issue #1193: an owner's verified sibling shards.
        .route(
            "/integrations/{slug}/shards",
            get(cross_shard::list_integrator_shards),
        )
        .route(
            "/integrations/{slug}/challenge",
            post(integrators::create_integrator_challenge),
        )
        .route("/integrations/whoami", get(integrators::integrator_whoami))
        // #84 (implementing #80's decided two-tier key model): key-set
        // management, both root-key-authenticated.
        .route(
            "/integrations/{slug}/keys",
            post(integrators::add_issuer_key).get(integrators::list_issuer_keys),
        )
        .route(
            "/integrations/{slug}/keys/{key_id}/revoke",
            post(integrators::revoke_issuer_key),
        )
        // Per-network issuer
        // registration gate — deliberately not nested under
        // /integrations/{slug}/... since the wire shape is pubkey-first,
        // not integrator-id-first (see issuer_registration.rs's module
        // doc comment for why this is a separate table/concept).
        .route(
            "/issuers/registration-challenge",
            post(issuer_registration::create_registration_challenge),
        )
        .route(
            "/issuers/register",
            post(issuer_registration::register_issuer),
        )
        .route(
            "/integrations/{slug}/registry",
            get(registry::get_integrator_registry),
        )
        // Issue #95: the same read, under a dedicated top-level namespace —
        // the documented, stable external contract for anything that isn't
        // the Hub (a game's own tooling, a researcher, a future client).
        // `/integrations/{slug}/registry` above keeps working unchanged;
        // this is additive, not a replacement — see
        // `avalon-docs/protocol/registry.md`'s "External read surface"
        // section for the stability policy.
        .route("/registry/{slug}", get(registry::get_integrator_registry))
        // Domain-proven names for self-certifying (`node:<key-hash>`)
        // shard ids — a parallel, optional naming layer alongside the
        // registry-based `/integrations` surface above, never consulted by
        // it. See `crate::name_claims`.
        .route(
            "/shards/{self_certifying_id}/name-claims",
            post(name_claims::submit_name_claim).get(name_claims::list_names_for_shard),
        )
        .route("/shards/name/{name}", get(name_claims::resolve_name))
        // Issue #89: public recognition relationships — an integrator
        // declaring "I recognize <other integrator>'s claims, for
        // <scope>" as a durable fact, queryable in both directions.
        .route(
            "/integrations/{slug}/recognitions",
            post(recognitions::publish_recognition).get(recognitions::list_recognitions),
        )
        .route(
            "/integrations/{slug}/recognitions/revoke",
            post(recognitions::revoke_recognition),
        )
        .route(
            "/integrations/{slug}/recognized-by",
            get(recognitions::list_recognized_by),
        )
        .route(
            "/integrations/{slug}/achievements",
            get(achievements::list_achievement_definitions)
                .post(achievements::create_achievement_definition),
        )
        .route(
            "/integrations/{slug}/achievements/{key}",
            patch(achievements::update_achievement_definition),
        )
        // Issuance — a signed AchievementAttestation, gated on the
        // subject user's own achievements.issue grant, not just
        // the integrator's own credential.
        .route(
            "/integrations/{slug}/achievements/{key}/issue",
            post(achievements::issue_achievement),
        )
        // #495 (implementing #492's decided shape): N ordinary attestations
        // sharing one request/signature envelope — a literal path segment
        // alongside `{key}/issue` above, same precedent `/ledger/sth/latest`
        // vs. `/ledger/sth/{tree_size}` already established.
        .route(
            "/integrations/{slug}/achievements/bulk-issue",
            post(achievements::bulk_issue_achievements),
        )
        // #324/#325: the same claim-definition mechanism, App/Service's
        // own vocabulary ("milestone", not "achievement"). The claim
        // vocabulary is what stays category-specific here, not the path
        // prefix — both hang off the same `/integrations/{slug}` resource.
        .route(
            "/integrations/{slug}/milestones",
            get(achievements::list_milestone_definitions)
                .post(achievements::create_milestone_definition),
        )
        .route(
            "/integrations/{slug}/milestones/{key}",
            patch(achievements::update_milestone_definition),
        )
        .route(
            "/integrations/{slug}/milestones/{key}/issue",
            post(achievements::issue_milestone),
        )
        .route(
            "/integrations/{slug}/milestones/bulk-issue",
            post(achievements::bulk_issue_milestones),
        )
        // #33: public read — authenticity + validity, deliberately no
        // recognition verdict (a consumer's own policy, never a server
        // boolean — see attestations.rs's module doc comment).
        .route("/attestations/{id}", get(attestations::get_attestation))
        // #85: revocation is a signed, appended entry, never a mutation of
        // the original attestation — only the original issuer may revoke.
        .route(
            "/attestations/{id}/revoke",
            post(attestations::revoke_attestation),
        )
        .route(
            "/integrations/{slug}/schemas",
            get(integrator_schemas::list_schema_versions)
                .post(integrator_schemas::publish_schema_version),
        )
        .route(
            "/integrations/{slug}/schemas/{version}",
            get(integrator_schemas::get_schema_version),
        )
        // #491: schema-to-schema mapping model — documents a correspondence
        // between two of an integrator's own published schema versions,
        // never an execution engine (see module doc comment).
        .route(
            "/integrations/{slug}/mappings",
            get(integrator_schema_mappings::list_mappings)
                .post(integrator_schema_mappings::publish_mapping),
        )
        .route(
            "/integrations/{slug}/mappings/{seq}",
            get(integrator_schema_mappings::get_mapping),
        )
        // #384 (implementing #381's decided policy): real instance data
        // against a published schema, and the read endpoint that enforces
        // the schema's (and any per-field override's) visibility.
        .route(
            "/integrations/{slug}/schemas/{version}/data",
            post(integrator_data::publish_instance),
        )
        // #533: append-only tombstone for a published instance (e.g. a
        // deleted character) — never a physical delete, see
        // `integrator_data::delete_instance`'s own doc comment.
        .route(
            "/integrations/{slug}/schemas/{version}/data/{subject}",
            delete(integrator_data::delete_instance),
        )
        .route(
            "/identities/{id}/integrator-data",
            get(integrator_data::get_identity_integrator_data),
        )
        .route(
            "/integrations/{slug}/connect",
            post(connections::connect).delete(connections::disconnect),
        )
        .route(
            "/integrations/{slug}/grants/{capability}",
            delete(connections::revoke_grant),
        )
        .route("/me/connections", get(connections::list_my_connections))
        .route("/me/grants", get(connections::my_grants))
        .route("/guilds", post(guilds::create_guild))
        .route("/guilds/discover", get(guilds::discover_guilds))
        .route(
            "/guilds/{id}",
            get(guilds::get_guild).patch(guilds::update_guild),
        )
        .route(
            "/guilds/{id}/roles",
            get(guilds::list_roles).post(guilds::create_role),
        )
        .route(
            "/guilds/{id}/roles/{idx}",
            patch(guilds::update_role).delete(guilds::delete_role),
        )
        .route(
            "/guilds/{id}/permission-overrides",
            get(guilds::list_permission_overrides).put(guilds::set_permission_override),
        )
        .route(
            "/guilds/{id}/permission-overrides/{override_id}",
            delete(guilds::delete_permission_override),
        )
        .route(
            "/guilds/{id}/transfer-ownership",
            post(guilds::transfer_ownership),
        )
        .route(
            "/guilds/{id}/integrations/{integrator_id}",
            post(guilds::associate_integrator),
        )
        .route(
            "/guilds/{id}/integrator-breakdown",
            get(guilds::game_breakdown),
        )
        .route(
            "/guilds/{id}/favorite-integrators",
            get(guilds::list_favorite_games).put(guilds::set_favorite_games),
        )
        .route("/me/guild-invites", get(guilds::my_guild_invites))
        .route("/guilds/{id}/invites", post(guilds::create_invite))
        .route(
            "/guilds/{id}/invites/{invite_id}/accept",
            post(guilds::accept_invite),
        )
        .route(
            "/guilds/{id}/invites/{invite_id}/decline",
            post(guilds::decline_invite),
        )
        .route("/guilds/{id}/join", post(guilds::join_guild))
        .route(
            "/guilds/{id}/join-requests",
            get(guilds::list_join_requests).post(guilds::create_join_request),
        )
        .route(
            "/guilds/{id}/join-requests/mine",
            get(guilds::my_join_request),
        )
        .route(
            "/guilds/{id}/join-requests/{request_id}/approve",
            post(guilds::approve_join_request),
        )
        .route(
            "/guilds/{id}/join-requests/{request_id}/reject",
            post(guilds::reject_join_request),
        )
        .route(
            "/guilds/{id}/join-requests/{request_id}",
            delete(guilds::withdraw_join_request),
        )
        .route("/guilds/{id}/leave", post(guilds::leave_guild))
        .route("/guilds/{id}/members", get(guilds::list_members))
        .route(
            "/guilds/{id}/members/{identity_id}",
            patch(guilds::update_member_role).delete(guilds::remove_member),
        )
        .route("/me/guilds", get(guilds::list_my_guilds))
        .route(
            "/guilds/{id}/channels",
            get(channels::list_channels).post(channels::create_channel),
        )
        .route(
            "/guilds/{id}/channels/{cid}",
            patch(channels::update_channel),
        )
        .route(
            "/guilds/{id}/channels/{cid}/archive",
            post(channels::archive_channel),
        )
        .route(
            "/guilds/{id}/channels/{cid}/messages",
            get(guild_messages::list_messages).post(guild_messages::send_message),
        )
        .route(
            "/guilds/{id}/channels/{cid}/messages/{mid}",
            delete(guild_messages::delete_message),
        )
        .route(
            "/guilds/{id}/channels/{cid}/messages/archive",
            get(guild_messages::list_archive),
        )
        .route(
            "/guilds/{id}/events",
            get(guild_events::list_events).post(guild_events::create_event),
        )
        .route(
            "/guilds/{id}/events/{eid}",
            patch(guild_events::update_event).delete(guild_events::delete_event),
        )
        .route(
            "/guilds/{id}/events/{eid}/rsvp",
            put(guild_events::upsert_rsvp),
        )
        .route(
            "/guilds/{id}/events/{eid}/rsvps",
            get(guild_events::list_rsvps),
        )
        // Issue #211: public, unauthenticated mirror-facing transparency-log
        // reads — see `crate::settlement`'s module docs for why these carry
        // no auth requirement, unlike everything else in this router.
        .route("/ledger/sth/latest", get(settlement::latest_sth))
        .route("/ledger/sth/{tree_size}", get(settlement::sth_at_tree_size))
        .route(
            "/ledger/proof/consistency",
            get(settlement::consistency_proof),
        )
        .route("/ledger/proof/inclusion", get(settlement::inclusion_proof))
        // Issue #299: bulk entry content, the read path a mirror needs to
        // hold real ledger content, not just verify STHs — same public,
        // unauthenticated posture as the rest of this block.
        .route("/ledger/entries", get(settlement::list_entries))
        // Issue #313: node-to-node, bearer-authenticated — the one write
        // route in this block, unlike everything else above it.
        .route("/ledger/submit", post(settlement::submit_ledger_batch))
        // Issue #531: managed-hosting two-phase remote signing — see
        // `crate::settlement::prepare_batch`/`finalize_batch`.
        .route("/ledger/prepare-batch", post(settlement::prepare_batch))
        .route("/ledger/finalize-batch", post(settlement::finalize_batch))
        // Issue #529: cross-shard root — see `crate::cross_shard`.
        .route(
            "/ledger/cross-shard-root",
            get(cross_shard::cross_shard_root),
        )
        // Issue #1192: per-owner shard family head.
        .route("/ledger/shard-family", get(cross_shard::shard_family))
        // Issue #526: forwarding-node discovery hint — see
        // `crate::settlement::remote_submit_status`.
        .route(
            "/ledger/remote-submit-status",
            get(settlement::remote_submit_status),
        )
        // Issue #569: archive-confirmation gating's own read — see
        // `crate::settlement::mirror_progress`.
        .route("/ledger/mirror-progress", get(settlement::mirror_progress))
        // Issue #362: node-to-node peer discovery — no auth, same public
        // posture as the `/ledger/*` block above, since a peer table isn't
        // sensitive the way ledger-write endpoints are.
        .route(
            "/nodes/announce",
            post(nodes::announce).layer(node_coordination_body_limit()),
        )
        .route("/nodes/peers", get(nodes::list_peers))
        .route("/nodes/status", get(nodes::status))
        .route("/nodes/discover", get(nodes::discover))
        // Issue #658: hoster-only runtime log-level control — see
        // `crate::admin`'s own module doc comment for why this is gated on
        // a separate `AVALON_ADMIN_TOKEN`, not the public posture every
        // other `/nodes/*` route above takes.
        .route(
            "/nodes/log-level",
            get(admin::get_log_level)
                .post(admin::set_log_level)
                .layer(node_coordination_body_limit()),
        )
        // Issue #539: one-hop live realtime event relay across nodes,
        // built on the peer table above — see `crate::realtime_relay`. The three
        // node write routes carry `crate::node_auth::require_node_auth`.
        .route(
            "/nodes/relay",
            post(realtime_relay::relay_handler)
                .layer(node_auth_layer(&node_auth, node_auth::RELAY_MAX_BODY_BYTES)),
        )
        // Issue #596: push-based mirror-sync notification — see
        // `crate::mirror_push`. The body is never trusted for anything
        // beyond waking this node's own mirror-watcher loop early.
        .route(
            "/mirror/notify",
            post(mirror_push::notify).layer(node_auth_layer(
                &node_auth,
                node_auth::MIRROR_NOTIFY_MAX_BODY_BYTES,
            )),
        )
        // Issue #540: async at-rest chat/conversation replication — see
        // `crate::chat_replication`.
        .route(
            "/nodes/replicate-chat",
            post(chat_replication::replicate_chat_handler).layer(node_auth_layer(
                &node_auth,
                node_auth::REPLICATE_CHAT_MAX_BODY_BYTES,
            )),
        )
        // Operator-internal, node-to-node RPC (Node Role Separation) —
        // see `crate::internal_role`'s own module
        // doc comment for why this is a *third*, deliberately distinct
        // auth domain from both `/ledger/*` (cross-operator)
        // and `/nodes/log-level` (this operator's own admin console)
        // above. `apply_indexer_event`/`rebuild_indexer` are the first,
        // proven instance of the pattern — the `Indexer` role over HTTP.
        .route(
            "/internal/indexer/apply",
            post(internal_role::apply_indexer_event),
        )
        .route(
            "/internal/indexer/rebuild",
            post(internal_role::rebuild_indexer),
        )
        .merge(topology_access::mount(Router::new()))
        .with_state(state)
}

#[cfg(test)]
mod http_config_tests {
    use super::*;

    #[test]
    fn timeout_and_body_limit_env_vars_default_when_unset() {
        let _env = test_env::guard();
        unsafe {
            std::env::remove_var("AVALON_HTTP_HEADER_READ_TIMEOUT_SECS");
            std::env::remove_var("AVALON_HTTP_REQUEST_TIMEOUT_SECS");
            std::env::remove_var("AVALON_HTTP_MAX_BODY_BYTES");
            std::env::remove_var("AVALON_NODE_COORDINATION_MAX_BODY_BYTES");
        }
        assert_eq!(
            header_read_timeout_from_env(),
            std::time::Duration::from_secs(DEFAULT_HEADER_READ_TIMEOUT_SECS)
        );
        assert_eq!(
            request_timeout_from_env(),
            std::time::Duration::from_secs(DEFAULT_REQUEST_TIMEOUT_SECS)
        );
        assert_eq!(max_body_bytes_from_env(), DEFAULT_MAX_BODY_BYTES);
        assert_eq!(
            node_coordination_max_body_bytes_from_env(),
            DEFAULT_NODE_COORDINATION_MAX_BODY_BYTES
        );
    }

    #[test]
    fn timeout_and_body_limit_env_vars_are_honored_when_set() {
        let _env = test_env::guard();
        unsafe {
            std::env::set_var("AVALON_HTTP_HEADER_READ_TIMEOUT_SECS", "5");
            std::env::set_var("AVALON_HTTP_REQUEST_TIMEOUT_SECS", "7");
            std::env::set_var("AVALON_HTTP_MAX_BODY_BYTES", "4096");
            std::env::set_var("AVALON_NODE_COORDINATION_MAX_BODY_BYTES", "1024");
        }
        assert_eq!(
            header_read_timeout_from_env(),
            std::time::Duration::from_secs(5)
        );
        assert_eq!(
            request_timeout_from_env(),
            std::time::Duration::from_secs(7)
        );
        assert_eq!(max_body_bytes_from_env(), 4096);
        assert_eq!(node_coordination_max_body_bytes_from_env(), 1024);
        unsafe {
            std::env::remove_var("AVALON_HTTP_HEADER_READ_TIMEOUT_SECS");
            std::env::remove_var("AVALON_HTTP_REQUEST_TIMEOUT_SECS");
            std::env::remove_var("AVALON_HTTP_MAX_BODY_BYTES");
            std::env::remove_var("AVALON_NODE_COORDINATION_MAX_BODY_BYTES");
        }
    }

    #[test]
    fn zero_and_unparseable_values_fall_back_to_the_default() {
        let _env = test_env::guard();
        for value in ["0", "not-a-number", ""] {
            unsafe {
                std::env::set_var("AVALON_HTTP_HEADER_READ_TIMEOUT_SECS", value);
                std::env::set_var("AVALON_HTTP_MAX_BODY_BYTES", value);
            }
            assert_eq!(
                header_read_timeout_from_env(),
                std::time::Duration::from_secs(DEFAULT_HEADER_READ_TIMEOUT_SECS)
            );
            assert_eq!(max_body_bytes_from_env(), DEFAULT_MAX_BODY_BYTES);
        }
        unsafe {
            std::env::remove_var("AVALON_HTTP_HEADER_READ_TIMEOUT_SECS");
            std::env::remove_var("AVALON_HTTP_MAX_BODY_BYTES");
        }
    }
}

#[cfg(test)]
mod node_auth_wiring {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    fn lazy_state() -> AppState {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://user:pass@127.0.0.1:1/none")
            .expect("a lazy pool never connects while it is built");
        state_with_pool(pool)
    }

    pub(crate) fn state_with_pool(pool: sqlx::PgPool) -> AppState {
        let webauthn = std::sync::Arc::new(
            auth::build_webauthn("localhost", "http://localhost:8080").expect("webauthn"),
        );
        AppState {
            chain: avalon_chain::PostgresSettlementProvider::new_core_shard(
                pool.clone(),
                "avalon-test",
            ),
            indexer: state::IndexerHandle::Local(
                avalon_indexer::postgres::PostgresIndexer::new(pool.clone())
                    .with_local_origin("avalon-test", "core"),
            ),
            pool,
            webauthn,
            presence: presence::PresenceStore::from_env(),
            chat: chat::ChatBus::new(),
            settlement_submit_key: None,
            peers: nodes::PeerTable::new(),
            managed_hosting_verify_key: None,
            known_shards: None,
            remote_submit_status: None,
            own_shard_id: "core".to_string(),
            shard_mirror_sources: settlement::ShardMirrorSources::default(),
            interest: interest::InterestRegistry::new().0,
            dht_commands: None,
            reachability: reachability::ReachabilityHandle::unknown(),
            own_base_url: None,
            own_libp2p_peer_id: Some("12D3KooWTestOwnPeerId".to_string()),
            interest_redis_fast_path: None,
            principal_limiter: principal_limits::PrincipalLimiter::from_env(None),
            mirror_wake: std::sync::Arc::new(tokio::sync::Notify::new()),
            host_metrics: resources::HostMetricsSampler::new(Vec::new()),
            shard_registry: nodes::ShardRegistry::new(),
            head_gossip: nodes::HeadGossipTracker::new(),
            admin_token: None,
            log_reload_handle: tracing_subscriber::reload::Layer::new(
                tracing_subscriber::EnvFilter::new("info"),
            )
            .1,
            internal_role_key: None,
            mirror_confirmations: replication::MirrorConfirmationRegistry::new(),
            replication_gate: replication::ReplicationGateConfig::from_env(),
            realtime_remote_url: None,
            known_list: known_list::KnownListHandle::load_or_new(
                known_list::KnownListConfig::default(),
                None,
            ),
            own_witness: None,
            replica_intake: chat_replication::ReplicaIntake::new(&nodes::node_roles()),
        }
    }

    fn with_addr(req: &mut Request<Body>) {
        let addr: std::net::SocketAddr = "203.0.113.5:1234".parse().unwrap();
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(addr));
    }

    async fn post(app: &Router, path: &str, body: Vec<u8>) -> StatusCode {
        let mut req = Request::builder()
            .method("POST")
            .uri(path)
            .body(Body::from(body))
            .unwrap();
        with_addr(&mut req);
        app.clone().oneshot(req).await.unwrap().status()
    }

    /// Without a credential every guarded route answers 401, and the per-route limits
    /// are the real ones: a valid-looking header cannot make an oversized body get read.
    #[tokio::test]
    async fn the_write_routes_are_guarded_in_both_route_tables() {
        let full = router(lazy_state(), None);
        let settlement = router_settlement_only(lazy_state(), None);
        for path in node_auth::CREDENTIAL_PATHS {
            assert_eq!(
                post(&full, path, vec![]).await,
                StatusCode::UNAUTHORIZED,
                "{path}"
            );
        }
        // The settlement-only table serves only the mirror push of the three.
        assert_eq!(
            post(&settlement, "/mirror/notify", vec![]).await,
            StatusCode::UNAUTHORIZED
        );
        for path in ["/nodes/relay", "/nodes/replicate-chat"] {
            assert_eq!(
                post(&settlement, path, vec![]).await,
                StatusCode::NOT_FOUND,
                "{path}"
            );
        }
        // An ungated route in the same table is not asked for a node credential.
        let res = full
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/nodes/peers")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(res.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn the_real_per_route_body_limits_apply_over_a_stream() {
        let node = libp2p::PeerId::random();
        let limits = [
            ("/nodes/relay", node_auth::RELAY_MAX_BODY_BYTES),
            (
                "/nodes/replicate-chat",
                node_auth::REPLICATE_CHAT_MAX_BODY_BYTES,
            ),
            ("/mirror/notify", node_auth::MIRROR_NOTIFY_MAX_BODY_BYTES),
        ];
        assert_eq!(limits.map(|(_, l)| l), [64 * 1024, 64 * 1024, 1024]);
        for table in 0..2 {
            let state = lazy_state();
            state.peers.upsert(nodes::PeerInfo {
                base_url: node_http::p2p_base_url(&node),
                roles: vec![],
                protocol_version: "0.1.0".into(),
                network_id: "avalon-test".into(),
                last_announced_at: time::OffsetDateTime::now_utc(),
                libp2p_peer_id: Some(node.to_string()),
                libp2p_listen_addrs: vec![],
                witness: None,
                connectivity: None,
                identity_bound: true,
            });
            let app = if table == 0 {
                router(state, None)
            } else {
                router_settlement_only(state, None)
            };
            for (path, limit) in limits {
                if table == 1 && path != "/mirror/notify" {
                    continue;
                }
                let over = Request::builder()
                    .method("POST")
                    .uri(path)
                    .body(Body::from(vec![b'x'; limit + 1]));
                let mut over = over.unwrap();
                over.extensions_mut().insert(node_http::RemotePeer(node));
                with_addr(&mut over);
                let status = app.clone().oneshot(over).await.unwrap().status();
                assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{path}");
                // At the limit the body is accepted by the guard (then it is not valid JSON).
                let mut at = Request::builder()
                    .method("POST")
                    .uri(path)
                    .body(Body::from(vec![b'x'; limit]))
                    .unwrap();
                at.extensions_mut().insert(node_http::RemotePeer(node));
                with_addr(&mut at);
                let status = app.clone().oneshot(at).await.unwrap().status();
                assert_ne!(status, StatusCode::PAYLOAD_TOO_LARGE, "{path}");
                assert_ne!(status, StatusCode::UNAUTHORIZED, "{path}");
                assert_ne!(status, StatusCode::FORBIDDEN, "{path}");
            }
        }
    }

    /// A nonce used on one guarded route is refused on another: the routes share one cache.
    #[tokio::test]
    async fn the_guarded_routes_share_one_replay_cache() {
        use avalon_protocol::node_request::{
            encode_node_request_header, sign_node_request, NodeRequestTarget,
        };
        let key = libp2p::identity::Keypair::generate_ed25519();
        let id = libp2p::PeerId::from(key.public());
        let state = lazy_state();
        state.peers.upsert(nodes::PeerInfo {
            base_url: "http://signer.test".into(),
            roles: vec![],
            protocol_version: "0.1.0".into(),
            network_id: "avalon-test".into(),
            last_announced_at: time::OffsetDateTime::now_utc(),
            libp2p_peer_id: Some(id.to_string()),
            libp2p_listen_addrs: vec![],
            witness: None,
            connectivity: None,
            identity_bound: true,
        });
        let app = router(state, None);
        let ed = key.clone().try_into_ed25519().unwrap();
        let seed: [u8; 32] = ed.secret().as_ref().try_into().unwrap();
        let signing = ed25519_dalek::SigningKey::from_bytes(&seed);
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let send = |path: &'static str, nonce: [u8; 16]| {
            let target = NodeRequestTarget {
                method: "POST",
                path,
                body: b"{}",
                network_id: "avalon-test",
            };
            let auth = sign_node_request(
                &signing,
                &id.to_string(),
                &target,
                "12D3KooWTestOwnPeerId",
                now,
                nonce,
            )
            .unwrap();
            let mut req = Request::builder()
                .method("POST")
                .uri(path)
                .header("x-avalon-node-auth", encode_node_request_header(&auth))
                .body(Body::from("{}"))
                .unwrap();
            with_addr(&mut req);
            let app = app.clone();
            async move { app.oneshot(req).await.unwrap().status() }
        };
        // The first use passes the guard (the handler then rejects the body), the second does not.
        let first = send("/nodes/relay", [5; 16]).await;
        assert_ne!(first, StatusCode::UNAUTHORIZED);
        assert_ne!(first, StatusCode::FORBIDDEN);
        assert_eq!(
            send("/mirror/notify", [5; 16]).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            send("/nodes/replicate-chat", [5; 16]).await,
            StatusCode::UNAUTHORIZED
        );
        // A fresh nonce passes on the other route.
        assert_ne!(
            send("/mirror/notify", [6; 16]).await,
            StatusCode::UNAUTHORIZED
        );
    }

    /// Sends a GET through the real router and returns its status and what it logged.
    async fn get_with_logs(
        state: AppState,
        uri: &str,
        filter: &str,
    ) -> (StatusCode, Vec<serde_json::Value>) {
        let app = router(state, None);
        let mut req = Request::builder().uri(uri).body(Body::empty()).unwrap();
        with_addr(&mut req);
        let logs = test_logs::capture(filter);
        let status = app.oneshot(req).await.unwrap().status();
        (status, logs.lines())
    }

    fn response_lines(lines: &[serde_json::Value]) -> Vec<&serde_json::Value> {
        lines
            .iter()
            .filter(|line| line["fields"]["message"] == "finished processing request")
            .collect()
    }

    #[tokio::test]
    async fn a_server_error_is_logged_with_its_cause_under_the_request_id() {
        let dead_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(200))
            .connect_lazy("postgres://nobody@127.0.0.1:1/none")
            .unwrap();
        let (status, lines) = get_with_logs(
            state_with_pool(dead_pool),
            "/integrations/some-game",
            "info,tower_http=info",
        )
        .await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);

        let causes: Vec<_> = lines
            .iter()
            .filter(|line| line["level"] == "ERROR" && line["fields"]["error"].is_string())
            .collect();
        assert_eq!(causes.len(), 1, "{lines:#?}");
        let error = causes[0]["fields"]["error"].as_str().unwrap();
        assert!(error.contains("pool timed out"), "{error}");

        let responses = response_lines(&lines);
        assert_eq!(responses.len(), 1, "{lines:#?}");
        assert_eq!(responses[0]["level"], "INFO");
        assert_eq!(responses[0]["fields"]["status"], 500);
        let latency = responses[0]["fields"]["latency"].as_str().unwrap();
        assert!(latency.ends_with(" ms"), "{latency}");

        let request_id = causes[0]["span"]["request_id"].as_str().unwrap();
        assert!(uuid::Uuid::parse_str(request_id).is_ok(), "{request_id}");
        for line in [causes[0], responses[0]] {
            assert_eq!(line["span"]["request_id"], request_id);
            assert_eq!(line["span"]["method"], "GET");
            assert_eq!(line["span"]["path"], "/integrations/some-game");
        }
    }

    /// The `/ws/*` routes carry the session token in the query, so no line may hold the query.
    #[tokio::test]
    async fn a_request_log_names_the_path_and_never_the_query() {
        let (_, lines) =
            get_with_logs(lazy_state(), "/ws/presence?token=query-marker", "trace").await;
        let responses = response_lines(&lines);
        assert_eq!(responses.len(), 1, "{lines:#?}");
        assert_eq!(responses[0]["span"]["path"], "/ws/presence");
        for line in &lines {
            assert!(!line.to_string().contains("query-marker"), "{line}");
        }
    }

    fn bound_entry(node: &libp2p::PeerId, base_url: String) -> nodes::PeerInfo {
        nodes::PeerInfo {
            base_url,
            roles: vec![],
            protocol_version: "0.1.0".into(),
            network_id: "avalon-test".into(),
            last_announced_at: time::OffsetDateTime::now_utc(),
            libp2p_peer_id: Some(node.to_string()),
            libp2p_listen_addrs: vec![],
            witness: None,
            connectivity: None,
            identity_bound: true,
        }
    }

    async fn stream_post(
        app: &Router,
        path: &str,
        node: libp2p::PeerId,
        body: serde_json::Value,
    ) -> StatusCode {
        let mut req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        req.extensions_mut().insert(node_http::RemotePeer(node));
        with_addr(&mut req);
        app.clone().oneshot(req).await.unwrap().status()
    }

    fn channel_message(channel_id: uuid::Uuid, body: &str) -> serde_json::Value {
        serde_json::json!({"type": "channel_message", "data": {
            "id": uuid::Uuid::new_v4(), "channel_id": channel_id, "author": avalon_protocol::ids::IdentityId::random_for_tests(),
            "body": body, "sent_at": "2026-01-01T00:00:00Z"}})
    }

    #[tokio::test]
    async fn relay_refuses_a_scope_with_no_local_subscriber_and_an_oversize_message() {
        let node = libp2p::PeerId::random();
        let state = lazy_state();
        state
            .peers
            .upsert(bound_entry(&node, node_http::p2p_base_url(&node)));
        let interest = state.interest.clone();
        let app = router(state, None);
        let channel = uuid::Uuid::new_v4();
        let hi = channel_message(channel, "hi");
        assert_eq!(
            stream_post(&app, "/nodes/relay", node, hi.clone()).await,
            StatusCode::FORBIDDEN
        );
        let _sub = interest.track_local(interest::InterestScope::Channel(channel));
        assert_eq!(
            stream_post(&app, "/nodes/relay", node, hi).await,
            StatusCode::NO_CONTENT
        );
        let long = channel_message(
            channel,
            &"a".repeat(guild_messages::MESSAGE_BODY_MAX_CHARS + 1),
        );
        assert_eq!(
            stream_post(&app, "/nodes/relay", node, long).await,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }

    #[tokio::test]
    async fn replication_needs_a_storage_role_and_a_sane_message() {
        let node = libp2p::PeerId::random();
        let build = |roles: &[&str]| {
            let mut state = lazy_state();
            let roles: Vec<String> = roles.iter().map(|r| r.to_string()).collect();
            state.replica_intake = chat_replication::ReplicaIntake::new(&roles);
            state
                .peers
                .upsert(bound_entry(&node, node_http::p2p_base_url(&node)));
            router(state, None)
        };
        let msg = channel_message(uuid::Uuid::new_v4(), "hi");
        let path = "/nodes/replicate-chat";
        assert_eq!(
            stream_post(&build(&["gateway"]), path, node, msg.clone()).await,
            StatusCode::FORBIDDEN
        );
        let storing = build(&["indexer"]);
        let long = channel_message(
            uuid::Uuid::new_v4(),
            &"a".repeat(guild_messages::MESSAGE_BODY_MAX_CHARS + 1),
        );
        assert_eq!(
            stream_post(&storing, path, node, long).await,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        let mut future = msg;
        future["data"]["sent_at"] = "2999-01-01T00:00:00Z".into();
        assert_eq!(
            stream_post(&storing, path, node, future).await,
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }

    #[tokio::test]
    async fn a_notification_from_a_non_source_or_for_another_network_never_wakes_the_watcher() {
        let (source, stranger) = (libp2p::PeerId::random(), libp2p::PeerId::random());
        let mut state = lazy_state();
        state.shard_mirror_sources =
            settlement::ShardMirrorSources::from_raw("http://src.test:8080");
        state
            .peers
            .upsert(bound_entry(&source, "http://src.test:8080".into()));
        state
            .peers
            .upsert(bound_entry(&stranger, "http://other.test:8080".into()));
        let wake = state.mirror_wake.clone();
        let app = router(state, None);
        let path = "/mirror/notify";
        let note = |network: &str| serde_json::json!({"network_id": network, "tree_size": 9});
        assert_eq!(
            stream_post(&app, path, stranger, note("avalon-test")).await,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            stream_post(&app, path, source, note("elsewhere")).await,
            StatusCode::BAD_REQUEST
        );
        let woken = tokio::time::timeout(std::time::Duration::from_millis(50), wake.notified());
        assert!(
            woken.await.is_err(),
            "a refused notification woke the watcher"
        );
    }

    #[tokio::test]
    async fn an_identity_location_lookup_drops_p2p_and_malformed_values() {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<dht::DhtCommand>(1);
        tokio::spawn(async move {
            if let Some(dht::DhtCommand::GetRecord { respond_to, .. }) = rx.recv().await {
                let p2p = node_http::p2p_base_url(&libp2p::PeerId::random());
                let _ = respond_to.send(vec![
                    b"http://home.test".to_vec(),
                    p2p.into_bytes(),
                    b"junk".to_vec(),
                ]);
            }
        });
        let mut state = lazy_state();
        state.dht_commands = Some(tx);
        let found =
            identity_locator::resolve(&state, avalon_protocol::ids::IdentityId::random_for_tests())
                .await;
        assert_eq!(found, vec!["http://home.test".to_string()]);
    }

    #[tokio::test]
    async fn relay_refuses_again_once_the_subscribing_connection_is_gone() {
        let node = libp2p::PeerId::random();
        let state = lazy_state();
        state
            .peers
            .upsert(bound_entry(&node, node_http::p2p_base_url(&node)));
        let interest = state.interest.clone();
        let app = router(state, None);
        let channel = uuid::Uuid::new_v4();
        let scope = interest::InterestScope::Channel(channel);
        let hi = channel_message(channel, "hi");
        // Two connections hold the same channel, as the chat socket does with its guard map.
        let (first, second) = (interest.track_local(scope), interest.track_local(scope));
        assert_eq!(
            stream_post(&app, "/nodes/relay", node, hi.clone()).await,
            StatusCode::NO_CONTENT
        );
        drop(first);
        assert_eq!(
            stream_post(&app, "/nodes/relay", node, hi.clone()).await,
            StatusCode::NO_CONTENT
        );
        drop(second);
        assert!(!interest.has_local_subscriber(scope));
        assert_eq!(
            stream_post(&app, "/nodes/relay", node, hi).await,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn a_p2p_source_is_accepted_only_for_its_own_authenticated_stream() {
        let (source, stranger) = (libp2p::PeerId::random(), libp2p::PeerId::random());
        let mut state = lazy_state();
        state.shard_mirror_sources =
            settlement::ShardMirrorSources::from_raw(&format!("p2p://{source}/"));
        // A table entry claiming the source's address for another node confers nothing.
        let peers = state.peers.clone();
        peers.upsert(bound_entry(&stranger, node_http::p2p_base_url(&source)));
        let app = router(state, None);
        let path = "/mirror/notify";
        let note = |network: &str| serde_json::json!({"network_id": network, "tree_size": 9});
        assert_eq!(
            stream_post(&app, path, stranger, note("avalon-test")).await,
            StatusCode::FORBIDDEN
        );
        // A configured source that never announced has no standing: still refused.
        assert_eq!(
            stream_post(&app, path, source, note("elsewhere")).await,
            StatusCode::FORBIDDEN
        );
        peers.upsert(bound_entry(&source, node_http::p2p_base_url(&source)));
        // Past the source check, a wrong network is a 400. The 202 for a larger tree size
        // needs the DB (`exceeds_observed`), which the ignored test below adds for HTTP sources.
        assert_eq!(
            stream_post(&app, path, source, note("elsewhere")).await,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            stream_post(&app, path, stranger, note("elsewhere")).await,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn a_p2p_source_is_also_matched_for_an_http_credentialed_request() {
        use avalon_protocol::node_request::{
            encode_node_request_header, sign_node_request, NodeRequestTarget,
        };
        let keys = [
            libp2p::identity::Keypair::generate_ed25519(),
            libp2p::identity::Keypair::generate_ed25519(),
        ];
        let ids = keys.clone().map(|k| libp2p::PeerId::from(k.public()));
        let mut state = lazy_state();
        state.shard_mirror_sources =
            settlement::ShardMirrorSources::from_raw(&format!("p2p://{}", ids[0]));
        for id in &ids {
            state
                .peers
                .upsert(bound_entry(id, format!("http://{id}.test")));
        }
        let app = router(state, None);
        let body = serde_json::json!({"network_id": "elsewhere", "tree_size": 9}).to_string();
        let send = |n: usize| {
            let ed = keys[n].clone().try_into_ed25519().unwrap();
            let seed: [u8; 32] = ed.secret().as_ref().try_into().unwrap();
            let signing = ed25519_dalek::SigningKey::from_bytes(&seed);
            let target = NodeRequestTarget {
                method: "POST",
                path: "/mirror/notify",
                body: body.as_bytes(),
                network_id: "avalon-test",
            };
            let now = time::OffsetDateTime::now_utc().unix_timestamp();
            let auth = sign_node_request(
                &signing,
                &ids[n].to_string(),
                &target,
                "12D3KooWTestOwnPeerId",
                now,
                [n as u8 + 1; 16],
            )
            .unwrap();
            let mut req = Request::builder()
                .method("POST")
                .uri("/mirror/notify")
                .header("content-type", "application/json")
                .header("x-avalon-node-auth", encode_node_request_header(&auth))
                .body(Body::from(body.clone()))
                .unwrap();
            with_addr(&mut req);
            let app = app.clone();
            async move { app.oneshot(req).await.unwrap().status() }
        };
        // The configured id passes the source check (then 400 for the other network).
        assert_eq!(send(0).await, StatusCode::BAD_REQUEST);
        assert_eq!(send(1).await, StatusCode::FORBIDDEN);
    }

    /// Needs `DATABASE_URL` (a throwaway database): only a larger tree size wakes the watcher.
    #[tokio::test]
    #[ignore]
    async fn a_source_notification_wakes_the_watcher_only_for_a_larger_tree_size() {
        use sqlx::AssertSqlSafe;
        let url = std::env::var("DATABASE_URL").expect("DATABASE_URL must be set");
        let schema = format!("avalon_notify_route_{}", std::process::id());
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        for sql in [
            format!("DROP SCHEMA IF EXISTS {schema} CASCADE"),
            format!("CREATE SCHEMA {schema}"),
        ] {
            sqlx::query(AssertSqlSafe(sql))
                .execute(&admin)
                .await
                .unwrap();
        }
        let sep = if url.contains('?') { "&" } else { "?" };
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&format!("{url}{sep}options=-c%20search_path%3D{schema}"))
            .await
            .unwrap();
        migrate::migrate_up(&pool, migrate::MigrationSource::Embedded)
            .await
            .unwrap();
        let now = time::OffsetDateTime::now_utc();
        avalon_chain::mirror::insert_observation(
            &pool,
            &avalon_chain::mirror::ObservedSth {
                source_url: "http://src.test:8080".into(),
                network_id: "avalon-test".into(),
                shard_id: "core".into(),
                tree_size: 10,
                root_hash: "0".repeat(64),
                signature: "sig".into(),
                signing_key_id: "key".into(),
                created_at: now,
                observed_at: now,
                envelope: avalon_protocol::signing_bytes::Envelope::current(
                    avalon_protocol::signing_bytes::tags::SETTLEMENT_STH,
                ),
            },
        )
        .await
        .unwrap();

        let source = libp2p::PeerId::random();
        let mut state = state_with_pool(pool.clone());
        // The receiver has no public URL: it is only its own p2p:// identity.
        state.own_base_url = Some(node_http::p2p_base_url(&libp2p::PeerId::random()));
        state.shard_mirror_sources =
            settlement::ShardMirrorSources::from_raw("http://src.test:8080");
        state
            .peers
            .upsert(bound_entry(&source, "http://src.test:8080".into()));
        let wake = state.mirror_wake.clone();
        let app = router(state, None);
        let woken = |wake: &std::sync::Arc<tokio::sync::Notify>| {
            let wake = wake.clone();
            async move {
                tokio::time::timeout(std::time::Duration::from_millis(100), wake.notified())
                    .await
                    .is_ok()
            }
        };
        let note = |size: i64| serde_json::json!({"network_id": "avalon-test", "tree_size": size});
        for size in [3, 10] {
            let status = stream_post(&app, "/mirror/notify", source, note(size)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{size}");
            assert!(!woken(&wake).await, "tree size {size} woke the watcher");
        }
        let status = stream_post(&app, "/mirror/notify", source, note(11)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert!(
            woken(&wake).await,
            "a larger tree size did not wake the watcher"
        );

        pool.close().await;
        let sql = format!("DROP SCHEMA IF EXISTS {schema} CASCADE");
        sqlx::query(AssertSqlSafe(sql))
            .execute(&admin)
            .await
            .unwrap();
    }
}
