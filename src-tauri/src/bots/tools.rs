//! Thin `src-tauri` host bridge for `kivio_work::bots::tools`.

use crate::host::{AppHandle, Manager};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::mcp::native_registry::NativeToolFuture;
use crate::mcp::registry::NativeToolContext;
use crate::mcp::types::{ChatToolDefinition, McpToolCallResult};

pub use kivio_work::bots::tools::*;

use super::items::{self, SaveBotItemArgs};
use super::peer::{self, PeerReplyKind, PeerSendArgs};
use super::routing::SendDestination;
use super::types::{BotCreateInput, BotItemLinkKind, BotItemQuestion, BotItemStatus};

fn has_any_bots(app: &AppHandle) -> bool {
    super::try_service(app).is_some_and(|bots| bots.store.has_any_bots())
}

fn can_mount_ordinary_bot_send(app: &AppHandle, conversation_id: &str) -> bool {
    let Some(bots) = super::try_service(app) else {
        return false;
    };
    if bots.store.has_any_bots() {
        return true;
    }
    if conversation_id.starts_with("conv_auto_") {
        return false;
    }
    crate::chat::storage::load_conversation(app, conversation_id)
        .is_ok_and(|conv| !conv.agent_runtime.is_chat())
}

pub fn append_tools(
    app: &AppHandle,
    conversation_id: &str,
    plan_mode: bool,
    tools: &mut Vec<ChatToolDefinition>,
) {
    let is_bot_conv = resolve_conversation_bot_id(app, conversation_id).is_some();
    if is_bot_conv {
        let mut items_def = bot_items_definition();
        if plan_mode {
            items_def.restrict_to_read_only_calls("plan");
        }
        tools.push(items_def);
        if !plan_mode {
            tools.push(bot_memory_forget_definition());
        }
        let mut send_def = bot_send_definition();
        if plan_mode {
            send_def.restrict_to_read_only_calls("plan");
        }
        tools.push(send_def);
    } else if can_mount_ordinary_bot_send(app, conversation_id) {
        let mut send_def = bot_send_definition();
        if plan_mode {
            send_def.restrict_to_read_only_calls("plan");
        }
        tools.push(send_def);
    }
}

pub fn mcp_definitions_for_conversation(
    app: &AppHandle,
    conversation_id: &str,
    writable: bool,
) -> Vec<Value> {
    let is_bot_conv = resolve_conversation_bot_id(app, conversation_id).is_some();
    let mut defs = Vec::with_capacity(3);
    if is_bot_conv {
        defs.push(bot_items_definition());
        if writable {
            defs.push(bot_memory_forget_definition());
        }
        defs.push(bot_send_definition());
    } else if super::try_service(app).is_some() && (writable || has_any_bots(app)) {
        defs.push(bot_send_definition());
    }
    defs.into_iter()
        .map(|def| {
            json!({
                "name": def.name,
                "description": def.description,
                "inputSchema": def.input_schema,
            })
        })
        .collect()
}

pub fn bot_items_definition() -> ChatToolDefinition {
    ChatToolDefinition {
        id: "native__bot_items".into(),
        name: BOT_ITEMS_TOOL.into(),
        description: BOT_ITEMS_DESCRIPTION.into(),
        source: "native".into(),
        server_id: None,
        server_name: Some("Kivio".into()),
        input_schema: bot_items_input_schema(),
        sensitive: false,
        annotations: None,
        output_schema: None,
    }
}

pub fn bot_memory_forget_definition() -> ChatToolDefinition {
    ChatToolDefinition {
        id: "native__bot_memory_forget".into(),
        name: BOT_MEMORY_FORGET_TOOL.into(),
        description: BOT_MEMORY_FORGET_DESCRIPTION.into(),
        source: "native".into(),
        server_id: None,
        server_name: Some("Kivio".into()),
        input_schema: bot_memory_forget_input_schema(),
        sensitive: false,
        annotations: None,
        output_schema: None,
    }
}

pub fn bot_send_definition() -> ChatToolDefinition {
    ChatToolDefinition {
        id: "native__bot_send".into(),
        name: BOT_SEND_TOOL.into(),
        description: BOT_SEND_DESCRIPTION.into(),
        source: "native".into(),
        server_id: None,
        server_name: Some("Kivio".into()),
        input_schema: bot_send_input_schema(),
        sensitive: false,
        annotations: None,
        output_schema: None,
    }
}

fn resolve_conversation_bot_id(app: &AppHandle, conversation_id: &str) -> Option<String> {
    if let Some((bot_id, _)) = crate::automation::parse_bot_conversation_id(conversation_id) {
        return Some(bot_id.to_string());
    }
    let conv = crate::chat::storage::load_conversation(app, conversation_id).ok()?;
    conv.bot_id.filter(|id| !id.trim().is_empty())
}

