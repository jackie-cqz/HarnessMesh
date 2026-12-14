use super::*;
use hmesh_core::request_events::{Command, Kind};

#[derive(Subcommand)]
pub(super) enum Action {
    Subscribe {
        kind: String,
        request_id: Uuid,
    },
    Unsubscribe {
        kind: String,
        request_id: Uuid,
    },
    List {
        #[arg(long, default_value_t = 0)]
        after: u64,
    },
    Ack {
        event_id: Uuid,
    },
    /// Stream notices without marking them read.
    Watch {
        #[arg(long, default_value_t = 0)]
        after: u64,
    },
}
fn kind(name: String) -> Result<Kind> {
    serde_json::from_value(json!(name)).context("expected task, session or live")
}
pub(super) async fn run(client: &hmesh_transport::Client, cmd: Action) -> Result<Option<Value>> {
    const PATH: &str = "/local/request-events";
    let cmd = match cmd {
        Action::Subscribe {
            kind: k,
            request_id,
        } => Command::Subscribe {
            kind: kind(k)?,
            request_id,
        },
        Action::Unsubscribe {
            kind: k,
            request_id,
        } => Command::Unsubscribe {
            kind: kind(k)?,
            request_id,
        },
        Action::Ack { event_id } => Command::Ack { event_id },
        Action::List { after } => Command::List { after },
        Action::Watch { mut after } => loop {
            let page: Value = client.post(PATH, &Command::List { after }).await?;
            for event in page["events"].as_array().context("missing events")? {
                println!("{event}")
            }
            after = page["next_after"]
                .as_u64()
                .context("missing event cursor")?;
            if page["more"] != true {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await
            }
        },
    };
    Ok(Some(client.post(PATH, &cmd).await?))
}
