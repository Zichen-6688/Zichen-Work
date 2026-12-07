//! 工具注册、沙箱校验与权限门控。
//!
//! 模型能调用的每个工具都在这里声明 schema 并分发执行。
//! 两件事对所有工具统一生效，因此集中在这一层：
//! 1. **路径越界检查** —— 任何文件路径必须落在 `env.root` 之内。
//! 2. **权限判定** —— 手动模式下，有副作用的工具需要用户批准。

pub mod fs;
pub mod memory;
pub mod shell;
pub mod task;
pub mod todo;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::config::{PermissionMode, SearchConfig};
use crate::error::{AppError, AppResult};
use crate::llm::types::ToolDef;
use crate::storage::models::{AttachmentRef, SourceRef, Todo};
use crate::storage::Db;
use crate::tokens;

/// 工具执行时可访问的一切外部依赖。
pub struct ToolEnv {
    /// 允许访问的根目录。工作目录模式指向用户选定的目录，
    /// 无工作目录模式指向该会话的沙箱。
    pub root: PathBuf,
    /// 是否处于沙箱（无工作目录）模式，影响提示文案。
    pub sandboxed: bool,
    pub permission: PermissionMode,
    pub always_allow: HashSet<String>,
    pub search: SearchConfig,
    pub http: reqwest::Client,
    pub db: Arc<Db>,
    pub session_id: String,
    /// 单次工具结果注入上下文的最大 token 数。
    pub max_result_tokens: usize,
    /// 永久记忆层的容量上限（token）。写入记忆后据此触发淘汰。
    pub memory_budget: usize,
}

/// 一次工具调用的结果。
#[derive(Debug, Clone, Default)]
pub struct ToolOutcome {
    /// 回填给模型的内容。
    pub content: String,
    /// 界面上展示的一句话摘要。
    pub display: String,
    /// 本轮产生的网页来源。
    pub sources: Vec<SourceRef>,
    /// 本轮产生的附件（如解析了文档）。
    pub attachments: Vec<AttachmentRef>,
    /// 本轮改动后的完整待办清单。
    ///
    /// 工具层不持有事件通道，改不了会话状态，因此把结果原样带回给 agent 层，
    /// 由它在工具结果回填之后推给前端——那里本来就握着带 sessionId 的 emitter。
    pub todos: Option<Vec<Todo>>,
}

impl ToolOutcome {
    pub fn text(content: impl Into<String>) -> Self {
        let content = content.into();
        Self {
            display: first_line(&content),
            content,
            ..Default::default()
        }
    }
}

fn first_line(s: &str) -> String {
    let line = s.lines().next().unwrap_or("").trim();
    let mut out: String = line.chars().take(120).collect();
    if line.chars().count() > 120 {
        out.push('…');
    }
    out
}

// ==========================================================================
// 工具定义
// ==========================================================================

const READ_FILE: &str = "read_file";
const WRITE_FILE: &str = "write_file";
const EDIT_FILE: &str = "edit_file";
const LIST_DIR: &str = "list_dir";
const SEARCH_FILES: &str = "search_files";
const DELETE_FILE: &str = "delete_file";
const WEB_SEARCH: &str = "web_search";
const FETCH_URL: &str = "fetch_url";
const RECALL_MEMORY: &str = "recall_memory";
const REMEMBER: &str = "remember";
const PARSE_DOCUMENT: &str = "parse_document";
const RUN_COMMAND: &str = "run_command";
const CREATE_TASK: &str = "create_task";
const SET_TODO_LIST: &str = "set_todo_list";

