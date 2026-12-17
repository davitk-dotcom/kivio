# 拆仓前现状审计

> 基线提交：`main`（`7f0ce7a9`），配合 [原生模块源码图](../../scripts/native-module-graph/README.md)（65 个顶层模块中 46 个处于非测试强连通分量、19 个已独立在环外）使用。本文仅保留后续拆分 Rust crate 必看的 5 份实测清单，不含改造方案。

---

## 1. `settings.rs` 向上反向引用

`src-tauri/src/settings.rs` 生产代码共引用 **13 个**同级/上层模块，是当前 46 模块环的核心枢纽之一：

### 1.1 数据结构直接嵌入（4 个模块）

| 目标模块 | 行号 | 引用符号 / 载体 |
|---|---|---|
| `provider_oauth` | L216 | `ProviderRequestConfig.oauth: Option<crate::provider_oauth::OAuthConfig>` |
| `chat` | L1013, L1024, L1025, L1062, L1117 | `agent_runtime` / `runtime` / `by_agent` / `default_agent_runtime` 持有 `crate::chat::AgentRuntimeConfig` |
| `native_tools` | L1714 | `ChatToolsConfig.lsp_servers: Vec<crate::native_tools::lsp::LspServerConfig>` |
| `network_proxy` | L2282 | `Settings.network_proxy: crate::network_proxy::NetworkProxySettings` |

### 1.2 清洗与校验回调上层规则（8 个模块）

| 目标模块 | 行号 | 引用函数 / 规则 |
|---|---|---|
| `opencode_free` | L388 | `crate::opencode_free::is_endpoint` |
| `chat` | L1656, L2548, L2920 | `chat::hooks::HookEvent::parse`、`chat::model_metadata::{image_generation_model_for_session, reasoning_efforts_for_model}` |
| `plugins` | L2565, L2577–2579 | `plugins::{plugin_skill_available, skill_owned_by_plugin, catalog_plugin}` |
| `network_proxy` | L2636, L3667, L3684 | `network_proxy::{sanitize, validate}` |
| `provider_request` | L2787, L2815 | `provider_request::{is_usable_header, is_valid_header_value}` |
| `web_search` | L3191 | `web_search::provider_supports_fetch` |
| `computer_control` | L3365 | `computer_control::is_cua_mcp_server_id` |
| `external_agents` | L3546 | `external_agents::registry::get_agent_def` |

### 1.3 持久化事务、写后副作用与基础环境（6 个模块）

| 目标模块 | 行号 | 引用符号 / 耦合点 |
|---|---|---|
| `state` | L3647, L3659, L3675, L3694, L3717, L3735, L3873 | `crate::state::AppState`（读快照、更新设置、写回通知） |
| `network_proxy` + `im` | L3720–3724, L3739–3744 | `network_proxy::generation()` 变化后直调 `crate::im::on_network_proxy_changed(app)` |
| `chat` | L3801 | `crate::chat::storage::atomic_write`（落盘写 `settings.json` 反向依赖 `chat::storage`） |
| `external_agents` | L3838–3869 | `external_agents::{provider_profile, overrides, session::live}`（事务内同步外部 CLI 配置、租约与回滚） |
| `host` | L1, L3806, L3942 | `crate::host::{AppHandle, Emitter, Manager}` |
| `app_data` | L1998, L2516, L3893, L4127–4174 | `crate::app_data::is_dev()` |

---

## 2. 外围模块对 `tauri::*` 直引

排除纯桌面壳模块（`lib.rs`、`host`、`windows`、`shortcuts`、`lens_commands`、`desktop_pet`、`plugin_link`、`window_focus`、`macos_hang_watchdog`）后，业务与外围模块对 Tauri 的直接依赖分三类：

### 2.1 非宏直引 `tauri::*` 运行时类型与 API（阻断独立无 Tauri crate 编译）

