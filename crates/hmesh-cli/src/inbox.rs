//! Aggregate owner actions. Never turn a stale list or a caller-supplied path
//! into authorization. The daemon must accept the exact action at decision time.
use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;
use hmesh_transport::Client;
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

#[derive(Subcommand)]
pub(super) enum Command {
    List,
    /// Inspect the precise pending action, including the prompt for live requests.
    Show {
        id: String,
        #[arg(long)]
        key: Option<String>,
    },
    /// Pair approvals require an independently checked fingerprint. Tool decisions require the event key.
    Approve {
        id: String,
        #[arg(long)]
        expect_fingerprint: Option<String>,
        #[arg(long)]
        key: Option<String>,
    },
    Reject {
        id: String,
        #[arg(long)]
        key: Option<String>,
    },
    /// Check the named artifact against the expected JSON. Does not override a verdict.
    Verify {
        id: String,
        #[arg(long)]
        artifact: std::path::PathBuf,
        #[arg(long)]
        expect_json: String,
    },
    /// Emit a new snapshot on change until interrupted (JSON lines with --json).
    Watch {
        #[arg(long,default_value_t=3,value_parser=clap::value_parser!(u64).range(1..=300))]
        interval: u64,
        #[arg(long)]
        once: bool,
    },
}
struct Item {
    kind: &'static str,
    id: Uuid,
    detail: Value,
}
impl Item {
    fn new(kind: &'static str, id: &Value, detail: Value) -> Result<Self> {
        Ok(Self {
            kind,
            id: serde_json::from_value(id.clone())?,
            detail,
        })
    }
    fn brief(&self) -> Value {
        let d = &self.detail;
        let mut row =
            json!({"id":format!("{}:{}",self.kind,self.id),"kind":self.kind,"status":d["status"]});
        for key in [
            "title",
            "agent",
            "agent_name",
            "project_id",
            "source",
            "expires_at",
            "acceptance",
            "peer_id",
        ] {
            if let Some(v) = d.get(key) {
                row[key] = v.clone();
            }
        }
        if self.kind == "pair" {
            row["computer"] = d["card"]["display_name"].clone();
        }
        if self.kind == "permission" {
            row["key"] = d["permission"]["key"].clone();
        }
        row
    }
}
fn rows<'a>(data: &'a Value, key: &str) -> Result<&'a [Value]> {
    data[key]
        .as_array()
        .map(Vec::as_slice)
        .with_context(|| format!("missing {key} in daemon response"))
}

async fn permission_requests(client: &Client, id: Uuid) -> Result<Vec<Value>> {
    let mut after = 0;
    let mut pending = std::collections::BTreeMap::new();
    loop {
        let page: Value = client
            .get(&format!("/local/sessions/{id}/events?after={after}&wait=0"))
            .await?;
        if page["session"]["status"] != "waiting_permission" {
            return Ok(vec![]);
        }
        let events = rows(&page, "events")?;
        if events.is_empty() {
            break;
        }
        for event in events {
            let payload = &event["payload"];
            match event["kind"].as_str() {
                Some("permission_request") => {
                    let key = payload["key"].as_str().context("missing tool key")?;
                    ensure!(
                        !key.is_empty()
                            && key
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
                        "invalid tool key"
                    );
                    pending.insert(key.to_owned(), payload.clone());
                }
                Some("permission_resolved") => {
                    if let Some(key) = payload["key"].as_str() {
                        pending.remove(key);
                    }
                }
                Some("turn_end" | "error") => pending.clear(),
                _ => {}
            }
        }
        let next = page["next"].as_u64().context("missing event cursor")?;
        ensure!(next > after, "event cursor did not advance");
        after = next;
    }
    Ok(pending.into_values().collect())
}

async fn snapshot(client: &Client, local: Uuid) -> Result<Vec<Item>> {
    let (pairs, tasks, sessions, live) = tokio::try_join!(
        client.get::<Vec<Value>>("/local/pairs"),
        client.get::<Value>("/local/tasks"),
        client.get::<Value>("/local/sessions"),
        client.get::<Value>("/local/native-sessions/monitor")
    )?;
    let mut items = Vec::new();
    for p in pairs {
        if p["direction"] == "incoming"
            && p["status"] == "pending"
            && p["expires_at"].as_i64().unwrap_or_default() > hmesh_core::now()
        {
            items.push(Item::new("pair", &p["request_id"], p.clone())?);
        }
    }
    for t in rows(&tasks, "executions")? {
        let id = &t["task_id"];
        if t["status"] == "PENDING_APPROVAL" {
            items.push(Item::new("task", id, t.clone())?);
        } else if t["status"] == "SUCCEEDED" {
            let check = &tasks["acceptance"][id.as_str().context("missing task id")?]["state"];
            if matches!(check.as_str(), Some("pending" | "failed" | "unknown")) {
                let mut record = t.clone();
                record["acceptance"] = check.clone();
                items.push(Item::new("artifact", id, record)?);
            }
        }
    }
    let local = json!(local);
    for r in rows(&live, "requests")? {
        if r["status"] == "pending_approval" && r["target"] == local && r["delivery"] != "blocked" {
            items.push(Item::new("live", &r["request_id"], r.clone())?);
        }
    }
    for s in rows(&sessions, "sessions")?
        .iter()
        .chain(rows(&sessions, "remote")?.iter().map(|s| &s["session"]))
    {
        let id = &s["session_id"];
        let here = s["node_id"] == local;
        if here && s["status"] == "pending_approval" {
            items.push(Item::new("session", id, s.clone())?);
        } else if s["status"] == "waiting_permission"
            && ((s["approver"] == "local" && here)
                || (s["approver"] == "origin" && s["origin"]["node_id"] == local))
        {
            for request in permission_requests(client, serde_json::from_value(id.clone())?).await? {
                let mut detail = s.clone();
                detail["permission"] = request;
                items.push(Item::new("permission", id, detail)?);
            }
        }
    }
    items.sort_by_key(|item| (item.kind, item.id));
    Ok(items)
}

