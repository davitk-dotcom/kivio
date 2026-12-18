//! Thin `src-tauri` host bridge for `kivio_work::bots::remote`.

use super::{peer, routing, store::BotStore, tools::BotSendCallArgs};
use crate::{
    app_mcp::peers::{infer_caller_mode_limit, post_persistent_peer_action, Action},
    chat::{
        orchestration, orchestration_queue::OrchestrationQueue, storage::load_conversation,
        Conversation,
    },
    host::{AppHandle, Manager},
    peer_handoff::{
        self, ensure_service, AuthenticatedIncomingLink, LinkedSenderThread, PeerAccessLevel,
    },
};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};
use uuid::Uuid;

pub use kivio_work::bots::remote::{
    digest, eligible, is_origin, is_remote_message, message_id, pending, reserve, update_receipt,
    validate, Pending, Request,
};

fn authorize(app: &AppHandle, thread: &Conversation) -> Result<String, String> {
    let bot = thread.bot_id.as_deref().ok_or("跨设备发信需要 Bot 会话")?;
    if thread.archived
        || infer_caller_mode_limit(app, thread) != PeerAccessLevel::FullAccess
        || app
            .try_state::<OrchestrationQueue>()
            .is_none_or(|q| q.owner(&thread.id).is_some())
        || super::service(app).store.get_bot(bot)?.paused
    {
        return Err("当前会话没有跨设备发信权限".into());
    }
    peer_handoff::assert_not_fenced(
        peer_handoff::resolve_fencing_origin_in_app(app, &thread.id)?.as_ref(),
        "use linked Bots",
    )?;
    Ok(bot.to_owned())
}

pub(super) fn available(app: &AppHandle, thread: &Conversation) -> Vec<Value> {
    if thread.bot_id.is_none() || authorize(app, thread).is_err() {
        return vec![];
    }
    let Ok(svc) = ensure_service(app) else {
        return vec![];
    };
    svc.store()
        .outgoing_names()
        .into_iter()
        .filter_map(|(id, label)| {
            let link = svc.store().get_outgoing(id)?;
            eligible(&link).then(|| json!({"environment_id":id,"label":label}))
        })
        .collect()
}

async fn post(
    app: &AppHandle,
    thread: &Conversation,
    env: Uuid,
    req: Request,
) -> Result<Value, String> {
    let bot = authorize(app, thread)?;
    let service = ensure_service(app)?;
    let sender = LinkedSenderThread {
        environment_id: service.store().environment_id().to_string(),
        thread_id: thread.id.clone(),
        title: super::service(app).store.get_bot(&bot)?.name,
    };
    post_persistent_peer_action(
        service.store(),
        env,
        &Action::Bot { request: req },
        Some(infer_caller_mode_limit(app, thread)),
        Some(&sender),
    )
    .await
}

