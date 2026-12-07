//! 应用配置的读写与默认值。
//!
//! 配置文件位于 `~/Library/Application Support/com.zichen.work/config.json`
//! （由 `paths::config_file` 决定）。首次启动时写入默认配置。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::error::{AppError, AppResult};

// ==========================================================================
// 模型
// ==========================================================================

/// 一个 OpenAI 兼容的模型端点。
///
/// `base_url` 应指向兼容服务的根（如 `https://api.openai.com/v1`），
/// 请求时拼接 `/chat/completions`。这样 DeepSeek、Moonshot、通义、
/// OpenRouter、Ollama、vLLM、LM Studio 等都能直接用。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProfile {
    pub id: String,
    /// 展示名，留空则用 `model` 字段。
    #[serde(default)]
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    pub model: String,
    #[serde(default = "default_temperature")]
    pub temperature: f32,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    /// 是否支持图片输入（决定能否把图片作为 content part 发出）。
    #[serde(default)]
    pub supports_vision: bool,
    /// 是否支持 function calling。不支持时 Agent 退化为提示词驱动的工具协议。
    #[serde(default = "default_true")]
    pub supports_tools: bool,
    /// 额外请求头，用于某些需要特殊 header 的网关。
    #[serde(default)]
    pub extra_headers: Vec<(String, String)>,
}

fn default_temperature() -> f32 {
    0.7
}

fn default_true() -> bool {
    true
}

impl ModelProfile {
    /// 拼接出 chat completions 的完整地址，容忍用户填了带或不带尾斜杠、
    /// 带或不带 `/v1` 的各种写法。
    pub fn completions_url(&self) -> String {
        let base = self.base_url.trim().trim_end_matches('/');
        if base.ends_with("/chat/completions") {
            base.to_string()
        } else {
            format!("{base}/chat/completions")
        }
    }

    pub fn display_name(&self) -> &str {
        if self.name.is_empty() {
            &self.model
        } else {
            &self.name
        }
    }
}

// ==========================================================================
// 工作目录
// ==========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceMode {
    /// 绑定一个工作目录，文件工具被限制在该目录内。
    Workspace,
    /// 无工作目录：文件工具只允许访问系统临时目录下的会话沙箱。
    #[default]
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceConfig {
    #[serde(default)]
    pub mode: WorkspaceMode,
    /// `mode == Workspace` 时生效，必须是绝对路径。
    #[serde(default)]
    pub root: Option<PathBuf>,
    /// 单次读取文件的最大字节数，超出则截断并提示模型。
    #[serde(default = "default_max_read_bytes")]
    pub max_read_bytes: usize,
}

fn default_max_read_bytes() -> usize {
    256 * 1024
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            mode: WorkspaceMode::None,
            root: None,
            max_read_bytes: default_max_read_bytes(),
        }
    }
}

// ==========================================================================
// 权限
// ==========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// 完全自动：所有工具调用直接执行，不打断。
    Auto,
    /// 手动批准：写文件、删文件等"有副作用"的操作需要用户逐条确认。
    #[default]
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionConfig {
    #[serde(default)]
    pub mode: PermissionMode,
    /// 在手动模式下也被放行的工具名白名单。读取类操作默认在此列。
    #[serde(default = "default_always_allow")]
    pub always_allow: Vec<String>,
}

fn default_always_allow() -> Vec<String> {
    vec![
        "read_file".into(),
        "list_dir".into(),
        "search_files".into(),
        "web_search".into(),
        "fetch_url".into(),
        "recall_memory".into(),
    ]
}

impl Default for PermissionConfig {
    fn default() -> Self {
        Self {
            mode: PermissionMode::Manual,
            always_allow: default_always_allow(),
        }
    }
}

// ==========================================================================
// 搜索
// ==========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchConfig {
    /// 结果条数上限。
    #[serde(default = "default_search_count")]
    pub max_results: usize,
    /// 抓取网页正文时，塞进上下文的字符上限。
    #[serde(default = "default_fetch_chars")]
    pub max_page_chars: usize,
    /// 抓取超时（秒）。
    #[serde(default = "default_fetch_timeout")]
    pub timeout_secs: u64,
    /// 是否把抓到的网页正文自动转为 Markdown（关闭则保留纯文本）。
    #[serde(default = "default_true")]
    pub html_to_markdown: bool,
}

fn default_search_count() -> usize {
    8
}

fn default_fetch_chars() -> usize {
    20_000
}

fn default_fetch_timeout() -> u64 {
    20
}

impl Default for SearchConfig {
    fn default() -> Self {
        Self {
            max_results: default_search_count(),
            max_page_chars: default_fetch_chars(),
            timeout_secs: default_fetch_timeout(),
            html_to_markdown: true,
        }
    }
}

// ==========================================================================
// 记忆
// ==========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryConfig {
    /// 是否启用永久记忆层。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 硬上限（token）。超出后由淘汰策略压缩，绝不突破。
    #[serde(default = "default_memory_tokens")]
    pub max_tokens: usize,
    /// 每轮对话结束后是否自动反思并沉淀新记忆。
    #[serde(default = "default_true")]
    pub auto_learn: bool,
}

fn default_memory_tokens() -> usize {
    3000
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_tokens: default_memory_tokens(),
            auto_learn: true,
        }
    }
}

// ==========================================================================
// 界面
// ==========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    Dark,
    Light,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiConfig {
    #[serde(default)]
    pub theme: Theme,
    /// 发送键：true = Enter 发送，false = Cmd/Ctrl+Enter 发送。
    #[serde(default = "default_true")]
    pub send_on_enter: bool,
    /// 流式输出。
    #[serde(default = "default_true")]
    pub streaming: bool,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            theme: Theme::Dark,
            send_on_enter: true,
            streaming: true,
        }
    }
}

// ==========================================================================
// 顶层配置
// ==========================================================================

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct AppConfig {
    pub models: Vec<ModelProfile>,
    /// 当前选中的 `ModelProfile::id`。
    pub active_model: Option<String>,
    pub workspace: WorkspaceConfig,
    pub permission: PermissionConfig,
    pub search: SearchConfig,
    pub memory: MemoryConfig,
    pub ui: UiConfig,
}

impl AppConfig {
    pub fn active_profile(&self) -> Option<&ModelProfile> {
        let id = self.active_model.as_deref()?;
        self.models.iter().find(|m| m.id == id)
    }

    /// 读取配置；文件不存在时落盘一份默认配置。
    pub fn load_or_init(path: &std::path::Path) -> AppResult<Self> {
        if !path.exists() {
            let cfg = Self::default();
            cfg.save(path)?;
            return Ok(cfg);
        }

        let raw = std::fs::read_to_string(path)?;
        if raw.trim().is_empty() {
            let cfg = Self::default();
            cfg.save(path)?;
            return Ok(cfg);
        }

        // 容忍用户手改出的语法错误：报错而不是静默重置，避免丢配置。
        serde_json::from_str::<Self>(&raw).map_err(|e| {
            AppError::Config(format!(
                "配置文件解析失败 ({}): {e}",
                path.display()
            ))
        })
    }

    /// 原子写入：先写临时文件再 rename，避免中途崩溃留下半截文件。
    pub fn save(&self, path: &std::path::Path) -> AppResult<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}