/// 提供给模型的道具清单。
pub fn definitions() -> Vec<ToolDef> {
    vec![
        ToolDef::new(
            READ_FILE,
            "读取文本文件内容。支持按行分页，适用于查看源码、配置、日志等。",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "文件路径，相对路径基于工作目录" },
                    "offset": { "type": "integer", "description": "起始行号（从 0 开始），可选" },
                    "limit": { "type": "integer", "description": "读取行数，可选" }
                },
                "required": ["path"]
            }),
        ),
        ToolDef::new(
            WRITE_FILE,
            "创建新文件或整体覆盖已有文件。修改已有文件的局部内容请优先用 edit_file。",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "目标文件路径" },
                    "content": { "type": "string", "description": "完整的文件内容" }
                },
                "required": ["path", "content"]
            }),
        ),
        ToolDef::new(
            EDIT_FILE,
            "在文件中精确替换一段文本。old_string 必须与原文完全一致（含缩进），且在文件中唯一。",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "目标文件路径" },
                    "old_string": { "type": "string", "description": "要被替换的原文片段" },
                    "new_string": { "type": "string", "description": "替换后的新内容" },
                    "replace_all": { "type": "boolean", "description": "是否替换所有匹配项，默认 false" }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        ),
        ToolDef::new(
            LIST_DIR,
            "列出目录内容。目录在前、文件在后。自动跳过 .git / node_modules 等目录。",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "目录路径，默认为工作目录根" },
                    "recursive": { "type": "boolean", "description": "是否递归展开子目录，默认 false" }
                }
            }),
        ),
        ToolDef::new(
            SEARCH_FILES,
            "按正则表达式搜索文件内容，返回匹配的文件、行号与该行文本。用于定位代码或查找关键字。",
            json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string", "description": "正则表达式" },
                    "path": { "type": "string", "description": "搜索起始目录，默认工作目录根" },
                    "glob": { "type": "string", "description": "文件名过滤，如 **/*.rs 或 *.md" },
                    "case_sensitive": { "type": "boolean", "description": "是否区分大小写，默认 false" }
                },
                "required": ["pattern"]
            }),
        ),
        ToolDef::new(
            DELETE_FILE,
            "删除文件或目录。删除非空目录必须显式设置 recursive=true。",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "要删除的路径" },
                    "recursive": { "type": "boolean", "description": "目录非空时必须为 true" }
                },
                "required": ["path"]
            }),
        ),
        ToolDef::new(
            WEB_SEARCH,
            "用关键词进行网络搜索，返回标题、链接与摘要。需要详细信息时再用 fetch_url 抓取具体页面。",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "搜索关键词" }
                },
                "required": ["query"]
            }),
        ),
        ToolDef::new(
            FETCH_URL,
            "抓取指定网页，自动提取正文并转换为 Markdown 后返回。",
            json!({
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "网页地址" }
                },
                "required": ["url"]
            }),
        ),
        ToolDef::new(
            PARSE_DOCUMENT,
            "解析本地文档（Word/Excel/PPT/TXT/CSV 等）并返回其文本内容。",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "文档路径" }
                },
                "required": ["path"]
            }),
        ),
        ToolDef::new(
            RECALL_MEMORY,
            "检索长期记忆中与某个主题相关的条目。当你需要回忆用户的偏好或过往约定时调用。",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "要回忆的主题或关键词" }
                },
                "required": ["query"]
            }),
        ),
        ToolDef::new(
            REMEMBER,
            "把一条值得长期记住的信息写入记忆层。仅用于稳定的偏好、事实与经验，不要记录一次性的任务细节。",
            json!({
                "type": "object",
                "properties": {
                    "content": { "type": "string", "description": "一句话事实，尽量精炼" },
                    "kind": {
                        "type": "string",
                        "enum": ["preference", "fact", "procedure", "lesson"],
                        "description": "记忆类别"
                    },
                    "importance": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 5,
                        "description": "重要程度，5 为最重要"
                    }
                },
                "required": ["content"]
            }),
        ),
        ToolDef::new(
            RUN_COMMAND,
            "在工作目录下执行 shell 命令并返回输出（stdout / stderr / 退出码）。\
             适用于构建、测试、版本控制、包管理等文件工具覆盖不到的操作。\
             注意：命令本身**不受工作目录限制**，可以访问工作目录之外的路径，\
             因此只在确有必要时使用。不要用于需要交互式输入或长时间挂起的命令。",
            json!({
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "要执行的完整命令行，支持管道、重定向与 && 等 shell 语法"
                    },
                    "cwd": {
                        "type": "string",
                        "description": "工作目录，相对路径基于工作目录根；可选，默认工作目录根"
                    },
                    "timeout_secs": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 600,
                        "description": "超时秒数，默认 60。构建类命令可适当加大"
                    }
                },
                "required": ["command"]
            }),
        ),
        ToolDef::new(
            CREATE_TASK,
            "创建一个定时任务，让它在未来按计划自动执行。\
             当用户提到「每天 / 每周 / 每隔多久 / 待会儿 / 到点 / 提醒我」做某件事，\
             或需要一件事在你不在场时自动完成时使用。\
             任务会在**当前对话**中运行，继承本对话的工作目录与权限设置，\
             执行过程与结果会直接出现在这个对话里。\
             排期不明确时先问清楚再创建，不要替用户拍板时间。",
            json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "任务简称，显示在任务列表里，例如「每日行业动态汇总」"
                    },
                    "prompt": {
                        "type": "string",
                        "description": "每次执行时交给助手的完整指令。要写成一段自足的话——\
                                        执行时不会带上当前对话的上下文。"
                    },
                    "schedule": {
                        "type": "string",
                        "enum": ["once", "interval", "cron", "manual"],
                        "description": "once=只在指定时间执行一次；interval=固定间隔重复；\
                                        cron=五段表达式描述（如 0 9 * * * 是每天 9 点）；\
                                        manual=只保存不自动执行，等用户手动触发"
                    },
                    "run_at": {
                        "type": "string",
                        "description": "仅 once 使用。本地时间，格式 2026-09-24T09:00"
                    },
                    "interval_minutes": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "仅 interval 使用。间隔的分钟数"
                    },
                    "cron_expr": {
                        "type": "string",
                        "description": "仅 cron 使用。五段表达式「分 时 日 月 周」，如 0 9 * * 1-5"
                    }
                },
                "required": ["name", "prompt", "schedule"]
            }),
        ),
        ToolDef::new(
            SET_TODO_LIST,
            "维护当前对话的待办清单，让用户看到多步工作的进度。\
             **整体替换**语义：每次传入完整清单，未列出的旧项会被删除；\
             传空数组即清空。省略 todos 参数表示只查询、不修改。\
             一件需要多个步骤的事（约三步以上）开工前先列出计划；\
             开始某一步时把它标为 in_progress，做完立刻标为 done；\
             放弃的步骤直接从不传它（即删除），不要留在清单里。\
             一两步就能完成的小事不要使用。",
            json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "description": "完整清单。省略此参数表示只查询当前清单，不做修改。",
                        "items": {
                            "type": "object",
                            "properties": {
                                "content": {
                                    "type": "string",
                                    "description": "待办内容，一句话说清要做什么"
                                },
                                "status": {
                                    "type": "string",
                                    "enum": ["pending", "in_progress", "done"],
                                    "description": "默认 pending。同一时刻最多只能有一项是 in_progress"
                                }
                            },
                            "required": ["content"]
                        }
                    }
                }
            }),
        ),
    ]
}