pub(super) async fn call(
    app: &AppHandle,
    thread: &Conversation,
    env: Uuid,
    args: &BotSendCallArgs,
) -> Result<Value, String> {
    let bot = authorize(app, thread)?;
    let svc = ensure_service(app)?;
    let link = svc
        .store()
        .get_outgoing(env)
        .filter(eligible)
        .ok_or("该设备没有可用的完整宿主连接")?;
    if args.action == "list" {
        return post(app, thread, env, Request::Directory).await;
    }
    if args.action != "send" || args.destination()? != routing::SendDestination::Home {
        return Err("跨设备仅支持 list 和向 Bot 主话题 send".into());
    }
    let last = thread.messages.iter().rev().find(|m| m.role == "user");
    if last.is_some_and(|m| is_remote_message(&m.id)) {
        return Err("请直接答复本次跨设备协作，避免循环转交".into());
    }
    let required = |v: &Option<String>| {
        v.clone()
            .filter(|s| !s.trim().is_empty())
            .ok_or("缺少目标 ID、用途、主题、正文或 operation_key")
    };
    let (to, purpose, subject, body, key) = (
        required(&args.to)?,
        required(&args.purpose)?,
        required(&args.subject)?,
        required(&args.body)?,
        required(&args.operation_key)?,
    );
    validate(&to, &purpose, &subject, &body)?;
    let operation = digest(&[&thread.id, &bot, &key]);
    let fingerprint = digest(&[
        &env.to_string(),
        &link.linked_at,
        &to,
        &purpose,
        &subject,
        &body,
    ]);
    let store = &super::service(app).store;
    let (fresh, mut phase) = store.with_conn(|conn| {
        reserve(
            conn,
            &operation,
            &fingerprint,
            env,
            &link.linked_at,
            &thread.id,
            &bot,
            "pending",
        )
    })?;
    if fresh {
        phase = dispatch_once(
            app,
            thread,
            env,
            &operation,
            Request::Send {
                operation: operation.clone(),
                to,
                expected_home: None,
                purpose,
                subject,
                body,
            },
        )
        .await?;
    }
    // A local reservation (including older pending rows) proves no admission.
    // Keep the public 'pending' status for acknowledged work awaiting a reply.
    let status = match phase.as_str() {
        "pending" => "unconfirmed",
        "accepted" => "pending",
        "failed_queued" => "queued",
        "queued" => {
            let reply = message_id(&["reply", &operation]);
            if thread.messages.iter().any(|m| m.id == reply) {
                "delivered"
            } else {
                "queued"
            }
        }
        other => other,
    };
    let note = match status {
        "pending" => "对端已受理，结果会自动返回本话题，请结束本轮等待。",
        "unconfirmed" => "未确认对端是否已受理，请勿重复发送或报告完成。",
        "queued" => "答复正在排队送回本话题，请等待回执。",
        "delivered" => "答复已进入本话题，请查看回执。",
        "failed" => "协作或答复投递失败，请查看本话题和目标设备。",
        _ => "协作已停止，连接或发起话题已变更。",
    };
    Ok(json!({"operation":operation,"status":status,"environment_id":env,"note":note}))
}

// Only a positive receipt proves admission. After a transport failure the
// watcher asks for status by the same operation ID and never resubmits.
async fn dispatch_once(
    app: &AppHandle,
    thread: &Conversation,
    env: Uuid,
    operation: &str,
    request: Request,
) -> Result<String, String> {
    let response = post(app, thread, env, request).await;
    let next = match response.as_ref().ok().and_then(|r| r["phase"].as_str()) {
        Some("queued") => "accepted",
        Some("detached") => "detached",
        Some("failed") => "failed",
        _ => "pending",
    };
    super::service(app).store.with_conn(|conn| {
        conn.query_row(
            "UPDATE bot_remote_receipts SET phase = CASE WHEN phase = 'pending'
               THEN ?2 ELSE phase END WHERE operation=?1 RETURNING phase",
            params![operation, next],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())
    })
}

pub(crate) async fn receive(
    app: &AppHandle,
    link: &AuthenticatedIncomingLink,
    request: Request,
) -> Result<Value, String> {
    let sender = link.sender_thread.as_ref().ok_or("Missing sender")?;
    if link.effective_access != PeerAccessLevel::FullAccess
        || link.link_access != PeerAccessLevel::FullAccess
        || link.repeatable_task.is_some()
        || link.anchor_thread_id.is_some()
        || sender.thread_id.is_empty()
        || link.peer_environment_id.is_none()
        || sender.environment_id.parse::<Uuid>().ok() != link.peer_environment_id
    {
        return Err("Bot messaging requires an unrestricted host link".into());
    }
    let bots = super::try_service(app).ok_or("Bots unavailable")?;
    let svc = ensure_service(app)?;
    let active = || {
        if svc.store().is_incoming_active(link.link_id) {
            Ok(())
        } else {
            Err("Link revoked")
        }
    };
    active()?;
    let store = &bots.store;
    let operation = match &request {
        Request::Directory => {
            let entries: Vec<_> = store
                .list_bots()
                .into_iter()
                .filter(|bot| bot.home_conversation_id.is_some())
                .map(|bot| json!({"id":bot.id, "name":bot.name, "paused":bot.paused}))
                .collect();
            return Ok(json!({"bots":entries}));
        }
        Request::Send { operation, .. } | Request::Status { operation } => operation,
    };
    if operation.len() != 64 || !operation.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("Invalid operation".into());
    }
    let origin = format!(
        "remote_bot:{}",
        digest(&[&link.link_id.to_string(), &sender.thread_id])
    );
    receive_request(
        app,
        origin,
        &format!("{} · {}", link.peer_label, sender.title),
        operation.clone(),
        request,
        active,
    )
    .await
}