| 模块 | 文件与行号 | 直引符号 |
|---|---|---|
| `api` | `src-tauri/src/api.rs` L23 | `tauri::{AppHandle, Emitter, State}` |
| `app_mcp` | `src-tauri/src/app_mcp/developer/device.rs` L14；`peers.rs` L897 | `tauri::WebviewWindow`、`tauri::Emitter` |
| `automation` | `src-tauri/src/automation/notify.rs` L43；`notify_macos.rs` L72, L78, L83, L99 | `tauri::WebviewWindow`、`tauri::{AppHandle, Emitter}` |
| `chat` | `commands/catalog.rs` L262；`commands/probe_runtime.rs` L5, L35–36；`media_station.rs` L523, L526；`notification_viewing.rs` L58；`popout.rs` L2–3, L92–178；`protocol.rs` L10, L12, L1085, L2649–2717 | `WebviewWindow`、`AppHandle`、`Listener`、`Emitter`、`Manager`、`EventId`、`ActivationPolicy`、`tauri::ipc::{Response, Channel}` |
| `commands` | `src-tauri/src/commands.rs` L12, L46 | `tauri::Manager`、`tauri::AppHandle` |
| `connectors` | `src-tauri/src/connectors/mod.rs` L12, L82, L111, L119；`oauth.rs` L20 | `AppHandle`、`State`、`WebviewWindow`、`tauri::ipc::Channel` |
| `extensions` | `src-tauri/src/extensions.rs` L141 | `tauri::ipc::Invoke` |
| `external_agents` | `src-tauri/src/external_agents/dsh_plugins.rs` L19 | `tauri::AppHandle` |
| `html_render` | `src-tauri/src/html_render/live.rs` L11；`mod.rs` L1382, L1388 | `tauri::WebviewWindow`、`tauri::Manager`、`tauri::Theme` |
| `macos_ocr` | `src-tauri/src/macos_ocr.rs` L12–16, L133, L271 | `tauri::AppHandle`、`tauri::async_runtime::{JoinHandle, Receiver, spawn}` |
| `provider_oauth` | `src-tauri/src/provider_oauth.rs` L203 | `&tauri::AppHandle` |
| `reading` | `extensions/study/native/mod.rs` L338, L350, L788, L793 | `tauri::ipc::{Response, Invoke}`、`tauri::generate_handler!` |
| `remote_web` | `src-tauri/src/remote_web/server.rs` L2488, L2535 | `tauri::is_dev()`、`tauri::Assets<tauri::Wry>` |
| `skills` | `src-tauri/src/skills/mod.rs` L135 | `tauri::AppHandle` |
| `im`（仅测试） | `src-tauri/src/im/router.rs` L4066–4516（8 处） | `tauri::test::mock_app()` |

### 2.2 直引 `tauri_plugin_*` 桌面插件（12 个文件）

- `tauri_plugin_shell::ShellExt`（12 处）：`chat/artifacts.rs`、`chat/commands/attachments.rs`、`chat/commands/catalog.rs`、`chat/memory.rs`、`commands.rs`、`connectors/mod.rs`、`connectors/oauth.rs`、`external_agents/dsh_plugins.rs`、`macos_ocr.rs`、`notes.rs`、`plugins/preview.rs`、`skills/mod.rs`。
- `tauri_plugin_autostart`（1 处）：`commands.rs`（L14, L48, L82）。

### 2.3 领域模块内 `#[tauri::command]` 宏分布汇总

非桌面壳模块共 **31 个模块、84 个文件、496 个命令**（其中裸 `#[tauri::command]` 42 个，`#[cfg_attr(feature = "desktop", tauri::command)]` 454 个），拆 crate 时须将命令宏胶水留在宿主适配层：