fn select<'a>(items: &'a [Item], selector: &str, key: Option<&str>) -> Result<&'a Item> {
    let (prefix, id) = selector
        .split_once(':')
        .map_or((None, selector), |(kind, id)| (Some(kind), id));
    let id = Uuid::parse_str(id)?;
    let mut found = items.iter().filter(|item| {
        item.id == id
            && prefix.is_none_or(|k| k == item.kind)
            && key.is_none_or(|key| {
                item.kind == "permission" && item.detail["permission"]["key"] == key
            })
    });
    let item = found
        .next()
        .context("item is no longer actionable here; refresh with hmesh inbox")?;
    ensure!(
        found.next().is_none(),
        "ambiguous item; specify kind:uuid and a tool --key if applicable"
    );
    Ok(item)
}

pub(super) async fn run(
    client: &Client,
    command: Option<Command>,
    as_json: bool,
) -> Result<Option<Value>> {
    let command = command.unwrap_or(Command::List);
    let status: Value = client.get("/local/status").await?;
    let local = serde_json::from_value(status["node"]["node_id"].clone())?;
    let mut last = None;
    loop {
        let items = snapshot(client, local).await?;
        let summary = json!({"items":items.iter().map(Item::brief).collect::<Vec<_>>()});
        match &command {
            Command::List | Command::Watch { once: true, .. } => return Ok(Some(summary)),
            Command::Watch { interval, .. } => {
                if last.as_ref() != Some(&summary) {
                    if as_json {
                        println!("{summary}")
                    } else {
                        println!("{}", serde_json::to_string_pretty(&summary)?)
                    }
                    last = Some(summary);
                }
                tokio::select! {_=tokio::time::sleep(Duration::from_secs(*interval))=>continue,_=tokio::signal::ctrl_c()=>return Ok(None)}
            }
            Command::Show { id, key } => {
                let item = select(&items, id, key.as_deref())?;
                let detail = if item.kind == "live" {
                    client
                        .post(
                            "/local/native-sessions/manage",
                            &json!({"action":"inspect","request_id":item.id}),
                        )
                        .await?
                } else {
                    item.detail.clone()
                };
                return Ok(Some(json!({"item":item.brief(),"detail":detail})));
            }
            Command::Verify {
                id,
                artifact,
                expect_json,
            } => {
                let item = select(&items, id, None)?;
                ensure!(item.kind == "artifact", "expected a pending artifact check");
                let req = hmesh_daemon::VerificationRequest {
                    artifact: artifact.clone(),
                    expected: serde_json::from_str(expect_json)?,
                };
                return Ok(Some(
                    client
                        .post(&format!("/local/tasks/{}/verify", item.id), &req)
                        .await?,
                ));
            }
            Command::Approve { id, key, .. } | Command::Reject { id, key } => {
                let item = select(&items, id, key.as_deref())?;
                let allow = matches!(command, Command::Approve { .. });
                let action = if allow { "approve" } else { "reject" };
                let id = item.id;
                let fingerprint = if let Command::Approve {
                    expect_fingerprint, ..
                } = &command
                {
                    expect_fingerprint.as_ref()
                } else {
                    None
                };
                ensure!(
                    fingerprint.is_none() || item.kind == "pair",
                    "fingerprints are only valid for pairing"
                );
                let (path, body) = match item.kind {
                    "pair" if allow => (
                        "/local/pairs/approve".into(),
                        json!({"request_id":id,"expected_fingerprint":fingerprint.context("check the other device and pass --expect-fingerprint")?}),
                    ),
                    "pair" => ("/local/pairs/decline".into(), json!({"request_id":id})),
                    "task" => (format!("/local/tasks/{id}/{action}"), json!({})),
                    "session" => (format!("/local/sessions/{id}/{action}"), json!({})),
                    "live" => (
                        "/local/native-sessions/manage".into(),
                        json!({"action":action,"request_id":id}),
                    ),
                    "permission" => {
                        let key = key
                            .as_deref()
                            .context("inspect the requested tool and pass --key")?;
                        (
                            format!("/local/sessions/{id}/permissions/{key}"),
                            json!({"allow":allow}),
                        )
                    }
                    _ => bail!("use inbox verify with an artifact and expected JSON"),
                };
                return Ok(Some(client.post(&path, &body).await?));
            }
        }
    }
}