async fn receive_request(
    app: &AppHandle,
    origin: String,
    label: &str,
    operation: String,
    request: Request,
    active: impl Fn() -> Result<(), &'static str>,
) -> Result<Value, String> {
    let bots = super::try_service(app).ok_or("Bots unavailable")?;
    let store = &bots.store;
    let id = message_id(&["request", &origin, &operation]);
    let Request::Send {
        to,
        expected_home,
        purpose,
        subject,
        body,
        ..
    } = request
    else {
        let status = peer::request_status(store, &id, Some(&origin))?;
        return Ok(match status {
            Some(s) => json!({"phase":s.phase,"detail":s.detail}),
            None => json!({"phase":"unconfirmed"}),
        });
    };
    validate(&to, &purpose, &subject, &body)?;
    let _lock = bots.peer_send_lock.lock().await;
    active()?;
    // The operation key belongs to this authenticated source and request.
    // An acknowledgement lost after commit cannot cause a second queue entry.
    if peer::request_status(store, &id, Some(&origin))?.is_some() {
        return Ok(json!({"phase":"queued"}));
    }
    let target = match store.get_bot(&to) {
        Ok(bot) if bot.id == to => bot,
        _ if expected_home.is_some() => return Ok(json!({"phase":"detached"})),
        _ => return Err("Bot unavailable".into()),
    };
    if expected_home.is_some() && target.home_conversation_id != expected_home {
        return Ok(json!({"phase":"detached"}));
    }
    let home = target
        .home_conversation_id
        .as_deref()
        .ok_or("No home topic")?;
    bots.ensure_available(&target.id)?;
    routing::validate_receiving_topic(app, &load_conversation(app, home)?, &target.id)?;
    let label = label
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | '"'))
        .take(120)
        .collect();
    let args = peer::PeerSendArgs {
        from_bot_id: None,
        from_label: Some(label),
        from_conversation_id: origin.clone(),
        triggering_message_id: None,
        to_target: target.id.clone(),
        purpose,
        subject,
        body,
        destination: routing::SendDestination::Home,
    };
    let admitted = peer::admit_peer_send(store, &args)?.map_err(|_| "Unexpected duplicate")?;
    if admitted.to_bot_id != target.id {
        return Err("Bot changed".into());
    }
    active()?;
    peer::record_peer_request(store, &id, &origin, home, &admitted)?;
    bots.notify_peer_mail_changed();
    Ok(json!({"phase":"queued"}))
}