| 模块 | 文件数 | 裸 `#[tauri::command]` | `cfg_attr` 门控 | 合计 |
|---|---:|---:|---:|---:|
| `chat` | 28 | 13 | 141 | 154 |
| `external_agents` | 7 | 6 | 37 | 43 |
| `bots` | 1 | 0 | 35 | 35 |
| `dock` | 6 | 0 | 34 | 34 |
| `reading`（`extensions/study`） | 6 | 1 | 28 | 29 |
| `commands` | 1 | 12 | 16 | 28 |
| `kivio_link` | 1 | 0 | 19 | 19 |
| `plugins` | 4 | 0 | 19 | 19 |
| `automation` | 2 | 1 | 15 | 16 |
| `im` | 1 | 0 | 15 | 15 |
| `notes` | 1 | 1 | 13 | 14 |
| `scheduled_tasks` | 1 | 0 | 13 | 13 |
| `backup` | 2 | 1 | 9 | 10 |
| `mcp` | 1 | 0 | 10 | 10 |
| `provider_oauth` | 4 | 0 | 7 | 7 |
| `remote_web` | 1 | 1 | 5 | 6 |
| `skills` | 1 | 1 | 5 | 6 |
| `market` | 1 | 0 | 5 | 5 |
| `computer_control` | 1 | 0 | 4 | 4 |
| `voice_codex` | 1 | 0 | 4 | 4 |
| `app_mcp` / `html_preview` / `peer_handoff` / `updates` / `usage`（各 3） | 8 | 2 | 13 | 15 |
| `connectors` / `extensions` / `html_render` / `voice_live`（各 2） | 4 | 3 | 5 | 8 |
| `fonts` / `network_proxy`（各 1） | 2 | 0 | 2 | 2 |

---

## 3. `external_agents` 引用 `chat::*` 分类（纯类型 vs 运行时回调）

仅统计 `src-tauri/src/external_agents/` 生产代码对 `crate::chat::*` 的引用，拆分为两类以区分“契约下沉”与“接口反转”：

### 3.1 纯类型、协议负载与无状态纯函数（可下沉至共享契约 crate）

| `chat::*` 子模块 | 引用符号 | 主要调用文件 |
|---|---|---|
| `chat::types` | `Conversation`, `ChatMessage`, `ChatMessageSegment*`, `ToolCallRecord`, `ToolCallStatus`, `AgentRuntimeConfig`, `AgentRuntimeKind`, `AgentProvider`, `AgentPlanState`, `AgentTodo*`, `Attachment`, `AdditionalDirectory`, `ChatProject`, `ContextUsageSegment`, `ConversationContextState`, `CompactionBoundaryRecord`, `ExternalHistoryDelivery`, `ExternalHistoryMethod`, `ExternalHistoryTransition` | `claude_todo.rs`, `commands.rs`, `compact.rs`, `context.rs`, `import.rs`, `import_history.rs`, `prompt.rs`, `run.rs`, `session/{acp,codex_app_server,dsh_jsonrpc,handoff,mod}.rs`, `types.rs`, `workspace.rs` |
| `chat::model` / `model_metadata` | `ModelUsage`, `context_window_for_model` | `context.rs`, `kimi_usage.rs`, `run.rs`, `session/{acp,dsh_jsonrpc,pi_rpc}.rs`, `stream/{claude,mod}.rs`, `types.rs` |
| `chat::protocol`（纯数据结构） | `ChatRunEvent`, `ChatSegmentPayload`, `ChatContextUsagePayload`, `ChatRetryStatusPayload` | `context.rs`, `run.rs`, `session/pi_rpc.rs`, `stream/claude.rs`, `types.rs` |
| `chat::ask_user` | `AskUserOption`, `AskUserPromptPayload`, `AskUserQuestion`, `AskUserResponseResult`, `FormChoices`, `ASK_USER_PHASE_*`, `supports_value_schema`, `validate_response`, `answer_value`, `structured_content`, `cancelled_response` | `ask_user.rs`, `run.rs` |
| 无状态投影/解析纯函数 | `slash_commands::command_ranges`, `agent_handoff::timeline_message`, `agent_presentation::build_{steer,follow_up}_record`, `agent::{AgentRunEntry, SteeringMessage}`, `export::message_body_text`, `file_ledger::render_block`, `commands::context::{active_summary, context_replay_start_index, group_answer_excluded_from_context}`, `conversation_mentions::strip_referenced_conversations_block` | `prompt.rs`, `run.rs`, `session/codex_app_server.rs`, `slash.rs` |

