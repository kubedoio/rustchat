//! #575 pure-std session origin, namespace, and state machine (ADR-011). Tokens never enter
//! here; shells own secure storage/transport and must verify exact scheme+host+port authority
//! equality on every request and never forward `Authorization` cross-origin.
#[rustfmt::skip]
mod inner {
    use crate::{normalize_mm_id, CoreError};
    pub const MAX_ORIGIN_BYTES: usize = 2048;

    /// Canonical `scheme://lowercase_host[:nondefault_port]`. Strictly rejects outer whitespace,
    /// control chars, userinfo, query, fragment, and non-root paths (caller trims UI input).
    /// RustChat mounts v4 at root `/api/v4` (`backend/src/api/mod.rs:218` at v0.6.2); subpath
    /// servers are out of scope for Lite G2. IDN hosts must be ASCII punycode. `http` requires
    /// `allow_insecure_local` AND loopback/emulator host; pass `false` in release builds. IPv6 is canonical via `Ipv6Addr`.
    #[derive(Clone, PartialEq, Eq, Hash, Debug)]
    pub struct ServerOrigin(String);
    impl ServerOrigin {
        pub fn parse(input: &str, allow_insecure_local: bool) -> Result<Self, CoreError> {
            use CoreError::InvalidInput as Bad;
            if input.len() > MAX_ORIGIN_BYTES { return Err(CoreError::InputTooLarge { actual: input.len(), max: MAX_ORIGIN_BYTES }); }
            if input.is_empty() || !input.bytes().all(|b| b.is_ascii_graphic() && !b"\\|@#?".contains(&b)) { return Err(Bad); }
            let (scheme, rest) = input.split_once("://").ok_or(Bad)?;
            let (scheme, default_port) = if scheme.eq_ignore_ascii_case("https") { ("https", 443) } else if scheme.eq_ignore_ascii_case("http") { ("http", 80) } else { return Err(Bad) };
            let authority = rest.strip_suffix('/').unwrap_or(rest);
            if authority.contains('/') { return Err(Bad); }
            let (host, port) = if authority.starts_with('[') {
                let end = authority.find(']').ok_or(Bad)?;
                let ip: std::net::Ipv6Addr = authority[1..end].parse().map_err(|_| Bad)?;
                let tail = &authority[end + 1..];
                if !tail.is_empty() && !tail.starts_with(':') { return Err(Bad); }
                (format!("[{ip}]"), tail.strip_prefix(':'))
            } else {
                authority.split_once(':').map_or((authority.to_owned(), None), |(h, p)| (h.to_owned(), Some(p)))
            };
            let host = host.to_ascii_lowercase();
            if !host.starts_with('[') && !valid_hostname(&host) { return Err(Bad); }
            let port = match port {
                None => None,
                Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                    let n: u16 = p.parse().map_err(|_| Bad)?;
                    if n == 0 { return Err(Bad); }
                    (n != default_port).then_some(n)
                }
                Some(_) => return Err(Bad),
            };
            if scheme == "http" && !(allow_insecure_local && matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]" | "10.0.2.2")) { return Err(Bad); }
            Ok(Self(match port { Some(p) => format!("{scheme}://{host}:{p}"), None => format!("{scheme}://{host}") }))
        }
        pub fn as_str(&self) -> &str { &self.0 }
    }
    impl std::fmt::Display for ServerOrigin {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) }
    }
    fn valid_hostname(h: &str) -> bool {
        !h.is_empty() && h.len() <= 253 && h.split('.').all(|l| !l.is_empty() && l.len() <= 63
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && !l.starts_with('-') && !l.ends_with('-'))
    }

    #[derive(Clone, PartialEq, Eq, Hash, Debug)]
    pub struct AccountNamespace { server_origin: String, user_id: String }
    impl AccountNamespace {
        pub fn new(origin: &ServerOrigin, user_id: &str) -> Result<Self, CoreError> {
            Ok(Self { server_origin: origin.as_str().to_owned(), user_id: normalize_mm_id(user_id)? })
        }
        /// Origin never contains `|` (parser rejects it), so `origin|user_id` cannot collide.
        pub fn storage_key(&self) -> String { format!("lite:v1:{}|{}", self.server_origin, self.user_id) }
        pub fn origin_str(&self) -> &str { &self.server_origin }
        pub fn user_id(&self) -> &str { &self.user_id }
    }

    #[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
    pub enum SessionPhase { #[default] SignedOut, Authenticating, Active }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct SessionSnapshot { pub phase: SessionPhase, pub namespace: Option<AccountNamespace>, pub generation: u64, pub pending_attempt: Option<u64> }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct LoginAttempt { pub attempt_id: u64 }
    /// Clears in-memory `namespace`; caller must ALREADY hold namespace/storage key to wipe (never read `snapshot().namespace` after).
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct SessionInvalidation { pub generation: u64, pub had_active_session: bool }
    /// `namespace` is prior IN-MEMORY namespace only (`None` while Authenticating even if a shell token persists); `local_cleared` is in-memory only — shells MUST track/wipe persisted secure-storage keys themselves.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct LogoutOutcome { pub namespace: Option<AccountNamespace>, pub generation: u64, pub local_cleared: bool, pub server_revocation_confirmed: bool }

    /// Auth-terminal WS closes at v0.6.2: `1008` (`backend/src/realtime/websocket_actor.rs:88-89`), `4001` revoked, `4002` deactivated, `4003` token version changed (`backend/src/api/websocket_core.rs:90,98,106,136-146`, `backend/src/auth/revocation.rs:297-304`).
    /// `1000`/`1001`/`1012`/`1013` NOT auth-terminal. Apply `on_terminal_close`/`on_unauthorized` only from current socket or gated on captured `is_generation_current` so late frames cannot clobber newer state.
    /// `1006` abnormal close can come from pre-registration rejects (`backend/src/api/v4/websocket/connection.rs:104-117`, `backend/src/api/ws.rs:138-145`): treat as transient and revalidate via `/users/me` (never loop reconnect forever on repeated `1006`).
    pub fn is_terminal_auth_close(code: u16) -> bool { matches!(code, 1008 | 4001 | 4002 | 4003) }

    /// Holds no tokens. `namespace.is_some()` iff phase is `Active`. Tag async work with
    /// `snapshot().generation` and check `is_generation_current` before applying results.
    #[derive(Debug, Default)]
    pub struct SessionMachine { phase: SessionPhase, namespace: Option<AccountNamespace>, pending: Option<(u64, ServerOrigin)>, generation: u64, attempt_seq: u64 }
    impl SessionMachine {
        pub fn new() -> Self { Self::default() }
        pub fn snapshot(&self) -> SessionSnapshot {
            SessionSnapshot { phase: self.phase, namespace: self.namespace.clone(), generation: self.generation, pending_attempt: self.pending.as_ref().map(|(id, _)| *id) }
        }
        pub fn begin_login(&mut self, origin: ServerOrigin) -> LoginAttempt {
            self.attempt_seq = self.attempt_seq.saturating_add(1); self.generation = self.generation.wrapping_add(1);
            self.phase = SessionPhase::Authenticating; self.namespace = None; self.pending = Some((self.attempt_seq, origin));
            LoginAttempt { attempt_id: self.attempt_seq }
        }
        pub fn cancel_login(&mut self, attempt_id: u64) -> bool {
            if self.phase != SessionPhase::Authenticating || !self.pending.as_ref().is_some_and(|(id, _)| *id == attempt_id) { return false; }
            self.clear_local(); true
        }
        pub fn complete_login(&mut self, attempt_id: u64, user_id: &str) -> Result<AccountNamespace, CoreError> {
            if self.phase != SessionPhase::Authenticating || !self.pending.as_ref().is_some_and(|(id, _)| *id == attempt_id) { return Err(CoreError::InvalidInput); }
            let ns = AccountNamespace::new(&self.pending.as_ref().ok_or(CoreError::InvalidInput)?.1, user_id)?;
            self.activate(ns.clone()); Ok(ns)
        }
        /// Call ONLY after `/users/me` confirmed token and `user_id`; callers MUST gate async application on `is_generation_current(captured_generation)` so stale restore cannot clobber newer `begin_login`/`Active` state.
        pub fn restore_verified(&mut self, origin: &ServerOrigin, user_id: &str) -> Result<AccountNamespace, CoreError> {
            let ns = AccountNamespace::new(origin, user_id)?; self.activate(ns.clone()); Ok(ns)
        }
        pub fn on_unauthorized(&mut self) -> SessionInvalidation { self.clear_local() }
        /// For auth session expiry (e.g. 401). Note: a `resync_required` reason `"session_expired"`
        /// (`durable.rs:485`) is a replay-buffer gap, NOT auth expiry; never call this for it.
        pub fn on_session_expired(&mut self) -> SessionInvalidation { self.on_unauthorized() }
        pub fn on_terminal_close(&mut self, code: u16) -> Option<SessionInvalidation> { if is_terminal_auth_close(code) { Some(self.on_unauthorized()) } else { None } }
        /// Always clears in-memory state immediately. `outcome.namespace` is ONLY prior in-memory namespace (may be `None` while a persisted token exists): shells MUST wipe persisted secure-storage keys independently and NEVER rely solely on `outcome.namespace`/`snapshot().namespace` after logout/invalidation.
        /// Pass `server_revocation_confirmed = true` ONLY after confirmed 2xx `/users/logout` (or revoke); pass `false` offline/on failure.
        pub fn logout(&mut self, server_revocation_confirmed: bool) -> LogoutOutcome {
            let outcome = LogoutOutcome { namespace: self.namespace.clone(), generation: self.generation.wrapping_add(1), local_cleared: true, server_revocation_confirmed };
            self.clear_local(); outcome
        }
        pub fn is_generation_current(&self, generation: u64) -> bool { self.generation == generation }
        fn activate(&mut self, ns: AccountNamespace) {
            self.namespace = Some(ns); self.pending = None; self.phase = SessionPhase::Active; self.generation = self.generation.wrapping_add(1);
        }
        fn clear_local(&mut self) -> SessionInvalidation {
            let had_active_session = self.namespace.is_some();
            self.phase = SessionPhase::SignedOut; self.namespace = None; self.pending = None; self.generation = self.generation.wrapping_add(1);
            SessionInvalidation { generation: self.generation, had_active_session }
        }
    }
}
pub use inner::*;
