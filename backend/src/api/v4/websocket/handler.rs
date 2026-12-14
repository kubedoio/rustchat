use std::net::SocketAddr;

use axum::{
    extract::{
        ws::{rejection::WebSocketUpgradeRejection, WebSocket, WebSocketUpgrade},
        Query, State,
    },
    http::{Extensions, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use tracing::{trace, warn, Instrument};

use crate::api::websocket_core;
use crate::api::AppState;

use super::auth::authenticate_via_websocket;
use super::connection::run_connection;
use super::WsQuery;

/// Main WebSocket handler
pub async fn handle_websocket(
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    headers: HeaderMap,
    extensions: Extensions,
    State(state): State<AppState>,
    Query(query): Query<WsQuery>,
) -> Response {
    // Read the id from request extensions rather than the task-local: the
    // upgrade callback runs in a new task that does not inherit task-locals.
    let request_id = websocket_core::handshake_correlation_id(&extensions)
        .unwrap_or_else(|| "unknown".to_string());

    let requested_protocol = websocket_core::requested_protocol(&headers);
    let ws = match ws {
        Ok(upgrade) => upgrade,
        Err(err) => {
            warn!(
                request_id = %request_id,
                error = %err,
                connection_header = ?headers.get("connection").and_then(|v| v.to_str().ok()),
                upgrade_header = ?headers.get("upgrade").and_then(|v| v.to_str().ok()),
                has_sec_websocket_key = headers.contains_key("sec-websocket-key"),
                sec_websocket_version = ?headers.get("sec-websocket-version").and_then(|v| v.to_str().ok()),
                user_agent = ?headers.get("user-agent").and_then(|v| v.to_str().ok()),
                "WebSocket upgrade rejected"
            );
            return err.into_response();
        }
    };

    let token = websocket_core::resolve_auth_token(&headers, requested_protocol.as_deref());
    let sequence_number = query.sequence_number;
    let connection_id = query.connection_id.and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    });

    let auth = match websocket_core::validate_auth_context(token.as_deref(), &state).await {
        Ok(auth) => auth,
        Err(error) if error.status_code() == StatusCode::SERVICE_UNAVAILABLE => {
            warn!("WebSocket handshake rejected: session validation unavailable");
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        Err(_) => None,
    };

    trace!(
        request_id = %request_id,
        has_token = token.is_some(),
        has_protocol = requested_protocol.is_some(),
        has_user = auth.is_some(),
        connection_id = ?connection_id,
        sequence_number = ?sequence_number,
        "WebSocket connection request"
    );

    // The connection outlives the HTTP request, so carry correlation in a
    // per-connection span instead of relying on the request span. Creating it
    // here (while the request span is current) parents it to the HTTP request
    // trace; the upgrade callback runs in a new task and must be instrumented
    // explicitly or it would lose the span.
    let connection_span = tracing::info_span!(
        "ws.connection",
        request_id = %request_id,
        user_id = tracing::field::Empty,
        connection_id = tracing::field::Empty,
    );
    let mut response = ws.on_upgrade(move |socket| {
        handle_socket(socket, state, auth, connection_id, sequence_number, None)
            .instrument(connection_span)
    });

    // Match Mattermost behavior by echoing the requested protocol when present.
    if let Some(protocol) = requested_protocol {
        if let Ok(value) = protocol.parse() {
            response
                .headers_mut()
                .insert("Sec-WebSocket-Protocol", value);
        }
    }

    response
}

/// Handle the WebSocket connection
async fn handle_socket(
    socket: WebSocket,
    state: AppState,
    auth: Option<websocket_core::WebSocketAuth>,
    connection_id: Option<String>,
    sequence_number: Option<i64>,
    addr: Option<SocketAddr>,
) {
    // Handle authentication if not already done
    let auth = match auth {
        Some(auth) => auth,
        None => {
            // Try to authenticate via WebSocket message
            match authenticate_via_websocket(socket, &state).await {
                Some((auth, sock)) => {
                    // Continue with authenticated socket
                    return run_connection(
                        sock,
                        state,
                        auth.user_id,
                        auth.expires_at,
                        auth.sid,
                        auth.token_version,
                        connection_id,
                        sequence_number,
                        addr,
                    )
                    .await;
                }
                None => {
                    warn!(addr = ?addr, "WebSocket authentication failed");
                    return;
                }
            }
        }
    };

    run_connection(
        socket,
        state,
        auth.user_id,
        auth.expires_at,
        auth.sid,
        auth.token_version,
        connection_id,
        sequence_number,
        addr,
    )
    .await;
}