async fn settle(app: &AppHandle, item: &Pending) -> Result<&'static str, String> {
    // The local queue owns delivery after admission. A disconnected or
    // revoked link can no longer alter whether that delivery was committed.
    if item.workbench && !workbench::same_home(&super::service(app).store, &item.bot, &item.thread)
    {
        return Ok("detached");
    }
    let thread = load_conversation(app, &item.thread)?;
    if thread.archived || thread.bot_id.as_deref() != Some(&item.bot) {
        return Ok("detached");
    }
    let id = message_id(&["reply", &item.operation]);
    if let Some(reply) = thread.messages.iter().find(|m| m.id == id) {
        // May have crashed between enqueue and updating the receipt.
        return Ok(
            if item.phase == "failed_queued"
                || reply.content.starts_with("[跨设备 Bot 协作回执 · failed ·")
            {
                "failed"
            } else {
                "delivered"
            },
        );
    }
    if matches!(item.phase.as_str(), "queued" | "failed_queued") {
        let queue = app
            .try_state::<OrchestrationQueue>()
            .ok_or("Queue unavailable")?;
        let job = queue.get(orchestration::BOT_EVENT_OWNER, &id)?;
        if job.thread_id != item.thread {
            return Ok("detached");
        }
        if job.status.is_pending()
            || job.status == crate::chat::orchestration_queue::QueueStatus::Completed
        {
            // The job may have finished just after we read the transcript.
            return Err("Awaiting persisted reply".into());
        }
        return Ok("failed");
    }
    let env = item
        .environment
        .parse::<Uuid>()
        .map_err(|e| e.to_string())?;
    let svc = ensure_service(app)?;
    let route = paired::outgoing(&super::service(app).store, &item.operation)?;
    let still_linked = || {
        if let Some(route) = &route {
            return route.binding == item.linked_at && paired::outgoing_active(route, app);
        }
        svc.store()
            .get_outgoing(env)
            .is_some_and(|l| l.linked_at == item.linked_at && eligible(&l))
    };
    if !still_linked() {
        return Ok("revoked");
    }
    if item.phase == "ready" {
        workbench::dispatch(app, &thread, env, &item.operation).await?;
        // dispatch owns the ready -> pending -> accepted transitions.
        return Ok("ready");
    }
    let result = if let Some(route) = route.as_ref() {
        if authorize(app, &thread)? != item.bot {
            return Ok("detached");
        }
        paired::poll(route, app, env, &item.operation).await?
    } else {
        post(
            app,
            &thread,
            env,
            Request::Status {
                operation: item.operation.clone(),
            },
        )
        .await?
    };
    let phase = result["phase"].as_str().unwrap_or_default();
    match phase {
        "revoked" => return Ok("revoked"),
        "detached" => return Ok("detached"),
        "completed" | "failed" | "needs_input" => {}
        "queued" | "working" | "waiting" | "reply_pending" => return Ok("accepted"),
        // Missing history is not proof that an accepted request failed.
        "unconfirmed" if item.phase == "pending" && now_secs() - item.created >= 90 => {
            return Ok("unconfirmed");
        }
        "unconfirmed" => return Err("Remote receipt not yet available".into()),
        _ => return Err("Unexpected remote Bot receipt".into()),
    }
    if !still_linked() {
        return Ok("revoked");
    }
    let source = load_conversation(app, &item.thread)?;
    if authorize(app, &source)? != item.bot
        || (item.workbench
            && !workbench::same_home(&super::service(app).store, &item.bot, &item.thread))
    {
        return Ok("detached");
    }
    let text = result["detail"]
        .as_str()
        .unwrap_or("目标未能完成请求")
        .replace("</peer_bot_reply", "</peer_bot\u{2060}_reply");
    let asking = phase == "needs_input";
    let id = if asking {
        let question_id = message_id(&["question", &item.operation, &text]);
        if source.messages.iter().any(|m| m.id == question_id) {
            return Ok("accepted");
        }
        question_id
    } else {
        id
    };
    let context = if item.workbench {
        workbench::original_context(&super::service(app).store, &item.operation)?
    } else {
        String::new()
    };
    let message = format!("[跨设备 Bot 协作回执 · {phase} · {} · {}]\n{context}以下是对方的回复，请结合原任务继续处理。\n\n<peer_bot_reply>\n{text}\n</peer_bot_reply>",
        item.environment, item.operation,
    );
    orchestration::enqueue_peer_bot_message(app, Some(&item.bot), &item.thread, &message, &id)
        .await?;
    Ok(match phase {
        "needs_input" => "accepted",
        "failed" => "failed_queued",
        _ => "queued",
    })
}

pub(super) fn watch_replies(app: AppHandle) {
    crate::host::async_runtime::spawn(async move {
        let Some(bots) = super::try_service(&app) else {
            return;
        };
        let mut next_cleanup = 0;
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            if now_secs() >= next_cleanup {
                paired::expire(&bots.store);
                next_cleanup = now_secs() + 300;
            }
            let Ok(batch) = pending(&bots.store) else {
                continue;
            };
            use futures::{stream, StreamExt};
            let mut receipts = stream::FuturesUnordered::new();
            for item in &batch {
                let host = &app;
                receipts.push(async move { (item, settle(host, item).await) });
            }
            while let Some((item, outcome)) = receipts.next().await {
                let _ = update_receipt(&bots.store, item, outcome.ok());
            }
        }
    });
}

pub(crate) mod paired {
    use super::{digest, workbench::Route, Request};
    use crate::{
        bots::{
            service,
            store::{now_secs, BotStore},
        },
        host::{AppHandle, Manager},
        kivio_link::crypto::EnvironmentSigningKey,
        peer_handoff::ensure_service,
        remote_web::{full_session_active, RemoteWebGateway},
    };
    use rusqlite::{params, OptionalExtension};
    use serde_json::{json, Value};
    use std::{sync::Arc, time::Duration};
    use uuid::Uuid;

