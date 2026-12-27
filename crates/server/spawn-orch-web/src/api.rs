//! `/api/v1` (S3): authentication, identity, enrolment tokens and node
//! approval. HUMAN-EYES PATH (AGENT.md §3.3).
//!
//! - Every request is authenticated **before routing** (guard G7), so an
//!   unknown route or method gets 401 without a token, never 404/405.
//! - Authorisation is the registry's job: handlers pass the [`Principal`]
//!   through, and a missing scope comes back as `forbidden`.
//! - Tokens appear in exactly one response, the one that creates them
//!   (guard G3). Error messages never echo request values: body parse
//!   errors are reported by position only.

use axum::{
    Extension, Json,
    extract::{FromRequest, Path, Request, State, rejection::JsonRejection},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use spawn_api::{
    ApiError, ErrorCode,
    node::{
        ApproveNode, CreateEnrollToken, DenyNode, EnrollTokenCreated, Node, NodeDetails,
        NodeStatusChanged, PendingNode, PendingNodes, WhoAmI,
    },
};
use spawn_orch_registry::{
    Approval, AuthError, NewEnrollToken, NewInstallerToken, Prefill, Principal, RegistryError,
};

use crate::{WebError, WebState};

/// Enrolment tokens live 24 h unless the request says otherwise.
const DEFAULT_ENROLL_TTL_S: u64 = 24 * 3600;

fn unauthorized() -> Response {
    let mut response = WebError(ApiError::new(
        ErrorCode::Unauthorized,
        "missing or invalid bearer token",
    ))
    .into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Bearer realm=\"spawn\""),
    );
    response
}

/// The token from `Authorization: Bearer <token>`: the scheme is matched
/// case-insensitively, then exactly one space and a token without spaces.
fn bearer(request: &Request) -> Option<&str> {
    let value = request
        .headers()
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, token) = value.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer")
        && !token.is_empty()
        && !token.contains(char::is_whitespace))
    .then_some(token)
}

/// Middleware on all of `/api/v1`: resolves the bearer token to a
/// [`Principal`] for the handlers, or answers 401.
pub(crate) async fn authenticate(
    State(state): State<WebState>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(token) = bearer(&request) else {
        return unauthorized();
    };
    match state.registry.authenticate(token).await {
        Ok(principal) => {
            tracing::debug!(user = %principal.user_id(), token = %principal.token_id(), "authenticated");
            request.extensions_mut().insert(principal);
            next.run(request).await
        }
        Err(AuthError::Invalid) => unauthorized(),
        Err(AuthError::Store(err)) => {
            tracing::error!(%err, "cannot check a bearer token");
            WebError(ApiError::new(
                ErrorCode::Unavailable,
                "cannot check credentials right now",
            ))
            .into_response()
        }
    }
}

impl From<RegistryError> for WebError {
    fn from(err: RegistryError) -> Self {
        let (code, message) = match err {
            RegistryError::Forbidden(scope) => (
                ErrorCode::Forbidden,
                format!("this token lacks the {scope} scope"),
            ),
            RegistryError::Validation(message) => (ErrorCode::ValidationFailed, message),
            RegistryError::NotFound => (ErrorCode::NotFound, "no such node".to_owned()),
            RegistryError::Ambiguous(candidates) => {
                let list: Vec<serde_json::Value> = candidates
                    .iter()
                    .map(|c| {
                        serde_json::json!({
                            "node_id": c.node_id,
                            "alias": c.alias,
                            "display_name": c.display_name,
                            "status": c.status.as_str(),
                        })
                    })
                    .collect();
                return Self(
                    ApiError::new(
                        ErrorCode::AmbiguousSelector,
                        "several nodes match; use one of their ids or aliases",
                    )
                    .with_details(serde_json::json!({ "candidates": list })),
                );
            }
            RegistryError::InvalidTransition(transition) => {
                (ErrorCode::Conflict, transition.to_string())
            }
            RegistryError::Conflict(message) => (ErrorCode::Conflict, message),
            RegistryError::Store(_) | RegistryError::Audit(_) => {
                tracing::error!(%err, "registry operation failed");
                return Self::internal();
            }
        };
        Self(ApiError::new(code, message))
    }
}