/// 该工具是否会产生副作用（决定手动模式下是否需要用户批准）。
///
/// 读取类操作一律放行——让用户逐条批准"读文件"会迅速耗尽耐心，
/// 而真正的风险集中在写入与删除。
///
/// `run_command` 必须算写操作：它能执行任意命令，是唯一能突破工作目录沙箱的工具。
/// 少了这一项，手动批准模式就形同虚设。
///
/// `create_task` 同样必须算写操作：它创建的任务会在**无人值守**时自动执行，
/// 而任务能调用的工具包含 `run_command`。少了这一项，模型就能在手动批准模式下
/// 悄悄埋下一个每小时跑一次的后台任务——用户批准的是"这一次对话"，
/// 得到的却是长期存在、不再受审批约束的执行权。
///
/// `set_todo_list` 刻意**不算**：它只写本会话的进度清单，不碰文件系统、
/// 不消耗额度、不产生无人值守行为。把它纳入审批会让手动批准模式下的多步任务
/// 被十几个弹窗打断，功能直接不可用。
pub fn is_mutating(name: &str) -> bool {
    matches!(
        name,
        WRITE_FILE | EDIT_FILE | DELETE_FILE | REMEMBER | RUN_COMMAND | CREATE_TASK
    )
}

/// 手动模式下，这次调用是否需要弹窗请求批准。
pub fn needs_approval(env: &ToolEnv, name: &str) -> bool {
    match env.permission {
        PermissionMode::Auto => false,
        PermissionMode::Manual => {
            is_mutating(name) && !env.always_allow.contains(name)
        }
    }
}

