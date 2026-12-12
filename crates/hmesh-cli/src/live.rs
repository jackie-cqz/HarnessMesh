//! JSON-lines transport for native plugins. Only this local process holds the
//! owner client. Host events cannot select an endpoint or another writer.
use super::*;
use hmesh_transport::Client;
use std::{
    io::{BufRead, Read, Write},
    time::Duration,
};

#[derive(clap::Args)]
pub(super) struct Bridge {
    #[arg(long)]
    profile: Uuid,
    #[arg(long)]
    project: String,
    #[arg(long)]
    session: String,
}

pub(super) async fn bridge(mut client: Client, instance: &Instance, args: &Bridge) -> Result<()> {
    let path = fs::canonicalize(std::env::current_dir()?)?;
    let writer = Uuid::new_v4();
    let (tx, mut rx) = tokio::sync::mpsc::channel(32);
    std::thread::spawn(move || {
        let mut reader = std::io::stdin().lock();
        loop {
            let mut line = String::new();
            if !matches!(
                reader.by_ref().take(256 * 1024).read_line(&mut line),
                Ok(1..)
            ) || !line.ends_with('\n')
            {
                break;
            }
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                break;
            };
            if value["type"] == "ready" && value.get("mode").is_some() {
                break;
            }
            if !matches!(
                value["type"].as_str(),
                Some(
                    "ready"
                        | "dispatch"
                        | "state"
                        | "claim"
                        | "busy"
                        | "started"
                        | "completed"
                        | "failed"
                        | "cancelled"
                        | "result_deferred"
                        | "result_ack"
                )
            ) || tx.blocking_send(value).is_err()
            {
                break;
            }
        }
    });
    let mut poll = tokio::time::interval(Duration::from_millis(500));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut session_ref = Value::Null;
    loop {
        let event = tokio::select! {
            biased;
            frame=rx.recv()=>frame.unwrap_or_else(||json!({"type":"close"})),
            _=poll.tick(), if !session_ref.is_null()=>json!({"type":"tick"})
        };
        let frame = json!({"writer":writer,"session_ref":session_ref,"profile":args.profile,"session":args.session,
            "project":args.project,"path":path,"event":event});
        // Reconnect to a restarted local daemon only for idempotent frames.
        // Never resubmit claim, execute, push, or terminal events on uncertainty.
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        let v: Value = loop {
            match client.post("/local/native-sessions/bridge", &frame).await {
                Ok(v) => break v,
                Err(e)
                    if e.code == ErrorCode::PeerUnreachable
                        && matches!(
                            event["type"].as_str(),
                            Some("tick" | "state" | "result_ack")
                        )
                        && std::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    if let Ok(fresh) = hmesh_daemon::local_client(instance) {
                        client = fresh
                    }
                }
                Err(e) => return Err(e.into()),
            }
        };
        if event["type"] == "close" {
            return Ok(());
        }
        if v["type"] == "registered" {
            session_ref = v["session_ref"].clone();
        }
        if v["type"] != "idle" {
            let mut stream = std::io::stdout().lock();
            writeln!(stream, "{v}")?;
            stream.flush()?;
        }
    }
}
#[derive(Subcommand)]
pub(super) enum Command {
    /// List local original windows and their opaque session references.
    List,
    /// Start one explicit wake and report check in an idle original window.
    Verify {
        session_ref: Uuid,
        #[arg(long)]
        allow_model: bool,
    },
    /// Set the receiver-owned default folder for background requests.
    Default {
        profile: Uuid,
        #[arg(long)]
        project: String,
    },
    /// Serve a verified, tool-disabled native Pi CLI target until stopped.
    Background {
        #[arg(long)]
        project: String,
        #[arg(long, conflicts_with = "default")]
        resume: Option<String>,
        #[arg(long)]
        default: bool,
        #[arg(long)]
        return_text: bool,
        #[arg(long)]
        allow_model: bool,
    },
    /// List registered projects or register a local folder.
    Project {
        path: Option<PathBuf>,
    },
    /// Allow or deny inbound work from a paired computer.
    Device {
        node: Uuid,
        #[arg(value_parser=["enable","disable"])]
        access: String,
    },
    /// Grant one source profile access to this window.
    Share {
        session_ref: Uuid,
        #[arg(long)]
        source: Uuid,
        #[arg(long)]
        profile: Uuid,
        #[arg(long)]
        allow_result: bool,
    },
    Unshare {
        session_ref: Uuid,
        #[arg(long)]
        source: Uuid,
        #[arg(long)]
        profile: Uuid,
    },
    Release {
        session_ref: Uuid,
    },
    Approve {
        request_id: Uuid,
    },
    Stop {
        request_id: Uuid,
    },
    /// Recover an interrupted receipt only from a matching host journal.
    Reconcile {
        request_id: Uuid,
    },
    Monitor,
    Find {
        #[arg(long, default_value = "live")]
        mode: String,
        #[arg(long)]
        profile: Uuid,
        #[arg(long)]
        node: Uuid,
    },
    Send {
        #[arg(long, default_value = "live")]
        mode: String,
        #[arg(long)]
        profile: Uuid,
        #[arg(long)]
        node: Uuid,
        #[arg(long)]
        session_ref: Uuid,
        #[arg(long)]
        selection: String,
        #[arg(long)]
        request_id: Uuid,
        #[arg(long)]
        message: String,
    },
    Get {
        #[arg(long)]
        profile: Uuid,
        #[arg(long)]
        node: Uuid,
        request_id: Uuid,
    },
    Cancel {
        #[arg(long)]
        profile: Uuid,
        #[arg(long)]
        node: Uuid,
        request_id: Uuid,
    },
    Watch {
        #[arg(long)]
        profile: Uuid,
        #[arg(long)]
        node: Uuid,
        request_id: Uuid,
        #[arg(long, default_value_t = 180)]
        timeout: u64,
    },
}
async fn route(client: &Client, profile: &Uuid, node: &Uuid, op: Value) -> Result<Value> {
    Ok(client
        .post(
            "/local/native-sessions/route",
            &json!({"profile":profile,"node_id":node,"op":op}),
        )
        .await?)
}
pub(super) async fn run(client: &Client, dir: &std::path::Path, cmd: &Command) -> Result<Value> {
    use Command::*;
    let body=match cmd{
        Project{path:None}=>return Ok(client.get("/local/projects").await?),
        Project{path:Some(path)}=>return Ok(client.post("/local/projects",&json!({"path":fs::canonicalize(path)?})).await?),
        Device{node,access}=>return Ok(client.post(&format!("/local/peers/{node}/device-grant"),&json!({"enabled":access=="enable"})).await?),
        Default{profile,project}=>json!({"action":"default","profile":profile,"project":project}),
        Background{project,resume,default,return_text,allow_model}=>{
            anyhow::ensure!(*allow_model,"background work requires explicit --allow-model");
            return background(client,dir,project,resume.as_deref(),*default,*return_text).await
        }
        Verify{session_ref,allow_model}=>{
            anyhow::ensure!(*allow_model,"one host turn requires --allow-model");
            let listing:Value=client.post("/local/native-sessions/manage",&json!({"action":"list"})).await?;
            let host=listing["sessions"].as_array().and_then(|v|v.iter().find(|h|h["session_ref"]==json!(session_ref))).context("unknown session")?;
            let executable=integrations::host_executable(host["agent"].as_str().context("unknown product")?).await?;
            json!({"action":"verify","session_ref":session_ref,"executable":executable})
        }
        Monitor=>return Ok(client.get("/local/native-sessions/monitor").await?),
        List=>json!({"action":"list"}),
        Share{session_ref,source,profile,allow_result}=>json!({"action":"share","session_ref":session_ref,"source":source,"profile":profile,"allow_result":allow_result}),
        Unshare{session_ref,source,profile}=>json!({"action":"unshare","session_ref":session_ref,"source":source,"profile":profile}),
        Release{session_ref}=>json!({"action":"release","session_ref":session_ref}),
        Approve{request_id}=>json!({"action":"approve","request_id":request_id}),
        Stop{request_id}=>json!({"action":"stop","request_id":request_id}),
        Reconcile{request_id}=>json!({"action":"reconcile","request_id":request_id}),
        Find{mode,profile,node}=>return route(client,profile,node,json!({"action":"find","mode":mode})).await,
        Send{mode,profile,node,session_ref,selection,request_id,message}=>return route(client,profile,node,json!({"action":"send","mode":mode,"session_ref":session_ref,"selection":selection,"request_id":request_id,"message":message})).await,
        Cancel{profile,node,request_id}=>return route(client,profile,node,json!({"action":"cancel","request_id":request_id})).await,
        Get{profile,node,request_id}|Watch{profile,node,request_id,..}=>{
            let start=std::time::Instant::now();
            loop{
                let out=route(client,profile,node,json!({"action":"get","request_id":request_id})).await?;
                if !matches!(cmd,Watch{timeout,..} if start.elapsed().as_secs()<*timeout) ||
                    matches!(out["status"].as_str(),Some("completed"|"failed"|"cancelled"|"revoked"|"checking")) {return Ok(out)}
                tokio::time::sleep(Duration::from_millis(750)).await;
            }
        }
    };
    Ok(client.post("/local/native-sessions/manage", &body).await?)
}