/// JSON body extractor whose rejections use the error envelope and never
/// repeat the body: only the position of a problem is reported.
pub(crate) struct ApiJson<T>(pub T);

impl<T, S> FromRequest<S> for ApiJson<T>
where
    T: serde::de::DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = WebError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(body_error(&rejection)),
        }
    }
}

fn body_error(rejection: &JsonRejection) -> WebError {
    let message = match rejection {
        JsonRejection::MissingJsonContentType(_) => {
            "expected a JSON body (Content-Type: application/json)".to_owned()
        }
        JsonRejection::JsonSyntaxError(err) => position("request body is not valid JSON", err),
        JsonRejection::JsonDataError(err) => {
            position("request body does not match this route's schema", err)
        }
        _ => "cannot read the request body".to_owned(),
    };
    WebError(ApiError::new(ErrorCode::ValidationFailed, message))
}

/// `what` plus the line and column of the first problem, taken from the
/// underlying `serde_json` error (its message may contain body values).
fn position(what: &str, err: &dyn std::error::Error) -> String {
    let mut source = err.source();
    while let Some(inner) = source {
        if let Some(json) = inner.downcast_ref::<serde_json::Error>() {
            return format!("{what} (line {}, column {})", json.line(), json.column());
        }
        source = inner.source();
    }
    what.to_owned()
}

fn node_id(
    path: Result<Path<String>, axum::extract::rejection::PathRejection>,
) -> Result<String, WebError> {
    path.map(|Path(id)| id)
        .map_err(|_| WebError(ApiError::new(ErrorCode::NotFound, "no such node")))
}

pub(crate) async fn whoami(Extension(principal): Extension<Principal>) -> Json<WhoAmI> {
    Json(WhoAmI {
        user_id: principal.user_id().to_owned(),
        user: principal.user().to_owned(),
        role: principal.role().as_str().to_owned(),
        scopes: principal
            .scopes()
            .iter()
            .map(|scope| scope.as_str().to_owned())
            .collect(),
        token_id: principal.token_id().to_owned(),
        expires_at: principal.expires_at().map(|at| at.0),
    })
}

