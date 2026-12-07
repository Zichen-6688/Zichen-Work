//! Zichen Work — 通用 AI 工作台。
//!
//! # 模块划分
//!
//! | 模块 | 职责 |
//! |---|---|
//! | [`config`] | 应用配置：模型端点、工作目录、权限、搜索、记忆 |
//! | [`storage`] | SQLite 持久化：会话、消息、记忆、任务 |
//! | [`llm`] | OpenAI 兼容客户端：SSE 流式、工具调用、任意兼容端点 |
//! | [`tools`] | 模型可调用的工具：文件读写改查、搜索、网页、记忆 |
//! | [`web`] | 关键词搜索、网页抓取、HTML→Markdown |
//! | [`office`] | Word / Excel / PPT / 文本解析 |
//! | [`agent`] | Agent 主循环：工具编排、记忆注入、**收尾验证** |
//! | [`tasks`] | 后台任务 / 定时任务 / 定时循环任务调度 |
//! | [`commands`] | 暴露给前端的 Tauri IPC 命令 |
//!
//! # 安全边界
//!
//! 模型产生的所有文件路径都经过 [`paths::is_within`] 校验，只能落在
//! 当前工作目录（或沙箱）之内；写入类工具在手动权限模式下还需用户逐条批准。

pub mod agent;
pub mod commands;
pub mod config;
pub mod error;
pub mod llm;
pub mod office;
pub mod paths;
pub mod schedule;
pub mod state;
pub mod storage;
pub mod tasks;
pub mod tokens;
pub mod tools;
pub mod web;

use std::sync::Arc;

use tauri::Manager;
use tokio::sync::RwLock;

use crate::state::AppState;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 日志：开发时输出到 stderr，便于排查模型/工具链路问题。
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("info,zichen_work_lib=debug"),
    )
    .format_timestamp_millis()
    .init();

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let state = bootstrap(app.handle())?;
            app.manage(state);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // 配置
            commands::get_config,
            commands::upsert_model,
            commands::delete_model,
            commands::set_active_model,
            commands::test_model,
            commands::list_remote_models,
            commands::set_workspace,
            commands::set_permission,
            commands::set_ui_config,
            commands::set_theme,
            commands::set_search_config,
            commands::set_memory_config,
            commands::list_tool_names,
            // 会话与消息
            commands::list_sessions,
            commands::create_session,
            commands::rename_session,
            commands::set_session_flags,
            commands::delete_session,
            commands::search_sessions,
            commands::list_messages,
            commands::delete_message,
            commands::truncate_from,
            commands::set_session_workspace,
            // 对话
            commands::send_message,
            commands::stop_message,
            commands::resolve_approval,
            // 记忆
            commands::list_memories,
            commands::memory_usage,
            commands::add_memory,
            commands::update_memory,
            commands::delete_memory,
            commands::preview_memory_prompt,
            // 任务
            commands::list_tasks,
            commands::list_session_tasks,
            commands::create_task,
            commands::set_task_enabled,
            commands::delete_task,
            commands::list_task_runs,
            commands::run_task_now,
            commands::validate_cron,
            // 待办
            commands::list_session_todos,
            commands::set_todo_status,
            commands::delete_todo,
            commands::clear_session_todos,
            // 文件与目录
            commands::pick_directory,
            commands::pick_files,
            commands::reveal_path,
            commands::session_sandbox_path,
            commands::app_data_dir,
            commands::import_file,
            // 杂项
            commands::app_info,
            commands::ping,
            commands::parse_memory_candidates,
        ])
        .run(tauri::generate_context!())
        .expect("启动 Zichen Work 失败");
}

/// 初始化所有长生命周期组件：数据库、HTTP 客户端、配置、调度器。
fn bootstrap(app: &tauri::AppHandle) -> Result<AppState, Box<dyn std::error::Error>> {
    let db_path = paths::database_file()?;
    log::info!("数据目录: {}", paths::data_dir()?.display());

    let db = Arc::new(storage::Db::open(&db_path)?);

    // 上次运行若在任务执行中途退出，状态会残留为"执行中"，
    // 这里先清理，避免界面永远显示运行中。
    if let Err(e) = db.reset_stale_running() {
        log::warn!("清理残留任务状态失败: {e}");
    }

    let http = llm::build_http_client()?;

    let config_path = paths::config_file()?;
    let cfg = config::AppConfig::load_or_init(&config_path)?;

    // 配置存在但损坏时不能静默重置——日志里要留下痕迹。
    log::info!(
        "已加载配置：{} 个模型端点，当前模型 {:?}",
        cfg.models.len(),
        cfg.active_model
    );

    let shared = Arc::new(RwLock::new(cfg));
    let state = AppState::new(db.clone(), http, shared)?;

    // 启动后台任务调度器。
    let sink: Arc<dyn tasks::TaskSink> = Arc::new(commands::TauriTaskSink {
        app: app.clone(),
    });

    tasks::spawn(tasks::SchedulerDeps {
        db,
        runtime: state.agent.clone(),
        handle: state.scheduler.clone(),
        sink,
        // 与用户回合共用同一张锁表：绑定会话的任务必须看得见用户正在说话。
        registry: state.registry.clone(),
    });

    Ok(state)
}
