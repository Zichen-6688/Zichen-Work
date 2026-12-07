//! 统一错误类型。
//!
//! 所有对外暴露的 `#[tauri::command]` 都返回 `Result<T, AppError>`，
//! 由 `serde` 序列化成前端可直接展示的结构。

use serde::{Serialize, Serializer};

pub type AppResult<T> = Result<T, AppError>;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("配置错误: {0}")]
    Config(String),

    #[error("模型服务错误: {0}")]
    Llm(String),

    #[error("网络错误: {0}")]
    Network(String),

    #[error("文件操作失败: {0}")]
    Io(String),

    #[error("路径越界: {0} 不在允许的工作目录内")]
    PathOutsideWorkspace(String),

    #[error("权限被拒绝: {0}")]
    PermissionDenied(String),

    #[error("数据库错误: {0}")]
    Database(String),

    #[error("解析失败: {0}")]
    Parse(String),

    #[error("未找到: {0}")]
    NotFound(String),

    #[error("操作已取消")]
    Cancelled,

    #[error("{0}")]
    Other(String),
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::Io(e.to_string())
    }
}

impl From<serde_json::Error> for AppError {
    fn from(e: serde_json::Error) -> Self {
        AppError::Parse(e.to_string())
    }
}

impl From<reqwest::Error> for AppError {
    fn from(e: reqwest::Error) -> Self {
        if e.is_timeout() {
            AppError::Network(format!("请求超时: {e}"))
        } else if e.is_connect() {
            AppError::Network(format!("无法连接: {e}"))
        } else {
            AppError::Network(e.to_string())
        }
    }
}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        AppError::Database(e.to_string())
    }
}

impl From<tauri::Error> for AppError {
    fn from(e: tauri::Error) -> Self {
        AppError::Other(e.to_string())
    }
}

/// 序列化为 `{ "kind": "...", "message": "..." }`。
///
/// 前端据 `kind` 决定提示样式（如权限类错误高亮为警告色），
/// `message` 直接展示给用户看。
impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;

        let kind = match self {
            AppError::Config(_) => "config",
            AppError::Llm(_) => "llm",
            AppError::Network(_) => "network",
            AppError::Io(_) => "io",
            AppError::PathOutsideWorkspace(_) => "path_outside_workspace",
            AppError::PermissionDenied(_) => "permission_denied",
            AppError::Database(_) => "database",
            AppError::Parse(_) => "parse",
            AppError::NotFound(_) => "not_found",
            AppError::Cancelled => "cancelled",
            AppError::Other(_) => "other",
        };

        let mut s = serializer.serialize_struct("AppError", 2)?;
        s.serialize_field("kind", kind)?;
        s.serialize_field("message", &self.to_string())?;
        s.end()
    }
}