### 3.2 运行时回调、执行控制、事件发射与仓储读写（须抽窄 Port/Trait 或上移回 `chat`）

| 能力类别 | `chat::*` 引用符号 | 主要调用文件 |
|---|---|---|
| 回合与后台生命周期 | `commands::external_reply::{ExternalReplyStream, ExternalRun, history_before_request, persist_visible_history_transition, run_external_cli_reply, run_external_cli_slash_command}`、`commands::background_reply::{SessionFence, question, update_tool, wake}`、`commands::{ChatSendReservation::try_acquire, CHAT_REPLY_BUSY_ERROR}` | `run.rs`, `compact.rs`, `commands.rs` |
| 交互审批与流式事件发射 | `commands::interaction::{request_tool_approval, request_tool_approval_outcome, request_scoped_tool_approval, request_user_response, withdraw_tool_confirm}`、`commands::{emit_chat_stream_delta, emit_chat_tool_record}`、`protocol::{emit_run_event, emit_live_run_event, resolve_user_prompt}`、`commands::title::schedule_external_live_title`、`goal::{is_running, emit_goal_state}` | `run.rs`, `commands.rs` |
| 会话仓储、磁盘路径与上下文装配 | `repository::{repository, repository_error}`、`storage::{ChatDataRoot, atomic_write, conversations_dir, conversation_file_path, conversation_attachments_dir, conversation_attachments_path, load_conversation, find_project_by_id, resolve_conversation_project, live_set_system_prompt, validate_conversation_id}`、`history_projection::{get_metadata, settled_message_digest}`、`todo::persist_update`、`commands::catalog::strip_transcripts_for_frontend`、`agent_preparation`、`memory::l1_prompt_block`、`conversation_mentions::build_referenced_conversations_context`、`orchestration::cli_runtime_instructions`、`orchestration_queue::OrchestrationQueue` | `account/persisted.rs`, `commands.rs`, `context.rs`, `diagnostics.rs`, `discovery_state.rs`, `import.rs`, `pi_extensions.rs`, `run.rs`, `session/{handoff,mod}.rs`, `skill_stage.rs`, `slash.rs`, `workspace.rs` |

---

## 4. 跨端 RPC 重复分发概况

当前桌面 Tauri IPC 与无头宿主/Remote Web HTTP·WS RPC 各自维护独立分发表与准入规则，尚无编译期统一命令注册表：

| 分发 / 准入面 | 所在文件 | 规模 | 特点 |
|---|---|---:|---|
| 桌面主分发表 | `src-tauri/src/lib.rs`（`tauri::generate_handler!`） | 511 项 | Tauri 宏自动生成参数反序列化与返回值编码 |
| 扩展分发表 | `extensions/study/native/mod.rs`（`reading::invoke`） | 29 项 | 经 `extensions::owns_command("reading_*")` 拦截后二次 `tauri::generate_handler!` |
| Remote Web / 宿主 RPC 分发表 | `src-tauri/src/remote_web/backend.rs`（`HostBackend::rpc`） | 295 分支 | 手写 `match cmd.as_str()`，逐条手写 `req_arg`/`opt_arg`（`camelCase` + `snake_case` 双键）与 `ok_body`/`ok_result` |
| 开发特权子分发表 | `src-tauri/src/remote_web/backend/development.rs`（`development::Command`） | 32 项 | DPoP `environment:full` 或本地 admin 专用的文件写/Git/终端/worktree 分发器 |
| 白名单、参数守卫与回执 | `remote_web/backend.rs`（`rpc_allowed` 267 项、`local_admin_rpc_allowed` 额外 17 项、`validate_args`）+ `remote_web/server/receipts.rs` + `remote_web/server.rs` | 57 处策略/回执分支 | 负责远端权限隔离、安全参数拦截及 HTTP/WS 断线幂等回执 |