// ==========================================================================
// 沙箱路径解析
// ==========================================================================

/// 把模型给的路径解析为绝对路径，并确保它没有越出 `env.root`。
pub fn resolve_path(env: &ToolEnv, raw: &str) -> AppResult<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(AppError::Config("路径不能为空".into()));
    }

    let resolved = crate::paths::normalize(raw, Some(&env.root));

    if !crate::paths::is_within(&env.root, &resolved) {
        return Err(AppError::PathOutsideWorkspace(raw.to_string()));
    }

    Ok(resolved)
}

/// 列出所有工具名，供前端做权限白名单配置。
pub fn all_names() -> Vec<&'static str> {
    vec![
        READ_FILE,
        WRITE_FILE,
        EDIT_FILE,
        LIST_DIR,
        SEARCH_FILES,
        DELETE_FILE,
        WEB_SEARCH,
        FETCH_URL,
        PARSE_DOCUMENT,
        RECALL_MEMORY,
        REMEMBER,
        RUN_COMMAND,
        CREATE_TASK,
        SET_TODO_LIST,
    ]
}

// ==========================================================================
// 分发
// ==========================================================================

/// 执行一次工具调用。
pub async fn dispatch(env: &ToolEnv, name: &str, args: &Value) -> AppResult<ToolOutcome> {
    let outcome = match name {
        READ_FILE => read_file(env, args)?,
        WRITE_FILE => write_file(env, args)?,
        EDIT_FILE => edit_file(env, args)?,
        LIST_DIR => list_dir(env, args)?,
        SEARCH_FILES => search_files(env, args)?,
        DELETE_FILE => delete_file(env, args)?,
        WEB_SEARCH => web_search(env, args).await?,
        FETCH_URL => fetch_url(env, args).await?,
        PARSE_DOCUMENT => parse_document(env, args)?,
        RECALL_MEMORY => memory::recall(env, args)?,
        REMEMBER => memory::remember(env, args)?,
        RUN_COMMAND => shell::run_command(env, args).await?,
        CREATE_TASK => task::create(env, args)?,
        SET_TODO_LIST => todo::set_todo_list(env, args)?,
        other => {
            return Err(AppError::Config(format!(
                "未知工具 \"{other}\"，可用工具: {}",
                all_names().join(", ")
            )))
        }
    };

    // 统一限流，避免某个工具把上下文撑爆。
    let (content, truncated) = tokens::truncate_to_budget(&outcome.content, env.max_result_tokens);

    Ok(ToolOutcome {
        content: if truncated {
            format!("{content}\n\n[结果过长已截断]")
        } else {
            content
        },
        ..outcome
    })
}

fn arg_str(args: &Value, key: &str) -> AppResult<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| AppError::Config(format!("缺少必填参数 \"{key}\"")))
}