pub fn call_native_bot_items<'a>(
    app: &'a AppHandle,
    ctx: &'a NativeToolContext<'a>,
    _tool_name: &'a str,
    arguments: Value,
) -> NativeToolFuture<'a> {
    Box::pin(async move {
        let out = execute_bot_tool(app, &ctx.conversation_id, BOT_ITEMS_TOOL, &arguments).await?;
        Ok(text_result(out))
    })
}

pub fn call_native_bot_memory_forget<'a>(
    app: &'a AppHandle,
    ctx: &'a NativeToolContext<'a>,
    _tool_name: &'a str,
    arguments: Value,
) -> NativeToolFuture<'a> {
    Box::pin(async move {
        let out = execute_bot_tool(
            app,
            &ctx.conversation_id,
            BOT_MEMORY_FORGET_TOOL,
            &arguments,
        )
        .await?;
        Ok(text_result(out))
    })
}

pub fn call_native_bot_send<'a>(
    app: &'a AppHandle,
    ctx: &'a NativeToolContext<'a>,
    _tool_name: &'a str,
    mut arguments: Value,
) -> NativeToolFuture<'a> {
    Box::pin(async move {
        if !is_read_only_bot_tool_call(BOT_SEND_TOOL, &arguments) {
            if ctx.depth > 0 {
                return Err("子代理不能创建 Bot 或使用父会话身份发信".into());
            }
            if ctx.plan_state.mode == crate::chat::types::AgentPlanMode::Plan {
                return Err("当前执行为只读计划模式，无法创建 Bot 或发信".into());
            }
        }
        if let (Some(call), Some(args)) = (&ctx.tool_call_id, arguments.as_object_mut()) {
            if !ctx.run_id.is_empty() && !args.contains_key("operation_key") {
                // A provider may reuse a call ID in another round of the same run.
                use sha2::{Digest, Sha256};
                let scope = serde_json::to_vec(&(&ctx.run_id, ctx.round, call))
                    .map_err(|error| error.to_string())?;
                args.insert(
                    "operation_key".into(),
                    format!("native-{:x}", Sha256::digest(scope)).into(),
                );
            }
        }
        let out = execute_bot_tool(app, &ctx.conversation_id, BOT_SEND_TOOL, &arguments).await?;
        Ok(text_result(out))
    })
}

fn text_result(value: Value) -> McpToolCallResult {
    let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
    let mut res = crate::mcp::native_registry::text_tool_result(text);
    res.structured_content = Some(value);
    res
}

#[derive(Deserialize)]
struct BotItemsCallArgs {
    action: String,
    #[serde(default)]
    number: Option<i64>,
    #[serde(default)]
    include_closed: Option<bool>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    done_means: Option<String>,
    #[serde(default)]
    status: Option<BotItemStatus>,
    #[serde(default)]
    expected_version: Option<i64>,
    #[serde(default)]
    wait_summary: Option<String>,
    #[serde(default)]
    close_note: Option<String>,
    #[serde(default)]
    question: Option<BotItemQuestion>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    link_kind: Option<BotItemLinkKind>,
    #[serde(default, rename = "ref")]
    target_ref: Option<String>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    remove: Option<bool>,
}

#[derive(Deserialize)]
struct MemoryForgetArgs {
    facts: Vec<String>,
}

fn check_bot_role_workspace_boundary(
    app: &AppHandle,
    store: &super::store::BotStore,
    role: Option<&str>,
) -> Result<(), String> {
    let configured = app
        .try_state::<crate::state::AppState>()
        .map(|state| {
            state
                .settings_read()
                .chat_tools
                .native_tools
                .working_directory
                .clone()
        })
        .unwrap_or_default();
    let generic_ws = crate::native_tools::default_working_directory(&configured).ok();
    let user_home = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf());
    validate_bot_role_not_in_generic_workspace(
        generic_ws.as_deref(),
        user_home.as_deref(),
        store.root_dir(),
        role,
    )
}

fn resolve_requested_knowledge_base_ids(
    app: &AppHandle,
    requested: Option<&[String]>,
    allowed_for_bot: Option<&[String]>,
) -> Result<Option<Vec<String>>, String> {
    if requested.is_none() {
        return Ok(None);
    }
    let libraries = crate::chat::knowledge_base::load_libraries(app)?;
    let pairs: Vec<(&str, &str)> = libraries
        .iter()
        .map(|lib| (lib.id.as_str(), lib.name.as_str()))
        .collect();
    resolve_requested_knowledge_base_ids_from_pairs(&pairs, requested, allowed_for_bot)
}