pub(crate) async fn pending_nodes(
    State(state): State<WebState>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<PendingNodes>, WebError> {
    let nodes = state.registry.pending_nodes(&principal).await?;
    Ok(Json(PendingNodes {
        nodes: nodes
            .into_iter()
            .map(|node| PendingNode {
                node_id: node.node_id,
                hostname: node.hostname,
                fingerprint: node.fingerprint,
                os: node.os,
                arch: node.arch,
                agent_ver: node.agent_ver,
                enrolled_at: node.enrolled_at.0,
                last_seen: node.last_seen.map(|at| at.0),
            })
            .collect(),
    }))
}

fn prefill(details: NodeDetails) -> Prefill {
    Prefill {
        display_name: details.display_name,
        alias: details.alias,
        owner: details.owner,
        role: details.role,
        site_id: details.site_id,
        device_type: details.device_type,
        purpose: details.purpose,
        tags: details.tags,
    }
}

pub(crate) async fn create_enroll_token(
    State(state): State<WebState>,
    Extension(principal): Extension<Principal>,
    ApiJson(body): ApiJson<CreateEnrollToken>,
) -> Result<(StatusCode, Json<EnrollTokenCreated>), WebError> {
    let ttl = std::time::Duration::from_secs(body.ttl_s.unwrap_or(DEFAULT_ENROLL_TTL_S));
    let issued = match body.max_uses {
        None | Some(1) => {
            state
                .registry
                .create_enroll_token(
                    &principal,
                    NewEnrollToken {
                        ttl,
                        prefill: body.prefill.map(prefill),
                        reason: body.reason,
                    },
                )
                .await?
        }
        Some(max_uses) => {
            if body.prefill.is_some() {
                return Err(WebError(ApiError::new(
                    ErrorCode::ValidationFailed,
                    "a pre-filled token enrols one node: max_uses must be 1",
                )));
            }
            state
                .registry
                .create_installer_token(
                    &principal,
                    NewInstallerToken {
                        ttl,
                        max_uses,
                        reason: body.reason,
                    },
                )
                .await?
        }
    };
    Ok((
        StatusCode::CREATED,
        Json(EnrollTokenCreated {
            token_id: issued.token_id,
            token: issued.secret.expose().to_owned(),
            expires_at: issued.expires_at.0,
            prefilled: issued.prefilled,
            max_uses: issued.max_uses,
            join: state.join.clone(),
        }),
    ))
}

pub(crate) async fn approve_node(
    State(state): State<WebState>,
    Extension(principal): Extension<Principal>,
    path: Result<Path<String>, axum::extract::rejection::PathRejection>,
    ApiJson(body): ApiJson<ApproveNode>,
) -> Result<Json<Node>, WebError> {
    let node_id = node_id(path)?;
    let node = state
        .registry
        .approve(
            &principal,
            &node_id,
            Approval {
                display_name: body.display_name,
                alias: body.alias,
                owner: body.owner,
                role: body.role,
                site_id: body.site_id,
                device_type: body.device_type,
                purpose: body.purpose,
                tags: body.tags,
                reason: body.reason.unwrap_or_default(),
            },
        )
        .await?;
    Ok(Json(node_body(node)))
}

/// The API form of a registry node.
pub(crate) fn node_body(node: spawn_orch_registry::Node) -> Node {
    Node {
        node_id: node.node_id,
        display_name: node.display_name,
        alias: node.alias,
        owner: node.owner,
        role: node.role,
        site_id: node.site_id,
        device_type: node.device_type,
        purpose: node.purpose,
        hostname: node.hostname,
        os: node.os,
        arch: node.arch,
        agent_ver: node.agent_ver,
        status: node.status.as_str().to_owned(),
        fingerprint: node.fingerprint,
        identity_flag: node.identity_flag,
        created_at: node.created_at.0,
        approved_at: node.approved_at.map(|at| at.0),
        last_seen: node.last_seen.map(|at| at.0),
        tags: node.tags,
    }
}

pub(crate) async fn deny_node(
    State(state): State<WebState>,
    Extension(principal): Extension<Principal>,
    path: Result<Path<String>, axum::extract::rejection::PathRejection>,
    ApiJson(body): ApiJson<DenyNode>,
) -> Result<Json<NodeStatusChanged>, WebError> {
    let node_id = node_id(path)?;
    state
        .registry
        .deny(
            &principal,
            &node_id,
            body.reason.as_deref().unwrap_or_default(),
        )
        .await?;
    Ok(Json(NodeStatusChanged {
        node_id,
        status: "revoked".to_owned(),
    }))
}

#[cfg(test)]
mod tests {
    use axum::body::Body;

    use super::*;

    fn with_auth(value: &str) -> Request {
        Request::builder()
            .header(header::AUTHORIZATION, value)
            .body(Body::empty())
            .unwrap_or_default()
    }

    #[test]
    fn bearer_parsing_is_strict() {
        assert_eq!(bearer(&with_auth("Bearer st_x")), Some("st_x"));
        assert_eq!(bearer(&with_auth("bearer st_x")), Some("st_x"));
        for bad in [
            "Bearer",
            "Bearer ",
            "Basic st_x",
            "Bearer  st_x",
            "Bearer st_x y",
            "st_x",
        ] {
            assert_eq!(bearer(&with_auth(bad)), None, "{bad:?}");
        }
    }
}