    pub use kivio_work::bots::remote::paired::*;

    fn identity(app: &AppHandle) -> Result<(Uuid, EnvironmentSigningKey), String> {
        let gateway = app.try_state::<Arc<RemoteWebGateway>>().ok_or(DENIED)?;
        Ok((
            ensure_service(app)?.store().environment_id(),
            gateway.kivio_link().connector().signing_key().clone(),
        ))
    }

    pub(super) fn identify(app: &AppHandle) -> Result<Value, String> {
        let (env, key) = identity(app)?;
        Ok(json!({"status":"paired","sourceEnvironmentId":env,"sourceKey":key.public_key_pem()}))
    }

    fn valid(app: &AppHandle, session: Option<Uuid>, expires: i64) -> bool {
        now_secs() < expires && session.is_none_or(|id| full_session_active(app, id))
    }

    pub(super) fn prepare(
        app: &AppHandle,
        route: &Route,
        session: Option<Uuid>,
        source: Uuid,
        source_key: &str,
        url: &str,
        body: &str,
    ) -> Result<Value, String> {
        let (env, key) = identity(app)?;
        let base = origin(url)?;
        let store = &service(app).store;
        if env != route.environment_id
            || source == env
            || !workbench::same_home(store, &route.to_bot_id, &route.to_home_conversation_id)
            || source_key.len() > 512
            || decode_pem_or_b64_ed25519_public_key(source_key).is_err()
        {
            return Err(DENIED.into());
        }
        let target_key = key.public_key_pem();
        let hash = binding(route, source, source_key, target_key, &base, body);
        let operation = route.operation();
        let expiry = now_secs() + TTL;
        let expires=store.with_conn(|db|{
        db.execute("INSERT INTO bot_transfer_grants(operation,binding,source_environment,source_key_hash,target_bot,target_home,purpose,session_id,expires_at,original_body)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10) ON CONFLICT(operation) DO NOTHING",
            params![operation,hash,source.to_string(),digest(&[source_key]),route.to_bot_id,route.to_home_conversation_id,route.purpose,session.map(|s|s.to_string()),expiry,body])
            .map_err(|e|e.to_string())?;
        db.query_row("SELECT expires_at FROM bot_transfer_grants WHERE operation=?1 AND binding=?2 AND session_id IS ?3",
            params![operation,hash,session.map(|s|s.to_string())], |r|r.get(0)).map_err(|_|DENIED.into())
    })?;
        if !valid(app, session, expires) {
            return Err(DENIED.into());
        }
        let proof = signed(
            &key,
            INTRO,
            env,
            source,
            &operation,
            json!({"binding":hash,"expires":expires}),
        )?;
        Ok(json!({"targetKey":target_key,"proof":proof}))
    }

    pub(super) fn authorize_route(
        app: &AppHandle,
        route: &Route,
        session: Option<Uuid>,
        body: &str,
        proof: Proof,
    ) -> Result<Outgoing, String> {
        let (source, key) = identity(app)?;
        let base = origin(&proof.base_url)?;
        let hash = binding(
            route,
            source,
            key.public_key_pem(),
            &proof.target_key,
            &base,
            body,
        );
        let (signed, id) = verify(
            &proof.proof,
            &proof.target_key,
            INTRO,
            route.environment_id,
            source,
        )?;
        let expires = signed["expires"].as_i64().ok_or(DENIED)?;
        if id != route.operation()
            || signed["binding"] != hash
            || expires > now_secs() + TTL + 30
            || !valid(app, session, expires)
        {
            return Err(DENIED.into());
        }
        Ok(Outgoing {
            origin: base,
            key_hash: digest(&[&proof.target_key]),
            binding: hash,
            session,
            expires,
        })
    }

    pub(super) fn outgoing_active(out: &Outgoing, app: &AppHandle) -> bool {
        valid(app, out.session, out.expires)
    }