/// Shared execution entrypoint for both built-in runtime and `Kivio-server` MCP.
pub async fn execute_bot_tool(
    app: &AppHandle,
    conversation_id: &str,
    tool_name: &str,
    arguments: &Value,
) -> Result<Value, String> {
    let bots = super::try_service(app).ok_or_else(|| "Bots 服务尚未初始化".to_string())?;
    let (loaded_conv, caller_bot) = if let Some((bot_id, _)) =
        crate::automation::parse_bot_conversation_id(conversation_id)
    {
        (None, Some(bots.store.get_bot(bot_id)?))
    } else {
        let conv = crate::chat::storage::load_conversation(app, conversation_id)?;
        let in_plan_mode = !conv.agent_runtime.is_chat()
            && conv.agent_plan_state.mode == crate::chat::types::AgentPlanMode::Plan;
        if in_plan_mode && !is_read_only_bot_tool_call(tool_name, arguments) {
            return Err(
                    "当前对话处于只读计划模式（Plan），仅允许调用 list / templates / get / items / chats 查询操作"
                        .to_string(),
                );
        }
        let bot = conv
            .bot_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(|id| bots.store.get_bot(id))
            .transpose()?;
        (Some(conv), bot)
    };
    let is_headless_automation = crate::automation::parse_bot_conversation_id(conversation_id)
        .is_some()
        || conversation_id.starts_with("conv_auto_");

    match tool_name {
        BOT_ITEMS_TOOL => {
            let bot = caller_bot.ok_or_else(|| {
                "当前对话不属于任何 Bot，无法直接改写事项看板；如需查看某个 Bot 的事项或移交任务，请调用 bot_send".to_string()
            })?;
            let args: BotItemsCallArgs = serde_json::from_value(arguments.clone())
                .map_err(|e| format!("bot_items 参数格式错误: {e}"))?;
            let actor = json!({ "kind": "bot", "id": bot.id, "name": bot.name });
            match args.action.as_str() {
                "list" => {
                    let list = items::list_items(
                        &bots.store,
                        &bot.id,
                        args.include_closed.unwrap_or(false),
                    )?;
                    Ok(json!({ "items": list }))
                }
                "get" => {
                    let num = args
                        .number
                        .ok_or_else(|| "bot_items(action=\"get\") 需要传入 number".to_string())?;
                    let detail = items::get_item_detail(&bots.store, &bot.id, num)?;
                    Ok(serde_json::to_value(detail).map_err(|e| e.to_string())?)
                }
                "save" => {
                    let owner_conv_id = if is_headless_automation {
                        bot.home_conversation_id
                            .as_deref()
                            .unwrap_or(conversation_id)
                    } else {
                        conversation_id
                    };
                    let previous = args
                        .number
                        .map(|number| {
                            bots.store.with_conn(|conn| {
                                items::load_item_by_number(conn, Some(&bot.id), number)
                            })
                        })
                        .transpose()?;
                    let item = items::save_item(
                        &bots.store,
                        &bot.id,
                        owner_conv_id,
                        SaveBotItemArgs {
                            number: args.number,
                            title: args.title,
                            description: args.description,
                            done_means: args.done_means,
                            status: args.status,
                            question: args.question,
                            wait_summary: args.wait_summary,
                            close_note: args.close_note,
                            expected_version: args.expected_version,
                            conversation_id: args
                                .number
                                .is_none()
                                .then(|| owner_conv_id.to_string()),
                            actor,
                            wake_on_working: false,
                        },
                    )?;
                    super::emit_changed(app);
                    if item.status == BotItemStatus::NeedsYou
                        && previous.as_ref().is_none_or(|before| {
                            before.status != BotItemStatus::NeedsYou
                                || before.question != item.question
                        })
                    {
                        let q_summary = item
                            .question
                            .as_ref()
                            .and_then(|q| {
                                q.comment
                                    .clone()
                                    .or_else(|| q.asks.first().map(|a| a.question.clone()))
                            })
                            .unwrap_or_else(|| item.description.clone());
                        crate::im::notify_proactive_for_bot(
                            app,
                            &bot.id,
                            &format!("{} · 事项 #{} 需要你拍板", bot.name, item.number),
                            &format!("**{}**\n\n{}", item.title, q_summary),
                        );
                    }
                    Ok(json!({ "item": item }))
                }
                "comment" => {
                    let num = args.number.ok_or_else(|| {
                        "bot_items(action=\"comment\") 需要传入 number".to_string()
                    })?;
                    let body = args
                        .body
                        .as_deref()
                        .ok_or_else(|| "bot_items(action=\"comment\") 需要传入 body".to_string())?;
                    let item =
                        items::add_comment(&bots.store, &bot.id, num, body, &actor, false, None)?;
                    super::emit_changed(app);
                    Ok(json!({ "item": item }))
                }
                "link" => {
                    let num = args
                        .number
                        .ok_or_else(|| "bot_items(action=\"link\") 需要传入 number".to_string())?;
                    let kind = args.link_kind.ok_or_else(|| {
                        "bot_items(action=\"link\") 需要传入 link_kind".to_string()
                    })?;
                    let target_ref = args
                        .target_ref
                        .as_deref()
                        .ok_or_else(|| "bot_items(action=\"link\") 需要传入 ref".to_string())?;
                    let item = items::set_link(
                        &bots.store,
                        &bot.id,
                        num,
                        kind,
                        target_ref,
                        args.label.as_deref(),
                        args.remove.unwrap_or(false),
                        &actor,
                    )?;
                    super::emit_changed(app);
                    Ok(json!({ "item": item }))
                }
                other => Err(format!("不支持的 bot_items action: {other}")),
            }
        }
        BOT_MEMORY_FORGET_TOOL => {
            let bot = caller_bot
                .ok_or_else(|| "当前对话不属于任何 Bot，无法调用 bot_memory_forget".to_string())?;
            let args: MemoryForgetArgs = serde_json::from_value(arguments.clone())
                .map_err(|e| format!("bot_memory_forget 参数格式错误: {e}"))?;
            let removed = bots.memory_turns.forget_facts(
                &bots.store,
                &bot.id,
                Some(conversation_id),
                &args.facts,
            )?;
            super::emit_changed(app);
            Ok(json!({
                "removedCount": removed,
                "authorizedFacts": args.facts.len(),
            }))
        }
        BOT_SEND_TOOL => {
            let args = BotSendCallArgs::parse(arguments)?;
            if arguments.get("environment_id").is_some() || arguments.get("environmentId").is_some()
            {
                let thread = loaded_conv
                    .as_ref()
                    .filter(|_| !is_headless_automation)
                    .ok_or("跨设备协作需要已授权的 Bot 会话")?;
                let environment = arguments["environment_id"]
                    .as_str()
                    .and_then(|v| v.parse().ok())
                    .ok_or("需要有效的 environment_id")?;
                return super::remote::call(app, thread, environment, &args).await;
            }
            if matches!(args.action.as_str(), "send" | "reply") {
                if let Some(conv) = loaded_conv.as_ref() {
                    // Ordinary Chat exposes bot_send for consultations and silent item notes.
                    // It has no Bot identity and cannot create or reply in bilateral history.
                    let ordinary_consultation = caller_bot.is_none()
                        && args.action == "send"
                        && conv.agent_runtime.is_chat()
                        && conv.agent_plan_state.mode != crate::chat::types::AgentPlanMode::Plan
                        && !matches!(
                            conv.agent_runtime.external_sandbox.as_deref(),
                            Some("plan" | "read-only" | "readonly" | "read_only")
                        );
                    if (crate::chat::orchestration::is_read_only(conv) && !ordinary_consultation)
                        || (conv.archived && !is_headless_automation)
                        || app
                            .try_state::<crate::chat::orchestration_queue::OrchestrationQueue>()
                            .is_some_and(|queue| queue.owner(conversation_id).is_some())
                    {
                        return Err("当前会话没有 Bot 发信权限".into());
                    }
                }
                if is_headless_automation
                    && !caller_bot.as_ref().is_some_and(|bot| {
                        bots.memory_turns
                            .is_active_bot_turn(&bot.id, conversation_id)
                    })
                {
                    return Err("无头工作流缺少当前 Bot 的执行授权".into());
                }
                let direct_reply = args.action == "reply" && args.reply_to.is_some();
                if direct_reply
                    || (args.action == "send"
                        && caller_bot.is_some()
                        && args.purpose.as_deref() != Some("status"))
                {
                    let caller = caller_bot.as_ref().ok_or("只有私聊双方的 Bot 可以回复")?;
                    let last_user = loaded_conv
                        .as_ref()
                        .and_then(|c| c.messages.iter().rev().find(|m| m.role == "user"));
                    let selected = last_user.and_then(|m| m.bot_direct_reply_to.as_deref());
                    let causal = last_user
                        .and_then(|m| m.bot_direct_message.as_ref())
                        .and_then(|reference| reference["messageId"].as_str());
                    return super::direct::write(
                        app,
                        caller,
                        conversation_id,
                        is_headless_automation,
                        causal,
                        selected,
                        &args,
                    )
                    .await;
                }
            }
            match args.action.as_str() {
                "templates" => Ok(templates_list_json()),
                "create" => {
                    if is_headless_automation {
                        return Err("无头自动化工作流运行中不能自动创建新 Bot".into());
                    }
                    let conv = loaded_conv
                        .as_ref()
                        .ok_or_else(|| "缺少发起创建的会话上下文".to_string())?;
                    if let (Some(caller), Some(op_key)) = (
                        caller_bot.as_ref(),
                        args.operation_key
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty()),
                    ) {
                        if let Some(existing_msg) = bots.store.direct_operation_receipt(
                            conversation_id,
                            &caller.id,
                            op_key,
                        )? {
                            let snap = bots.store.snapshot()?;
                            if let Some(summary) = snap
                                .bots
                                .into_iter()
                                .find(|s| s.bot.id == existing_msg.to_bot_id)
                            {
                                let receipt = super::direct::receipt(&bots.store, &existing_msg)?;
                                return Ok(build_bot_created_receipt(&summary, Some(receipt)));
                            }
                        }
                    }

                    let raw_name = args
                        .name
                        .as_deref()
                        .ok_or_else(|| "bot_send(action=\"create\") 需要传入 name".to_string())?;
                    let normalized_name = bots.store.validate_new_bot_name(raw_name)?;
                    let template_id = args
                        .template_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    if let Some(ref tid) = template_id {
                        if super::templates::find_template(tid).is_none() {
                            return Err(format!("未知的 Bot 模板: {tid}"));
                        }
                    }
                    let initial_task = prepare_create_initial_task(&args, &normalized_name)?;
                    let runtime_selection =
                        crate::chat::orchestration::resolve_bot_runtime_for_conversation(
                            app,
                            conv,
                            args.agent.as_deref(),
                            args.provider_id.as_deref(),
                            args.model.as_deref(),
                            args.reasoning.as_deref(),
                            arguments,
                        )
                        .await?;

                    let explicit_role = args
                        .role
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let effective_role = match (&explicit_role, &template_id, initial_task.as_ref())
                    {
                        (Some(r), _, _) => Some(r.clone()),
                        (None, None, Some((_, subj, _, _))) => {
                            Some(format!("负责处理与持续跟进：{subj}"))
                        }
                        _ => None,
                    };

                    check_bot_role_workspace_boundary(app, &bots.store, effective_role.as_deref())?;
                    let caller_bot_allowed_kbs = conv
                        .bot_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .map(|_| super::effective_knowledge_base_ids(app, conv));
                    let knowledge_base_ids = resolve_requested_knowledge_base_ids(
                        app,
                        args.knowledge_base_ids.as_deref(),
                        caller_bot_allowed_kbs.as_deref(),
                    )?;
                    let (summary, _home_conv) = super::create_bot_and_home_chat_with_kickoff(
                        app,
                        BotCreateInput {
                            name: normalized_name,
                            purpose: effective_role,
                            template_id,
                            include_schedules: args.include_schedules,
                            runtime: Some(runtime_selection),
                            knowledge_base_ids,
                            ..Default::default()
                        },
                        initial_task.is_none(),
                    )
                    .await?;

                    let delivery_receipt = if let Some((
                        delivery_purpose,
                        subject,
                        body,
                        destination,
                    )) = initial_task
                    {
                        if let Some(caller) = caller_bot.as_ref() {
                            let last_user = conv.messages.iter().rev().find(|m| m.role == "user");
                            let selected = last_user.and_then(|m| m.bot_direct_reply_to.as_deref());
                            let causal = last_user
                                .and_then(|m| m.bot_direct_message.as_ref())
                                .and_then(|reference| reference["messageId"].as_str());
                            let direct_args = BotSendCallArgs {
                                action: "send".to_string(),
                                name: None,
                                role: None,
                                template_id: None,
                                include_schedules: None,
                                agent: None,
                                provider_id: None,
                                model: None,
                                reasoning: None,
                                task: None,
                                knowledge_base_ids: None,
                                to: Some(summary.bot.id.clone()),
                                include_closed: None,
                                purpose: Some(delivery_purpose),
                                subject: Some(subject),
                                body: Some(body),
                                item_number: None,
                                conversation_id: None,
                                new_topic: args.new_topic,
                                request_id: None,
                                reply_kind: None,
                                reply_to: None,
                                kind: None,
                                operation_key: args.operation_key.clone(),
                            };
                            Some(
                                super::direct::write(
                                    app,
                                    caller,
                                    conversation_id,
                                    false,
                                    causal,
                                    selected,
                                    &direct_args,
                                )
                                .await?,
                            )
                        } else {
                            let triggering_msg_id = conv
                                .messages
                                .iter()
                                .rev()
                                .find(|m| m.role == "user")
                                .map(|m| m.id.clone());
                            let from_label = {
                                let t = conv.title.trim();
                                (!t.is_empty()
                                    && t
                                        != crate::chat::commands::title::PLACEHOLDER_CONVERSATION_TITLE)
                                    .then(|| t.to_string())
                            };
                            let receipt = peer::dispatch_peer_send(
                                app,
                                &bots.store,
                                PeerSendArgs {
                                    from_bot_id: None,
                                    from_label,
                                    from_conversation_id: conversation_id.to_string(),
                                    triggering_message_id: triggering_msg_id,
                                    to_target: summary.bot.id.clone(),
                                    purpose: delivery_purpose,
                                    subject,
                                    body,
                                    destination,
                                },
                            )
                            .await?;
                            super::emit_changed(app);
                            Some(serde_json::to_value(receipt).map_err(|e| e.to_string())?)
                        }
                    } else {
                        None
                    };

                    Ok(build_bot_created_receipt(&summary, delivery_receipt))
                }
                "list" => {
                    let caller_id = caller_bot.as_ref().map(|b| b.id.as_str());
                    let snapshot = bots.store.snapshot()?;
                    let entries: Vec<Value> = snapshot
                        .bots
                        .into_iter()
                        .filter(|s| caller_id != Some(s.bot.id.as_str()))
                        .map(|s| {
                            json!({
                                "id": s.bot.id,
                                "slug": s.bot.slug,
                                "name": s.bot.name,
                                "paused": s.bot.paused,
                                "soulSummary": s.soul_summary,
                                "homeConversationId": s.bot.home_conversation_id,
                                "knowledgeBaseIds": s.bot.knowledge_base_ids,
                                "needsYouCount": s.needs_you_count,
                                "workingCount": s.working_count,
                                "waitingCount": s.waiting_count,
                                "replyingNow": !bots.active_conversations(&s.bot.id).is_empty(),
                            })
                        })
                        .collect();
                    let mut result = json!({ "bots": entries });
                    if let Some(thread) = &loaded_conv {
                        let links = super::remote::available(app, thread);
                        if !links.is_empty() {
                            result["linkedEnvironments"] = Value::Array(links);
                        }
                    }
                    Ok(result)
                }
                "chats" => {
                    let to = args.to.as_deref().ok_or("bot_send(action=chats) 需要 to")?;
                    let target = bots
                        .store
                        .find_bot_by_name_or_id(to)
                        .ok_or_else(|| format!("找不到目标 Bot「{}」", to.trim()))?;
                    let conversations = super::routing::list_topics(app, &target).await?;
                    Ok(json!({
                        "bot": { "id": target.id, "name": target.name, "paused": target.paused },
                        "conversations": conversations,
                    }))
                }
                "items" => {
                    let to_target = args
                        .to
                        .ok_or_else(|| "bot_send(action=\"items\") 需要传入 to".to_string())?;
                    let target = bots
                        .store
                        .find_bot_by_name_or_id(&to_target)
                        .ok_or_else(|| format!("找不到目标 Bot「{}」", to_target.trim()))?;
                    let list = items::list_items(
                        &bots.store,
                        &target.id,
                        args.include_closed.unwrap_or(false),
                    )?;
                    Ok(json!({
                        "bot": {
                            "id": target.id,
                            "slug": target.slug,
                            "name": target.name,
                            "paused": target.paused,
                        },
                        "items": list,
                    }))
                }
                "reply" => {
                    let responder = caller_bot.as_ref().ok_or("仅接收请求的 Bot 可以回复")?;
                    let request_id = args.request_id.as_deref().ok_or("reply 需要 request_id")?;
                    let kind: PeerReplyKind = serde_json::from_value(json!(args
                        .reply_kind
                        .ok_or("reply 需要 reply_kind")?))
                    .map_err(|_| "未知的工作会话咨询回复类型")?;
                    let body = args.body.as_deref().ok_or("reply 需要 body")?;
                    let message_id = peer::record_peer_reply(
                        &bots.store,
                        request_id,
                        conversation_id,
                        &responder.id,
                        kind,
                        body,
                    )?;
                    peer::notify_changed(app, request_id);
                    Ok(peer::build_work_reply_receipt(
                        app,
                        &bots.store,
                        request_id,
                        &message_id,
                        kind.as_str(),
                    ))
                }
                "send" => {
                    let destination = args.destination()?;
                    let to_target = args
                        .to
                        .ok_or_else(|| "bot_send(action=\"send\") 需要传入 to".to_string())?;
                    let purpose = args
                        .purpose
                        .ok_or_else(|| "bot_send(action=\"send\") 需要传入 purpose".to_string())?;
                    let subject = args
                        .subject
                        .ok_or_else(|| "bot_send(action=\"send\") 需要传入 subject".to_string())?;
                    let body = args
                        .body
                        .ok_or_else(|| "bot_send(action=\"send\") 需要传入 body".to_string())?;
                    let triggering_msg_id = loaded_conv.as_ref().and_then(|c| {
                        c.messages
                            .iter()
                            .rev()
                            .find(|m| m.role == "user")
                            .map(|m| m.id.clone())
                    });
                    let from_label = if caller_bot.is_none() {
                        loaded_conv.as_ref().and_then(|c| {
                            let t = c.title.trim();
                            (!t.is_empty()
                                && t
                                    != crate::chat::commands::title::PLACEHOLDER_CONVERSATION_TITLE)
                                .then(|| t.to_string())
                        })
                    } else {
                        None
                    };
                    let effective_from_conv_id = if is_headless_automation {
                        caller_bot
                            .as_ref()
                            .and_then(|b| b.home_conversation_id.clone())
                            .unwrap_or_else(|| conversation_id.to_string())
                    } else {
                        conversation_id.to_string()
                    };
                    let receipt = peer::dispatch_peer_send(
                        app,
                        &bots.store,
                        PeerSendArgs {
                            from_bot_id: caller_bot.map(|b| b.id),
                            from_label,
                            from_conversation_id: effective_from_conv_id,
                            triggering_message_id: triggering_msg_id,
                            to_target,
                            purpose,
                            subject,
                            body,
                            destination,
                        },
                    )
                    .await?;
                    super::emit_changed(app);
                    Ok(serde_json::to_value(receipt).map_err(|e| e.to_string())?)
                }
                other => Err(format!("不支持的 bot_send action: {other}")),
            }
        }
        other => Err(format!("未知的 Bot 工具: {other}")),
    }
}

