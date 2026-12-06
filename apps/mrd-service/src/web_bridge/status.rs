use crate::ipc_server::IpcServer;
use axum::{
    extract::{rejection::PathRejection, Path, State},
    http::{header, uri::Authority, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use mrd_ipc::{
    status::{SessionStatusV1, StatusReadV1, StatusResponseV1, STATUS_API_VERSION},
    IpcResponse,
};
use ring::hmac;
use serde_json::json;
use std::{net::IpAddr, time::Duration};
use zeroize::Zeroizing;

const TOKEN_CONTEXT: &[u8] = b"Rdesk local status v1";
const READ_DEADLINE: Duration = Duration::from_secs(4);

#[derive(Clone)]
pub(super) struct ReadToken(hmac::Tag);

impl ReadToken {
    pub(super) fn parse(value: &str) -> Option<Self> {
        token_key(value).map(|key| Self(hmac::sign(&key, TOKEN_CONTEXT)))
    }

    fn matches(&self, value: &str) -> bool {
        token_key(value)
            .is_some_and(|key| hmac::verify(&key, TOKEN_CONTEXT, self.0.as_ref()).is_ok())
    }
}

fn token_key(value: &str) -> Option<hmac::Key> {
    if value.len() != 43 {
        return None;
    }
    let decoded = Zeroizing::new(URL_SAFE_NO_PAD.decode(value).ok()?);
    (decoded.len() == 32).then(|| hmac::Key::new(hmac::HMAC_SHA256, &decoded))
}

#[derive(Clone)]
struct StatusState {
    server: IpcServer,
    token: ReadToken,
}

pub(super) fn router(server: IpcServer, token: ReadToken) -> Router {
    Router::new()
        .route("/v1/status/{read}", get(read_status))
        .with_state(StatusState { server, token })
}

async fn read_status(
    State(state): State<StatusState>,
    read: Result<Path<StatusReadV1>, PathRejection>,
    headers: HeaderMap,
) -> Response {
    let mut response = if !local_request(&headers) {
        status_error(
            StatusCode::FORBIDDEN,
            "E_STATUS_ORIGIN",
            "Use a loopback IP address without a browser Origin header",
        )
    } else if !authorized(&state.token, &headers) {
        let mut response = status_error(
            StatusCode::UNAUTHORIZED,
            "E_STATUS_UNAUTHORIZED",
            "A valid local status bearer is required",
        );
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        response
    } else if let Ok(Path(read)) = read {
        match tokio::time::timeout(
            READ_DEADLINE,
            state.server.handle_request(read.ipc_request()),
        )
        .await
        {
            Ok(IpcResponse::ServiceHealth { status }) => {
                Json(StatusResponseV1::new(status)).into_response()
            }
            Ok(IpcResponse::CapabilitySnapshot { snapshot }) => {
                Json(StatusResponseV1::new(snapshot)).into_response()
            }
            Ok(IpcResponse::SessionList { sessions }) => Json(StatusResponseV1::new(
                sessions
                    .into_iter()
                    .map(SessionStatusV1::from)
                    .collect::<Vec<_>>(),
            ))
            .into_response(),
            Ok(_) => status_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "E_STATUS_UNAVAILABLE",
                "The service could not provide the requested status",
            ),
            Err(_) => status_error(
                StatusCode::GATEWAY_TIMEOUT,
                "E_STATUS_TIMEOUT",
                "The service did not return status within four seconds",
            ),
        }
    } else {
        status_error(
            StatusCode::NOT_FOUND,
            "E_STATUS_NOT_FOUND",
            "Unknown status read",
        )
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn local_request(headers: &HeaderMap) -> bool {
    !headers.contains_key(header::ORIGIN)
        && headers
            .get(header::HOST)
            .and_then(|host| host.to_str().ok())
            .and_then(|host| host.parse::<Authority>().ok())
            .and_then(|host| host.host().trim_matches(['[', ']']).parse::<IpAddr>().ok())
            .is_some_and(|ip| ip.is_loopback())
}

fn authorized(token: &ReadToken, headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let bearer = values
        .next()
        .and_then(|header| header.to_str().ok())
        .and_then(|header| header.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("Bearer"));
    values.next().is_none() && bearer.is_some_and(|(_, value)| token.matches(value))
}

fn status_error(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    (
        status,
        Json(json!({
            "api_version": STATUS_API_VERSION,
            "error": { "code": code, "message": message },
        })),
    )
        .into_response()
}