fn arg_bool(args: &Value, key: &str, default: bool) -> bool {
    args.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
}

fn arg_usize(args: &Value, key: &str) -> Option<usize> {
    args.get(key).and_then(|v| v.as_u64()).map(|v| v as usize)
}

// ---------------------------------------------------------------- 各工具实现

fn read_file(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    let path = resolve_path(env, &arg_str(args, "path")?)?;
    let r = fs::read_file(
        &path,
        arg_usize(args, "offset"),
        arg_usize(args, "limit"),
        env.max_result_tokens,
    )?;

    let mut body = format!("{}\n（共 {} 行，{} 字节）\n\n", r.path, r.lines, r.bytes);
    body.push_str(&r.content);
    if r.truncated {
        body.push_str("\n\n[内容已截断，可用 offset/limit 分段读取]");
    }

    Ok(ToolOutcome::text(body))
}

fn write_file(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    let path = resolve_path(env, &arg_str(args, "path")?)?;
    let content = arg_str(args, "content")?;

    let existed = path.exists();
    let bytes = fs::write_file(&path, &content)?;

    let verb = if existed { "已覆盖" } else { "已创建" };
    Ok(ToolOutcome::text(format!(
        "{verb} {} （{bytes} 字节，{} 行）",
        path.display(),
        content.lines().count()
    )))
}

fn edit_file(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    let path = resolve_path(env, &arg_str(args, "path")?)?;
    let old = arg_str(args, "old_string")?;
    let new = arg_str(args, "new_string")?;

    let msg = fs::edit_file(&path, &old, &new, arg_bool(args, "replace_all", false))?;
    Ok(ToolOutcome::text(msg))
}

fn list_dir(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    let raw = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let path = resolve_path(env, raw)?;
    let recursive = arg_bool(args, "recursive", false);

    let entries = fs::list_dir(&path, recursive, 500)?;
    if entries.is_empty() {
        return Ok(ToolOutcome::text(format!("{} 是空目录", path.display())));
    }

    let mut body = format!("{} 的内容：\n", path.display());
    for e in &entries {
        if e.is_dir {
            body.push_str(&format!("  {}/\n", e.name));
        } else {
            body.push_str(&format!("  {}  ({} 字节)\n", e.name, e.size));
        }
    }
    body.push_str(&format!("\n共 {} 项", entries.len()));

    Ok(ToolOutcome::text(body))
}

fn search_files(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    let pattern = arg_str(args, "pattern")?;
    let raw_path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
    let root = resolve_path(env, raw_path)?;
    let glob = args.get("glob").and_then(|v| v.as_str());
    let case_sensitive = arg_bool(args, "case_sensitive", false);

    let hits = fs::search_content(&[root], &pattern, glob, 100, case_sensitive)?;
    if hits.is_empty() {
        return Ok(ToolOutcome::text(format!(
            "没有找到匹配 \"{pattern}\" 的内容"
        )));
    }

    let mut body = format!("匹配 \"{pattern}\" 的结果：\n\n");
    for h in &hits {
        body.push_str(&format!("{}:{}: {}\n", h.path, h.line, h.text));
    }
    body.push_str(&format!("\n共 {} 处匹配", hits.len()));

    Ok(ToolOutcome::text(body))
}

fn delete_file(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    let path = resolve_path(env, &arg_str(args, "path")?)?;

    // 拒绝删除工作目录根本身——这几乎总是误操作。
    if crate::paths::lexical_clean(&path) == crate::paths::lexical_clean(&env.root) {
        return Err(AppError::PermissionDenied(
            "不能删除工作目录根目录".into(),
        ));
    }

    let msg = fs::delete_path(&path, arg_bool(args, "recursive", false))?;
    Ok(ToolOutcome::text(msg))
}

