use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Frame {
    writer: Uuid,
    session_ref: Option<Uuid>,
    profile: Uuid,
    project: String,
    path: String,
    session: String,
    event: Event,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Event {
    Ready {
        binding: Option<String>,
        #[serde(default)]
        mode: Mode,
        version: String,
        title: Option<String>,
        busy: bool,
        capabilities: Vec<String>,
    },
    State {
        busy: bool,
    },
    Dispatch {
        correlation_id: Uuid,
        node_id: Uuid,
        op: route::Op,
        mode: returns::Mode,
    },
    ResultAck {
        request_id: Uuid,
        event_id: Uuid,
        mode: returns::Mode,
        turn_id: Option<String>,
    },
    ResultDeferred {
        request_id: Uuid,
        event_id: Uuid,
        mode: returns::Mode,
    },
    Tick,
    Close,
    Claim {
        request_id: Uuid,
    },
    Busy {
        request_id: Uuid,
    },
    Started {
        request_id: Uuid,
        turn_id: String,
    },
    Completed {
        request_id: Uuid,
        turn_id: String,
        text: Option<String>,
    },
    Failed {
        request_id: Uuid,
        turn_id: String,
    },
    Cancelled {
        request_id: Uuid,
        turn_id: String,
    },
}
fn idle() -> Value {
    json!({"type":"idle"})
}
fn withdraw(id: Uuid) -> Value {
    json!({"type":"withdrawn","request_id":id})
}
fn instruction(kind: &str, o: &Order) -> Value {
    json!({"type":kind,"request_id":o.request_id,"source":o.source,"message":o.message})
}

pub(super) async fn bridge(
    State(s): State<AppState>,
    Extension(c): Extension<ConnectionIdentity>,
    h: HeaderMap,
    Json(f): Json<Frame>,
) -> ApiResult<Value> {
    s.owner(&h, &c)?;
    let local = s.instance.card.node_id;
    if let Event::Ready {
        binding,
        mode,
        version,
        title,
        busy,
        capabilities,
    } = f.event
    {
        if f.session_ref.is_some()
            || f.session.is_empty()
            || f.session.len() > 512
            || capabilities.len() > 12
            || capabilities.iter().any(|cap| cap.len() > 32)
        {
            return Err(denied().into());
        }
        let p = s.store.native_profile(f.profile)?;
        let project = s.store.project(&f.project)?;
        let agent = p.harness.as_str().to_owned();
        if project.path != FilePath::new(&f.path) || !project.path.is_dir() {
            return Err(denied().into());
        }
        let host = Host {
            binding,
            verified_at: None,
            invalidated: false,
            executable: None,
            mode,
            session_ref: Uuid::new_v4(),
            profile: f.profile,
            installation: p.installation,
            project_id: f.project,
            path: f.path,
            identity_hash: hash(format!("{}|{}", agent, hash(f.session.as_bytes())).as_bytes()),
            agent,
            title: title
                .unwrap_or_default()
                .chars()
                .filter(|ch| !ch.is_control())
                .take(120)
                .collect(),
            version,
            capabilities,
            writer: f.writer,
            busy,
            seen: now(),
        };
        s.store.live(|db| {
            if !host.current(db)? || !host.supported() {
                return Err(denied());
            }
            host.save(db)
        })?;
        return Ok(Json(
            json!({"type":"registered","session_ref":host.session_ref}),
        ));
    }
    let session = f.session_ref.ok_or_else(denied)?;
    if let Event::Dispatch {
        correlation_id,
        node_id,
        op,
        mode,
    } = f.event
    {
        let host = s.store.live(|db| {
            let host = db.find::<Host>(Hosts, session)?.ok_or_else(denied)?;
            if host.mode != Mode::Live
                || host.writer != f.writer
                || host.profile != f.profile
                || !returns::ready(db, &host)?
            {
                return Err(denied());
            }
            Ok(host)
        })?;
        return Ok(Json(
            match returns::dispatch(&s, host, node_id, op, mode).await {
                Ok(Json(result)) => {
                    json!({"type":"reply","correlation_id":correlation_id,"ok":true,"result":result})
                }
                Err(e) => {
                    json!({"type":"reply","correlation_id":correlation_id,"ok":false,"result":{"code":e.0.code}})
                }
            },
        ));
    }
    let tick = matches!(f.event, Event::Tick);
    let mut authorization = None;
    if let Event::Claim { request_id } = f.event {
        let o = s.store.live(|db| {
            let host = db.find::<Host>(Hosts, session)?.ok_or_else(denied)?;
            let o = db.find::<Order>(Orders, request_id)?.ok_or_else(unknown)?;
            if o.session_ref != session || host.writer != f.writer {
                return Err(denied());
            }
            Ok(o)
        })?;
        if o.status == Queued {
            let check =
                tokio::time::timeout(std::time::Duration::from_secs(3), route::can_start(&s, &o))
                    .await;
            let policy = s.task_decision(Actor {
                node_id: o.source,
                owner: o.source == local,
            });
            authorization = Some((check.ok().and_then(Result::ok), policy));
        }
    }
    let event = s.store.live(|db| {
        let mut host = db.find::<Host>(Hosts, session)?.ok_or_else(denied)?;
        if host.writer != f.writer
            || host.profile != f.profile
            || host.path != f.path
            || host.project_id != f.project
        {
            return Err(denied());
        }
        let mut orders = db.pending::<Order>(session)?;
        for o in &mut orders {
            if !o.status.done() {
                o.refresh(db, Some(&host), local)?
            }
        }
        let active = orders.iter().position(|o| o.status.active());
        let next = orders.iter().position(|o| o.status == Queued);
        match f.event {
            Event::Ready { .. } | Event::Dispatch { .. } => return Err(conflict()),
            Event::ResultAck {
                request_id,
                event_id,
                mode,
                turn_id,
            } => returns::confirm(db, &host, request_id, event_id, mode, turn_id, false)?,
            Event::ResultDeferred {
                request_id,
                event_id,
                mode,
            } => returns::confirm(db, &host, request_id, event_id, mode, None, true)?,
            Event::Close => {
                host.seen = 0;
                host.save(db)?;
                for o in &mut orders {
                    if o.status.active() {
                        o.refresh(db, Some(&host), local)?
                    }
                }
            }
            Event::State { busy } => {
                if !host.online() {
                    return Err(conflict());
                }
                host.seen = now();
                host.busy = busy;
                host.save(db)?;
            }
            Event::Tick => {
                if (!host.online() || !host.current(db)?) && active.is_none() {
                    return Err(conflict());
                }
                if let Some(i) = active {
                    let o = &mut orders[i];
                    if o.status == Stopping
                        && (o.turn_id.is_some() || host.mode != Mode::Live)
                        && !o.stop_sent
                        && host.capabilities.iter().any(|cap| cap == "cancel")
                    {
                        o.stop_sent = true;
                        o.save(db)?;
                        return Ok(json!({"type":"cancel","request_id":o.request_id}));
                    }
                } else if let Some(i) = next
                    && !host.busy
                    && host.current(db)?
                {
                    return Ok(instruction("offer", &orders[i]));
                }
            }
            Event::Claim { request_id } => {
                let Some(i) = next else {
                    return Ok(withdraw(request_id));
                };
                let o = &mut orders[i];
                if o.request_id != request_id
                    || !host.online()
                    || host.busy
                    || active.is_some()
                    || !host.current(db)?
                    || fs::canonicalize(&host.path).ok().as_deref()
                        != Some(FilePath::new(&host.path))
                {
                    return Ok(withdraw(request_id));
                }
                if !o.verification && !host.verified() {
                    o.stop(db, true)?;
                    return Ok(withdraw(request_id));
                }
                match authorization {
                    Some((Some(false), _)) | Some((_, Decision::Denied)) => o.stop(db, true)?,
                    Some((Some(true), Decision::ApprovalRequired)) if !o.approved => {
                        o.status = PendingApproval;
                        o.save(db)?;
                    }
                    Some((Some(true), _)) => {
                        o.status = Claimed;
                        o.save(db)?;
                        return Ok(instruction("execute", o));
                    }
                    _ => {}
                }
                return Ok(withdraw(request_id));
            }
            Event::Busy { request_id } => {
                host.busy = true;
                host.save(db)?;
                if let Some(i) = active {
                    let o = &mut orders[i];
                    if o.request_id == request_id && o.turn_id.is_none() {
                        match o.status {
                            Claimed => o.status = Queued,
                            Stopping => o.status = if o.revoked { Revoked } else { Cancelled },
                            _ => return Err(conflict()),
                        }
                        o.save(db)?;
                    }
                }
            }
            Event::Started {
                request_id,
                turn_id,
            } => {
                let o = &mut orders[active.ok_or_else(conflict)?];
                if o.request_id != request_id
                    || turn_id.is_empty()
                    || turn_id.len() > 512
                    || o.turn_id.is_some()
                {
                    return Err(conflict());
                }
                o.turn_id = Some(turn_id);
                if o.status != Stopping {
                    o.status = Running;
                }
                o.save(db)?;
            }
            event => {
                let o = &mut orders[active.ok_or_else(conflict)?];
                finish(db, o, event, local)?;
                if o.verification && o.status == Completed && host.current(db)? && host.online() {
                    host.verified_at = Some(now());
                    host.save(db)?;
                }
                return Ok(json!({"type":"ack","request_id":o.request_id}));
            }
        }
        Ok(idle())
    })?;
    if tick
        && event["type"] == "idle"
        && let Some(frame) = returns::poll(&s, session, f.writer).await?
    {
        return Ok(Json(frame));
    }
    Ok(Json(event))
}
fn finish(db: &Ledger, o: &mut Order, event: Event, local: Uuid) -> Result<()> {
    let (id, turn, status, text) = match event {
        Event::Completed {
            request_id,
            turn_id,
            text,
        } => (request_id, turn_id, Completed, text),
        Event::Failed {
            request_id,
            turn_id,
        } => (request_id, turn_id, Failed, None),
        Event::Cancelled {
            request_id,
            turn_id,
        } => (request_id, turn_id, Cancelled, None),
        _ => return Err(conflict()),
    };
    if o.request_id != id || o.turn_id.as_ref() != Some(&turn) {
        return Err(conflict());
    }
    if o.valid(db, local)? == Some(true) && o.status != Stopping {
        o.preview = text.map(|s| s.chars().take(16000).collect());
    }
    o.status = if o.revoked { Revoked } else { status };
    o.save(db)
}

/// Recover only a matching terminal event journaled by this host. Neither
/// absence of an intent nor a disconnected process proves a failed execution.
pub(super) fn reconcile(db: &Ledger, s: &AppState, host: &Host, o: &mut Order) -> Result<()> {
    let base = s
        .instance
        .dir
        .join("native-host-intents")
        .join(host.profile.to_string())
        .join(o.request_id.to_string());
    let read = |path: &FilePath| -> Result<Value> {
        let meta = fs::symlink_metadata(path).map_err(|_| conflict())?;
        if !meta.is_file() || meta.len() > 4096 {
            return Err(conflict());
        }
        serde_json::from_slice(&fs::read(path).map_err(|_| conflict())?).map_err(|_| conflict())
    };
    let intent = read(&base)?;
    let session = intent["session"].as_str().ok_or_else(conflict)?;
    let digest = hash(json!([o.source, o.message]).to_string().as_bytes());
    if hash(format!("{}|{}", host.agent, session).as_bytes()) != host.identity_hash
        || intent["digest"] != digest
    {
        return Err(conflict());
    }
    let start = read(&base.with_extension("started"))?;
    let turn = start["turn_id"].as_str().ok_or_else(conflict)?;
    if turn.is_empty() || o.turn_id.as_deref().is_some_and(|t| t != turn) {
        return Err(conflict());
    }
    o.turn_id = Some(turn.to_string());
    let event =
        serde_json::from_value(read(&base.with_extension("end"))?).map_err(|_| conflict())?;
    finish(db, o, event, s.instance.card.node_id)
}