// Keep a CLI worker independent from extensions and ACP. The registered
// target is immutable: a changed installation requires a fresh owner grant.
async fn background(
    client: &Client,
    dir: &std::path::Path,
    project: &str,
    resume: Option<&str>,
    default: bool,
    return_text: bool,
) -> Result<Value> {
    let (profile, version, key) =
        integrations::background_identity(dir, "pi", project, resume).await?;
    let projects: Vec<hmesh_core::projects::Project> = client.get("/local/projects").await?;
    let project_info = projects
        .into_iter()
        .find(|p| p.project_id == project && !p.hidden)
        .context("project unavailable")?;
    let mode = if resume.is_some() {
        "resume"
    } else if default {
        "default"
    } else {
        "create"
    };
    let session = resume
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{profile}:{project}:{mode}"));
    let mut frame = json!({"writer":Uuid::new_v4(),"profile":profile,"session":session,"project":project,"path":project_info.path});
    async fn post(client: &Client, base: &Value, event: Value) -> Result<Value> {
        let mut frame = base.clone();
        frame["event"] = event;
        Ok(client.post("/local/native-sessions/bridge", &frame).await?)
    }
    let ready = json!({"type":"ready","mode":mode,"version":version,"title":project_info.name,
        "capabilities":[if resume.is_some(){"resume"}else{"create"},"report","cancel"],"busy":false});
    let registered = post(client, &frame, ready).await?;
    frame["session_ref"] = registered["session_ref"].clone();
    eprintln!("{registered}");
    let tick = json!({"type":"tick"});
    let mut interval = tokio::time::interval(Duration::from_millis(750));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut checked = std::time::Instant::now();
    loop {
        tokio::select! {
            _=tokio::signal::ctrl_c()=>return post(client,&frame,json!({"type":"close"})).await,
            _=interval.tick()=>{}
        }
        if checked.elapsed().as_secs() >= 6 {
            let current = integrations::background_identity(dir, "pi", project, resume).await;
            if !matches!(current,Ok((p,_,k)) if p==profile && k==key) {
                post(client, &frame, json!({"type":"close"})).await?;
                anyhow::bail!("background binding changed")
            }
            checked = std::time::Instant::now();
            post(client, &frame, json!({"type":"state","busy":false})).await?;
        }
        let offer = post(client, &frame, tick.clone()).await?;
        if offer["type"] != "offer" {
            continue;
        }
        let request_id = serde_json::from_value::<Uuid>(offer["request_id"].clone())?;
        let execute = post(
            client,
            &frame,
            json!({"type":"claim","request_id":request_id}),
        )
        .await?;
        if execute["type"] != "execute" {
            continue;
        }
        anyhow::ensure!(
            execute["request_id"] == offer["request_id"] && execute["message"] == offer["message"],
            "changed offer"
        );
        let message = execute["message"]
            .as_str()
            .context("missing message")?
            .to_owned();
        let run = integrations::background_run(dir, project, resume, &key, request_id, message);
        tokio::pin!(run);
        let result = loop {
            tokio::select! {
                done=&mut run=>break done?,
                _=interval.tick()=>{
                    post(client,&frame,json!({"type":"state","busy":true})).await?;
                    let v=post(client,&frame,tick.clone()).await?;
                    if v["type"]=="cancel" && v["request_id"]==execute["request_id"]{
                        post(client,&frame,json!({"type":"close"})).await?;
                        anyhow::bail!("stop requested, reconcile the original CLI attempt")
                    }
                }
            }
        };
        if result["status"] != "completed" || result["native_turn_id"].is_null() {
            post(client, &frame, json!({"type":"close"})).await?;
            anyhow::bail!("unconfirmed CLI attempt; inspect the original receipt")
        }
        let turn_id = &result["native_turn_id"];
        post(
            client,
            &frame,
            json!({"type":"started","request_id":request_id,"turn_id":turn_id}),
        )
        .await?;
        let mut end = json!({"type":"completed","request_id":request_id,"turn_id":turn_id});
        if return_text {
            end["text"] = json!(
                result["text"]
                    .as_str()
                    .unwrap_or_default()
                    .chars()
                    .take(16000)
                    .collect::<String>()
            );
        }
        post(client, &frame, end).await?;
        post(client, &frame, json!({"type":"state","busy":false})).await?;
    }
}