async fn web_search(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    let query = arg_str(args, "query")?;
    let results =
        crate::web::search(&env.http, &query, env.search.max_results).await?;

    let content = crate::web::render_search_results(&query, &results);
    Ok(ToolOutcome {
        display: format!("搜索「{query}」得到 {} 条结果", results.len()),
        content,
        sources: results
            .iter()
            .map(|r| SourceRef {
                title: r.title.clone(),
                url: r.url.clone(),
                snippet: r.snippet.clone(),
            })
            .collect(),
        attachments: Vec::new(),
        todos: None,
    })
}

async fn fetch_url(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    let url = arg_str(args, "url")?;
    let page = crate::web::fetch_page(&env.http, &url, &env.search).await?;

    let mut body = format!(
        "# {}\n来源: {}\n\n{}",
        if page.title.is_empty() {
            page.final_url.as_str()
        } else {
            page.title.as_str()
        },
        page.final_url,
        page.markdown
    );
    if page.truncated {
        body.push_str("\n\n[正文过长已截断]");
    }

    Ok(ToolOutcome {
        display: format!("抓取 {}", page.final_url),
        content: body,
        sources: vec![SourceRef {
            title: page.title.clone(),
            url: page.final_url.clone(),
            snippet: page.markdown.chars().take(200).collect(),
        }],
        attachments: Vec::new(),
        todos: None,
    })
}

fn parse_document(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    let path = resolve_path(env, &arg_str(args, "path")?)?;
    let doc = crate::office::extract(&path, None)?;

    if doc.kind == "image" {
        return Ok(ToolOutcome::text(format!(
            "{} 是图片文件，无法解析为文本。请直接查看图片。",
            path.display()
        )));
    }

    let mut body = format!("# 文档: {}\n类型: {}\n", doc.name, doc.kind);
    if let Some(note) = &doc.note {
        body.push_str(&format!("说明: {note}\n"));
    }
    body.push_str("\n---\n\n");
    body.push_str(&doc.text);

    Ok(ToolOutcome {
        display: format!("解析文档 {}", doc.name),
        content: body,
        sources: Vec::new(),
        attachments: vec![AttachmentRef {
            name: doc.name.clone(),
            path: Some(path.display().to_string()),
            mime: None,
            size: None,
            extracted_text: Some(doc.text.clone()),
            data_url: None,
        }],
        todos: None,
    })
}