**核心重复与漂移事实**：

- **双处维护**：`lib.rs` 与 `remote_web/backend.rs` 存在 **273 项重叠命令**，新增或改签参数时需同步修改两处。
- **已出现白名单与实现漂移**：`kivio_peer_settings`、`kivio_peer_client_pairing`、`kivio_peer_thread_relay`、`kivio_peer_handoff` 4 项已在 `lib.rs` 注册并列入 `rpc_allowed`（L2882–2885），但在 `HostBackend::rpc`（L2815–2821）仍返回 `501 NOT_IMPLEMENTED`。
- **单端独有命令**：11 项命令仅在 Remote Web 分发面存在（`chat_stop_run`、`chat_consent_run`、`mobile_catalog`、`device_push_key`、`device_push_subscribe`、`device_push_unsubscribe`、`bot_groups`、`bot_group_post`、`automation_cancel_run`、`dock_capabilities`、`dock_fs_page`）。

---

## 5. 脚本与 CI 中硬编码 `src-tauri/target/` 的路径

一旦引入根级 Cargo Workspace，Cargo 默认产物目录将从 `src-tauri/target/` 上移至仓库根 `target/`。当前共 **18 处**硬编码了 `src-tauri/target`（含工作区缓存配置）：

| 文件 | 行号 | 硬编码内容 | 影响 |
|---|---:|---|---|
| `.github/workflows/ci.yml` | L66, L132, L182 | `workspaces: src-tauri -> target` | `Swatinem/rust-cache` 缓存路径 |
| `.github/workflows/ci.yml` | L79 | `npm run test:host -- src-tauri/target/host/kivio --browser` | 无头宿主测试入口二进制路径 |
| `.github/workflows/ci.yml` | L197 | `python3 scripts/probe-antigravity-recovery.py src-tauri/target/debug/kivio` | macOS 重启恢复探针二进制路径 |
| `.github/workflows/macos-test.yml` | L28 | `workspaces: src-tauri -> target` | macOS 测试工作流 Rust 缓存路径 |
| `.github/workflows/macos-test.yml` | L47, L58 | `src-tauri/target/release/bundle/dmg` | DMG 查找与 artifact 上传路径 |
| `.github/workflows/release.yml` | L237, L254 | `src-tauri/target/release/bundle/dmg` | macOS 发版 DMG 查找与上传路径 |
| `.github/workflows/release.yml` | L262 | `src-tauri/target/release/bundle/nsis` | Windows NSIS 安装包查找路径 |
| `.github/workflows/release.yml` | L295 | `src-tauri/target/release/bundle/portable/Kivio.Desktop_${ver}_x64-portable.zip` | Windows 便携版 zip 校验与上传路径 |
| `scripts/package-windows-portable.ps1` | L3, L18, L72 | `src-tauri\target\release` 与 `src-tauri\target\release\bundle\portable` | Windows 便携版打包读写目录 |
| `scripts/win-cargo-test.ps1` | L22 | `Join-Path $repo 'src-tauri\target\debug\deps'` | Windows 测试二进制旁放外部依赖目录 |
| `scripts/vite-watch.test.mjs` | L19 | `'src-tauri/target/debug'` | Vite 监听忽略路径回归夹具 |
| `.gitignore` | L28 | `src-tauri/target` | 忽略规则（与 L32 `/target` 并存） |

> 附注：以下两处已采用动态解析，拆仓时无需硬改——`scripts/build-host.mjs`（L15, L21 通过 `cargo metadata` 读取 `target_directory`）与 `src-tauri/build.rs`（L124 通过 `OUT_DIR` 向上回溯 3 层推导产物目录）。