    pub(super) async fn poll(
        out: &Outgoing,
        app: &AppHandle,
        target: Uuid,
        operation: &str,
    ) -> Result<Value, String> {
        let (source, key) = identity(app)?;
        let base = origin(&out.origin)?;
        let (private, public) = ephemeral()?;
        let nonce = Uuid::new_v4().to_string();
        let proof = signed(
            &key,
            POLL,
            source,
            target,
            &nonce,
            json!({"binding":out.binding,"ephemeral":public}),
        )?;
        let mut response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| DENIED)?
            .post(format!("{base}/api/v1/bots/transfer"))
            .header("x-remote-client", "1")
            .header("Origin", &base)
            .json(&json!({"operation":operation,"proof":proof,"sourceKey":key.public_key_pem()}))
            .send()
            .await
            .map_err(|_| "Task destination offline")?;
        if !response.status().is_success() {
            return Err(DENIED.into());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| DENIED)? {
            if bytes.len() + chunk.len() > 512 * 1024 {
                return Err(DENIED.into());
            }
            bytes.extend_from_slice(&chunk);
        }
        let reply: Value = serde_json::from_slice(&bytes).map_err(|_| DENIED)?;
        let target_key = reply["targetKey"].as_str().ok_or(DENIED)?;
        if digest(&[target_key]) != out.key_hash {
            return Err(DENIED.into());
        }
        let (payload, id) = verify(
            reply["proof"].as_str().ok_or(DENIED)?,
            target_key,
            RESULT,
            target,
            source,
        )?;
        if id != nonce {
            return Err(DENIED.into());
        }
        open(private, &payload, &nonce)
    }

    pub(crate) async fn exchange(app: &AppHandle, payload: Value) -> Result<Value, String> {
        let op = payload["operation"]
            .as_str()
            .filter(|s| s.len() == 64)
            .ok_or(DENIED)?;
        let key = payload["sourceKey"].as_str().ok_or(DENIED)?;
        let bots = service(app);
        let grant=bots.store.with_conn(|db|{
        db.query_row("SELECT binding,source_environment,source_key_hash,target_bot,target_home,purpose,session_id,expires_at,original_body,closed_reason
            FROM bot_transfer_grants WHERE operation=?1",[op],|r|Ok(Grant{
                binding:r.get(0)?,source:r.get(1)?,key_hash:r.get(2)?,bot:r.get(3)?,home:r.get(4)?,
                purpose:r.get(5)?,session_id:r.get(6)?,expires:r.get(7)?,body:r.get(8)?,closed_reason:r.get(9)?,
            })).map_err(|_|DENIED.to_owned())
    })?;
        if grant.key_hash != digest(&[key]) {
            return Err(DENIED.into());
        }
        let (target, signer) = identity(app)?;
        let source = grant.source.parse().map_err(|_| DENIED)?;
        let (request, nonce) = verify(
            payload["proof"].as_str().ok_or(DENIED)?,
            key,
            POLL,
            source,
            target,
        )?;
        if request["binding"] != grant.binding {
            return Err(DENIED.into());
        }
        let other = request["ephemeral"].as_str().ok_or(DENIED)?;
        let session = session(grant.session_id)?;
        let active = || {
            valid(app, session, grant.expires)
                .then_some(())
                .ok_or(DENIED)
        };
        let result = if active().is_err() {
            json!({"phase":"revoked"})
        } else if let Some(reason) = grant.closed_reason {
            json!({"phase":reason})
        } else {
            let origin = format!("remote_bot:{}", grant.binding);
            let intent = match grant.body {
                Some(body) => Request::Send {
                    operation: op.to_owned(),
                    to: grant.bot,
                    expected_home: Some(grant.home),
                    purpose: grant.purpose,
                    subject: workbench::SUBJECT.into(),
                    body,
                },
                None => Request::Status {
                    operation: op.to_owned(),
                },
            };
            super::receive_request(app, origin, "用户转交", op.to_owned(), intent, active).await?
        };
        // Mail is committed first. A crash here is safe because the recipient
        // derives one immutable message ID before accepting a request.
        if let Some(phase @ ("queued" | "detached" | "revoked")) = result["phase"].as_str() {
            // A lost acknowledgement after detachment must replay the same refusal.
            // Recreating a topic cannot release its predecessor's staged request.
            let reason = (phase != "queued").then_some(phase);
            bots.store.with_conn(|db| {
                db.execute(
                    "UPDATE bot_transfer_grants SET original_body=NULL,closed_reason=?2
                 WHERE operation=?1 AND original_body IS NOT NULL",
                    params![op, reason],
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
            })?;
        }
        let sealed = seal(other, &result, &nonce)?;
        let proof = signed(&signer, RESULT, target, source, &nonce, sealed)?;
        Ok(json!({"proof":proof,"targetKey":signer.public_key_pem()}))
    }
}