/// 供单元测试构造一个指向临时目录的工具环境。
///
/// 会真的建一个会话：`todos` 表对 `sessions` 有外键约束，
/// 用一个凭空捏造的 session_id 写待办会被数据库直接拒绝。
/// 生产路径不存在这种情况——`build_tool_env` 会先 `get_session` 校验。
#[cfg(test)]
pub(crate) fn test_env(root: &std::path::Path) -> ToolEnv {
    let db = Db::open_in_memory().unwrap();
    let session_id = db.create_session(Some("测试"), None, None).unwrap().id;

    ToolEnv {
        root: root.to_path_buf(),
        sandboxed: false,
        permission: PermissionMode::Auto,
        always_allow: HashSet::new(),
        search: SearchConfig::default(),
        http: reqwest::Client::new(),
        db: Arc::new(db),
        session_id,
        max_result_tokens: 8_000,
        memory_budget: 3_000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_definition_has_a_handler() {
        // 防止加了 schema 却忘了在 dispatch 里接上
        let names: Vec<&str> = definitions()
            .iter()
            .map(|d| d.function.name.as_str().to_string())
            .map(|s| Box::leak(s.into_boxed_str()) as &str)
            .collect();
        for n in names {
            assert!(all_names().contains(&n), "{n} 未出现在 all_names 中");
        }
    }

    #[test]
    fn read_only_tools_never_need_approval() {
        for name in [READ_FILE, LIST_DIR, SEARCH_FILES, WEB_SEARCH, FETCH_URL, RECALL_MEMORY] {
            assert!(!is_mutating(name), "{name} 不应被判定为写操作");
        }
        assert!(is_mutating(WRITE_FILE));
        assert!(is_mutating(EDIT_FILE));
        assert!(is_mutating(DELETE_FILE));
    }

    #[test]
    fn manual_mode_gates_mutating_tools() {
        let dir = tempfile::tempdir().unwrap();
        let mut env = test_env(dir.path());
        env.permission = PermissionMode::Manual;

        assert!(needs_approval(&env, WRITE_FILE));
        assert!(!needs_approval(&env, READ_FILE));

        // 加入白名单后放行
        env.always_allow.insert(WRITE_FILE.to_string());
        assert!(!needs_approval(&env, WRITE_FILE));
    }

    #[test]
    fn auto_mode_never_gates() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path()); // 默认 Auto
        assert!(!needs_approval(&env, DELETE_FILE));
    }

    /// 上面那条 `every_definition_has_a_handler` 其实只检查 `all_names()`，
    /// 而 `dispatch` 的 `other =>` 兜底会让"接了 schema 却忘了接 dispatch"
    /// 编译通过、测试通过，直到运行时才报"未知工具"。
    /// 这条才是真正的守卫：逐个真的调一次，确认没有落到兜底分支。
    #[test]
    fn every_defined_tool_is_dispatched() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());

        for def in definitions() {
            let name = &def.function.name;
            // 空参数下：多数工具会因缺少必填参数报错，`list_dir`（默认列根目录）
            // 与 `set_todo_list`（省略参数即查询）则正常返回——两者都只读，
            // 不会污染这个临时环境。关键只在于**不能**落到"未知工具"的兜底分支。
            let outcome = rt.block_on(dispatch(&env, name, &json!({})));
            if let Err(e) = outcome {
                assert!(
                    !e.to_string().contains("未知工具"),
                    "{name} 有 schema 但 dispatch 里没有对应分支"
                );
            }
        }
    }

    /// 安全底线：定时任务会在无人值守时执行，而它能调用 `run_command`。
    /// 漏掉这条，手动批准模式下模型就能悄悄埋下长期运行的后台任务。
    #[test]
    fn create_task_is_never_treated_as_read_only() {
        assert!(is_mutating(CREATE_TASK));

        let dir = tempfile::tempdir().unwrap();
        let mut env = test_env(dir.path());
        env.permission = PermissionMode::Manual;
        assert!(needs_approval(&env, CREATE_TASK));
    }

    /// 待办清单刻意**不**需要批准：它只写本会话的进度数据，
    /// 纳入审批会让手动批准模式下的多步任务被弹窗淹没。
    #[test]
    fn todo_list_updates_do_not_need_approval() {
        assert!(!is_mutating(SET_TODO_LIST));

        let dir = tempfile::tempdir().unwrap();
        let mut env = test_env(dir.path());
        env.permission = PermissionMode::Manual;
        assert!(!needs_approval(&env, SET_TODO_LIST));
    }

    #[test]
    fn sandbox_blocks_escaping_paths() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());

        assert!(resolve_path(&env, "inside.txt").is_ok());
        assert!(resolve_path(&env, "sub/dir/inside.txt").is_ok());

        // 各种越界尝试
        for bad in [
            "../outside.txt",
            "../../etc/passwd",
            "/etc/passwd",
            "~/secret.txt",
            "sub/../../outside.txt",
        ] {
            let r = resolve_path(&env, bad);
            assert!(r.is_err(), "应拦截越界路径: {bad}");
        }
    }

    #[test]
    fn reject_empty_path() {
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());
        assert!(resolve_path(&env, "   ").is_err());
    }

    #[test]
    fn unknown_tool_is_rejected() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());

        let err = rt
            .block_on(dispatch(&env, "rm_rf_everything", &json!({})))
            .unwrap_err();
        assert!(err.to_string().contains("未知工具"));
    }

    #[test]
    fn missing_required_arg_is_reported() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());

        let err = rt
            .block_on(dispatch(&env, READ_FILE, &json!({})))
            .unwrap_err();
        assert!(err.to_string().contains("path"));
    }

    #[test]
    fn dispatch_cannot_delete_workspace_root() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());

        let err = rt
            .block_on(dispatch(&env, DELETE_FILE, &json!({"path": "."})))
            .unwrap_err();
        assert!(err.to_string().contains("根目录"));
    }

    #[test]
    fn tool_results_are_token_limited() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut env = test_env(dir.path());
        env.max_result_tokens = 50;

        std::fs::write(dir.path().join("big.txt"), "内容".repeat(5000)).unwrap();
        let out = rt
            .block_on(dispatch(&env, READ_FILE, &json!({"path": "big.txt"})))
            .unwrap();

        assert!(out.content.contains("已截断"));
    }

    // ---------------------------------------------------------------- run_command

    #[test]
    fn run_command_is_never_treated_as_read_only() {
        // 这条断言是安全底线：漏了它，手动批准模式下执行任意命令将不弹窗。
        assert!(is_mutating(RUN_COMMAND), "run_command 必须算写操作");
        let dir = tempfile::tempdir().unwrap();
        let mut env = test_env(dir.path());
        env.permission = PermissionMode::Manual;
        assert!(needs_approval(&env, RUN_COMMAND));
    }

    #[test]
    fn run_command_captures_stdout() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());

        let out = rt
            .block_on(dispatch(&env, RUN_COMMAND, &json!({"command": "echo 你好"})))
            .unwrap();

        assert!(out.content.contains("你好"), "应捕获到 stdout: {}", out.content);
        assert!(out.content.contains("退出码: 0"));
    }

    #[test]
    fn run_command_reports_nonzero_exit_as_a_result_not_an_error() {
        // grep 无匹配、git diff 有差异都返回 1——那是正常结果，不是调用失败。
        // 判成错误会让模型误以为要重试，反而丢掉 stderr 里的真正线索。
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());

        let out = rt
            .block_on(dispatch(
                &env,
                RUN_COMMAND,
                &json!({"command": "echo 出错了 >&2; exit 3"}),
            ))
            .expect("非零退出不应变成 Err");

        assert!(out.content.contains("退出码: 3"), "应回报真实退出码: {}", out.content);
        assert!(out.content.contains("出错了"), "应保留 stderr: {}", out.content);
    }

    #[test]
    fn run_command_kills_command_on_timeout() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());

        let started = std::time::Instant::now();
        let out = rt
            .block_on(dispatch(
                &env,
                RUN_COMMAND,
                &json!({"command": "sleep 30", "timeout_secs": 1}),
            ))
            .unwrap();

        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "应在超时后立刻返回，而不是等命令跑完"
        );
        assert!(out.content.contains("超时"), "应说明是超时: {}", out.content);
    }

    #[test]
    fn run_command_respects_cwd_and_blocks_escaping_it() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let env = test_env(dir.path());

        // 子目录应被允许，且确实是命令的工作目录
        let out = rt
            .block_on(dispatch(
                &env,
                RUN_COMMAND,
                &json!({"command": "pwd", "cwd": "sub"}),
            ))
            .unwrap();
        assert!(out.content.contains("sub"), "cwd 应生效: {}", out.content);

        // 越界必须被沙箱拦下
        let err = rt
            .block_on(dispatch(
                &env,
                RUN_COMMAND,
                &json!({"command": "pwd", "cwd": "../../etc"}),
            ))
            .unwrap_err();
        assert!(err.to_string().contains("不在允许的工作目录内"), "got: {err}");
    }

    #[test]
    fn run_command_requires_the_command_argument() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let env = test_env(dir.path());

        let err = rt
            .block_on(dispatch(&env, RUN_COMMAND, &json!({})))
            .unwrap_err();
        assert!(err.to_string().contains("command"), "got: {err}");
    }
}
