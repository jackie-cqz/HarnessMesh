//! Presentation preferences stay in the browser. Node management is CLI-only.
use super::{Panel, error};
use axum::{
    Json, Router,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

macro_rules! script {
    ($name:literal) => {
        get(|| async {
            (
                [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                include_str!(concat!("../../../../web/panel/", $name)),
            )
        })
    };
}

pub(super) fn common() -> Router<Panel> {
    Router::new()
        .route("/assets/en.js", script!("en.js"))
        .route("/assets/i18n.js", script!("i18n.js"))
        .route("/assets/preferences.js", script!("preferences.js"))
        .route(
            "/assets/preferences.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../../../../web/panel/preferences.css"),
                )
            }),
        )
        .route("/api/release", get(release))
}

// Explicit user action only. No owner client, browser credentials, node data,
// redirects, or URLs supplied by the browser or by the response.
async fn latest() -> anyhow::Result<Option<String>> {
    let mut res = reqwest::Client::builder()
        .user_agent("HarnessMesh")
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()?
        .get("https://api.github.com/repos/jackie-cqz/HarnessMesh/releases/latest")
        .send()
        .await?;
    if res.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    anyhow::ensure!(res.status().is_success(), "release query failed");
    let mut body = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        anyhow::ensure!(body.len() + chunk.len() <= 512 * 1024, "release too large");
        body.extend_from_slice(&chunk);
    }
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
    }
    let tag = serde_json::from_slice::<Release>(&body)?.tag_name;
    anyhow::ensure!(
        !tag.is_empty() && tag.len() <= 80 && !tag.chars().any(char::is_control),
        "invalid tag"
    );
    Ok(Some(tag))
}

async fn release() -> Response {
    match latest().await {
        Ok(tag) => Json(json!({"tag":tag})).into_response(),
        Err(_) => error(StatusCode::BAD_GATEWAY, "UPDATE_CHECK_FAILED"),
    }
}