pub(crate) mod workbench {
    use super::{
        authorize, digest, dispatch_once, eligible, message_id, paired, reserve, validate, Request,
    };
    use crate::{
        bots::{peer, service, store::BotStore},
        chat::storage::load_conversation,
        host::AppHandle,
        peer_handoff::ensure_service,
    };
    use rusqlite::params;
    use serde_json::{json, Value};
    use uuid::Uuid;

    pub use kivio_work::bots::remote::workbench::*;

    pub(crate) async fn execute(
        app: &AppHandle,
        input: HostTransferInput,
        session: Option<Uuid>,
    ) -> Result<Value, String> {
        let bots = service(app);
        let store = &bots.store;
        let (route, submission, base_url) = match input {
            HostTransferInput::List => return Ok(json!({"items":receipts(store, None)?})),
            HostTransferInput::Status(route) => return lookup(store, &route),
            HostTransferInput::Check { route, base_url } => (route, None, base_url),
            HostTransferInput::Prepare {
                route,
                source_environment_id,
                source_key,
                base_url,
                body,
            } => {
                validate(&route.to_bot_id, &route.purpose, SUBJECT, &body)?;
                return paired::prepare(
                    app,
                    &route,
                    session,
                    source_environment_id,
                    &source_key,
                    &base_url,
                    &body,
                );
            }
            HostTransferInput::Send {
                route,
                body,
                paired,
            } => (route, Some((body, paired)), None),
        };
        let svc = ensure_service(app)?;
        let env = route.environment_id;
        if env == svc.store().environment_id() || route.to_home_conversation_id.trim().is_empty() {
            return Err("Invalid host transfer target".into());
        }
        if !same_home(store, &route.bot_id, &route.home_conversation_id) {
            return Err("Source Bot home changed".into());
        }
        let thread = load_conversation(app, &route.home_conversation_id)?;
        let link = svc.store().get_outgoing(env).filter(eligible);
        let authorized = authorize(app, &thread).is_ok_and(|bot| bot == route.bot_id);
        let Some((body, proof)) = submission else {
            if authorized && link.is_some() {
                return Ok(json!({"status":"available"}));
            }
            if authorized
                && base_url
                    .as_deref()
                    .is_some_and(|url| paired::origin(url).is_ok())
            {
                return paired::identify(app);
            }
            return Ok(json!({"status":"unavailable"}));
        };
        if !authorized {
            return Err("Host transfer unavailable".into());
        }
        validate(&route.to_bot_id, &route.purpose, SUBJECT, &body)?;
        if let Some(proof) = proof {
            let outbound = paired::authorize_route(app, &route, session, &body, proof)?;
            // The first signed poll consumes this exact pre-authorized work item.
            // A crash before the first poll or an interrupted RPC needs no client retry.
            stage(store, &route, &outbound.binding, &body, Some(&outbound))?;
            return lookup(store, &route);
        }
        let link = link.ok_or("Host transfer unavailable")?;
        if stage(store, &route, &link.linked_at, &body, None)? {
            // The watcher also claims ready rows after a restart or an abandoned RPC.
            // A concurrent replay only reads the existing receipt.
            // The task outlives a cancelled WebSocket/HTTP request.
            let host = app.clone();
            let operation = route.operation();
            crate::host::async_runtime::spawn(async move {
                dispatch(&host, &thread, env, &operation).await
            })
            .await
            .map_err(|e| e.to_string())??;
        }
        lookup(store, &route)
    }

    pub(super) async fn dispatch(
        app: &AppHandle,
        thread: &Conversation,
        env: Uuid,
        operation: &str,
    ) -> Result<(), String> {
        authorize(app, thread)?;
        if let Some(request) = claim(&service(app).store, operation)? {
            dispatch_once(app, thread, env, operation, request).await?;
        }
        Ok(())
    }
}
