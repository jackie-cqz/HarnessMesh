//! WorkBuddy exposes account-level presence, not a selected window. Keep
//! platform consent separate from local MCP and never infer an execution.
use super::*;
use std::io::{IsTerminal, Read};

const STATUS: &str = "https://www.workbuddy.cn/openapi/v2/localassistant";
pub(super) async fn status(local: &Local<'_>, confirm: Option<&str>) -> Result<Value> {
    ensure!(
        local.pack.id == "workbuddy",
        "this pack has no platform status API"
    );
    let plan = install::plan(
        local,
        json!({"action":"platform_status","method":"GET","url":STATUS,
        "permission":"user.localassistant.readable","sends_task":false,"target_verified":false}),
        confirm,
    )?;
    if confirm.is_none() {
        return Ok(plan);
    }
    local.active()?;
    // Never take credentials from argv, write them to disk or follow redirects.
    ensure!(
        !std::io::stdin().is_terminal(),
        "supply a read-only OAuth token from a secure source on stdin"
    );
    let mut input = String::new();
    std::io::stdin().take(8193).read_to_string(&mut input)?;
    let token = input.trim();
    ensure!(
        input.len() <= 8192 && !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic()),
        "invalid OAuth token"
    );
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(8))
        .build()?;
    let mut response = client
        .get(STATUS)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("platform status unavailable"))?;
    ensure!(
        response.status().is_success(),
        "platform status not authorized or unavailable"
    );
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            body.len() + chunk.len() <= 16384,
            "oversized status response"
        );
        body.extend_from_slice(&chunk);
    }
    project_status(serde_json::from_slice(&body)?)
}

fn project_status(raw: Value) -> Result<Value> {
    ensure!(raw["code"] == 0, "platform did not confirm status");
    let online = raw["data"]["online"]
        .as_bool()
        .context("missing platform presence")?;
    Ok(
        json!({"online":online,"target_verified":false,"forwarding":false,"status":"checking",
        "reason":"account presence does not identify the selected computer or session"}),
    )
}
#[test]
fn presence_or_message_ack_does_not_report_a_completed_turn() {
    let v = project_status(json!({"code":0,"data":{"online":true,"message_id":"a"}})).unwrap();
    assert_eq!(v["status"], "checking");
    assert_eq!(v["forwarding"], false);
    assert!(project_status(json!({"code":0,"data":{"message_id":"a"}})).is_err());
}