/// Execution entrypoint for Voice Orchestrator (`Caller::Voice`) calling `bot_send`.
pub async fn execute_voice_bot_tool(app: &AppHandle, arguments: &Value) -> Result<Value, String> {
    if arguments.get("environment_id").is_some() || arguments.get("environmentId").is_some() {
        return Err("跨设备协作需要 Bot 会话".into());
    }
    let bots = super::try_service(app).ok_or_else(|| "Bots 服务尚未初始化".to_string())?;
    let args = BotSendCallArgs::parse(arguments)?;
    match args.action.as_str() {
        "templates" => Ok(templates_list_json()),
        "list" => {
            let snapshot = bots.store.snapshot()?;
            let entries: Vec<Value> = snapshot
                .bots
                .into_iter()
                .map(|s| {
                    json!({
                        "id": s.bot.id,
                        "slug": s.bot.slug,
                        "name": s.bot.name,
                        "paused": s.bot.paused,
                        "soulSummary": s.soul_summary,
                        "homeConversationId": s.bot.home_conversation_id,
                        "needsYouCount": s.needs_you_count,
                        "workingCount": s.working_count,
                        "waitingCount": s.waiting_count,
                        "replyingNow": !bots.active_conversations(&s.bot.id).is_empty(),
                    })
                })
                .collect();
            Ok(json!({ "bots": entries }))
        }
        "chats" => {
            let to = args.to.as_deref().ok_or("bot_send(action=chats) 需要 to")?;
            let target = bots
                .store
                .find_bot_by_name_or_id(to)
                .ok_or_else(|| format!("找不到目标 Bot「{}」", to.trim()))?;
            let conversations = super::routing::list_topics(app, &target).await?;
            Ok(json!({
                "bot": { "id": target.id, "name": target.name, "paused": target.paused },
                "conversations": conversations,
            }))
        }
        "items" => {
            let to_target = args
                .to
                .ok_or_else(|| "bot_send(action=\"items\") 需要传入 to".to_string())?;
            let target = bots
                .store
                .find_bot_by_name_or_id(&to_target)
                .ok_or_else(|| format!("找不到目标 Bot「{}」", to_target.trim()))?;
            let list = items::list_items(
                &bots.store,
                &target.id,
                args.include_closed.unwrap_or(false),
            )?;
            Ok(json!({
                "bot": {
                    "id": target.id,
                    "slug": target.slug,
                    "name": target.name,
                    "paused": target.paused,
                },
                "items": list,
            }))
        }
        "create" => {
            let raw_name = args
                .name
                .as_deref()
                .ok_or_else(|| "bot_send(action=\"create\") 需要传入 name".to_string())?;
            let normalized_name = bots.store.validate_new_bot_name(raw_name)?;
            let template_id = args
                .template_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if let Some(ref tid) = template_id {
                if super::templates::find_template(tid).is_none() {
                    return Err(format!("未知的 Bot 模板: {tid}"));
                }
            }
            let initial_task = prepare_create_initial_task(&args, &normalized_name)?;
            let runtime_selection = crate::chat::orchestration::resolve_bot_runtime_for_voice(
                app,
                args.agent.as_deref(),
                args.provider_id.as_deref(),
                args.model.as_deref(),
                args.reasoning.as_deref(),
            )
            .await?;

            let explicit_role = args
                .role
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let effective_role = match (&explicit_role, &template_id, initial_task.as_ref()) {
                (Some(r), _, _) => Some(r.clone()),
                (None, None, Some((_, subj, _, _))) => Some(format!("负责处理与持续跟进：{subj}")),
                _ => None,
            };

            check_bot_role_workspace_boundary(app, &bots.store, effective_role.as_deref())?;
            let knowledge_base_ids = resolve_requested_knowledge_base_ids(
                app,
                args.knowledge_base_ids.as_deref(),
                None,
            )?;
            let (summary, _home_conv) = super::create_bot_and_home_chat_with_kickoff(
                app,
                BotCreateInput {
                    name: normalized_name,
                    purpose: effective_role,
                    template_id,
                    include_schedules: args.include_schedules,
                    runtime: Some(runtime_selection),
                    knowledge_base_ids,
                    ..Default::default()
                },
                initial_task.is_none(),
            )
            .await?;

            let delivery_receipt =
                if let Some((_purpose, subject, body, destination)) = initial_task {
                    let route = super::routing::resolve_destination(
                        app,
                        &bots.store,
                        &summary.bot.id,
                        &destination,
                        &subject,
                    )
                    .await?;
                    let prompt = format!("【{subject}】\n\n{body}");
                    Some(
                        crate::chat::orchestration::enqueue_voice_to_bot_conversation(
                            app,
                            &route.conversation_id,
                            &prompt,
                        )
                        .await?,
                    )
                } else {
                    None
                };
            Ok(build_bot_created_receipt(&summary, delivery_receipt))
        }
        "send" => {
            let destination = args.destination()?;
            let to_target = args
                .to
                .ok_or_else(|| "bot_send(action=\"send\") 需要传入 to".to_string())?;
            let purpose = args
                .purpose
                .ok_or_else(|| "bot_send(action=\"send\") 需要传入 purpose".to_string())?;
            let subject = args
                .subject
                .ok_or_else(|| "bot_send(action=\"send\") 需要传入 subject".to_string())?;
            let body = args
                .body
                .ok_or_else(|| "bot_send(action=\"send\") 需要传入 body".to_string())?;
            let target = bots
                .store
                .find_bot_by_name_or_id(&to_target)
                .ok_or_else(|| format!("找不到目标 Bot「{}」", to_target.trim()))?;
            if target.paused {
                return Err(format!(
                    "bot_paused: 目标数字员工「{}」当前已暂停，无法接收请求",
                    target.name
                ));
            }
            if purpose == "status" {
                let number = destination
                    .item_number()
                    .ok_or("状态同步需要指定事项编号")?;
                let note = format!(
                    "[来自「语音编排」的状态同步 · {}] {}",
                    subject.trim(),
                    body.trim()
                );
                items::add_comment(
                    &bots.store,
                    &target.id,
                    number,
                    &note,
                    &json!({ "kind": "voice", "name": "语音编排" }),
                    false,
                    None,
                )?;
                super::emit_changed(app);
                return Ok(json!({
                    "receiptKind": "item_note",
                    "status": "recorded_quietly",
                    "toBotId": target.id,
                    "toBotName": target.name,
                    "purpose": "status",
                }));
            }
            let route = super::routing::resolve_destination(
                app,
                &bots.store,
                &target.id,
                &destination,
                subject.trim(),
            )
            .await?;
            let prompt = format!("【{}】\n\n{}", subject.trim(), body.trim());
            let receipt = crate::chat::orchestration::enqueue_voice_to_bot_conversation(
                app,
                &route.conversation_id,
                &prompt,
            )
            .await?;
            super::emit_changed(app);
            Ok(receipt)
        }
        "reply" => Err("语音编排没有独立的 Bot 身份，不能调用 reply".into()),
        other => Err(format!("不支持的 bot_send action: {other}")),
    }
}
