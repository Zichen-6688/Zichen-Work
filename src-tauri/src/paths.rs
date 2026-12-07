//! 应用数据目录的解析。
//!
//! macOS:   ~/Library/Application Support/com.zichen.work
//! Linux:   ~/.local/share/com.zichen.work
//! Windows: %APPDATA%\com.zichen.work

use std::path::{Path, PathBuf};

use crate::error::AppResult;

pub const APP_DIR_NAME: &str = "com.zichen.work";

/// 应用数据根目录，不存在则创建。
pub fn data_dir() -> AppResult<PathBuf> {
    let base = dirs::data_dir()
        .ok_or_else(|| crate::error::AppError::Config("无法定位系统数据目录".into()))?;
    let dir = base.join(APP_DIR_NAME);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn config_file() -> AppResult<PathBuf> {
    Ok(data_dir()?.join("config.json"))
}

pub fn database_file() -> AppResult<PathBuf> {
    Ok(data_dir()?.join("zichen.db"))
}

/// 迁移 / 备份 / 会话产物的存放处。
pub fn workspace_subdir(name: &str) -> AppResult<PathBuf> {
    let dir = data_dir()?.join(name);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// 无工作目录模式下，每个会话获得一个受管沙箱目录，
/// 文件工具只能在这里活动。
pub fn session_sandbox(session_id: &str) -> AppResult<PathBuf> {
    // 会话 id 是 UUID，不含路径分隔符；仍做一次防御性校验。
    let safe: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let dir = workspace_subdir("sandboxes")?.join(safe);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// 归一化路径：展开 `~`、转为绝对路径、消除 `..`，
/// 但**不**要求路径已存在（写新文件时也要归一化）。
pub fn normalize(input: &str, base: Option<&Path>) -> PathBuf {
    let expanded = if let Some(rest) = input.strip_prefix("~/") {
        dirs::home_dir()
            .map(|h| h.join(rest))
            .unwrap_or_else(|| PathBuf::from(input))
    } else if input == "~" {
        dirs::home_dir().unwrap_or_else(|| PathBuf::from(input))
    } else {
        PathBuf::from(input)
    };

    let absolute = if expanded.is_absolute() {
        expanded
    } else if let Some(base) = base {
        base.join(expanded)
    } else {
        expanded
    };

    lexical_clean(&absolute)
}

/// 纯词法地消除 `.` 与 `..`，不触碰文件系统。
///
/// 不能用 `canonicalize`：它对不存在的路径会失败，而且会解析符号链接，
/// 导致"写一个新文件"这种常见场景无法做越界校验。
pub fn lexical_clean(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut out: Vec<Component> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                // 只在上一段是普通目录名时才弹出，避免吃掉根或前缀。
                match out.last() {
                    Some(Component::Normal(_)) => {
                        out.pop();
                    }
                    Some(Component::RootDir) | Some(Component::Prefix(_)) => {}
                    _ => out.push(comp),
                }
            }
            other => out.push(other),
        }
    }

    let mut buf = PathBuf::new();
    for c in out {
        buf.push(c.as_os_str());
    }
    if buf.as_os_str().is_empty() {
        PathBuf::from("/")
    } else {
        buf
    }
}

/// 判断 `candidate` 是否位于 `root` 之内（含 root 本身）。
///
/// 两侧都会先做符号链接解析（若存在），防止用软链绕过沙箱。
pub fn is_within(root: &Path, candidate: &Path) -> bool {
    // 两侧都必须走同一套解析逻辑。若 root 用 canonicalize 而 candidate 用
    // resolve_existing_prefix，在 root 不存在时两者会得到不同形式的前缀
    // （例如 macOS 上 /tmp -> /private/tmp），导致合法路径被误判为越界。
    let root = resolve_existing_prefix(root);
    let candidate = resolve_existing_prefix(candidate);
    candidate.starts_with(&root)
}

/// 对路径中**已存在**的最长前缀做符号链接解析，其余部分保持字面。
///
/// 这样即便目标是尚不存在的文件，也能正确识别其真实落点，
/// 从而拦截 `sandbox/link -> /etc` 这类绕过。
fn resolve_existing_prefix(path: &Path) -> PathBuf {
    if let Ok(real) = path.canonicalize() {
        return real;
    }

    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path.to_path_buf();

    while let Some(parent) = cursor.parent() {
        if let Some(name) = cursor.file_name() {
            suffix.push(name.to_os_string());
        }
        if let Ok(real) = parent.canonicalize() {
            let mut out = real;
            for seg in suffix.iter().rev() {
                out.push(seg);
            }
            return out;
        }
        if parent.as_os_str().is_empty() || parent == cursor {
            break;
        }
        cursor = parent.to_path_buf();
    }

    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_dot_segments() {
        assert_eq!(lexical_clean(Path::new("/a/b/../c")), PathBuf::from("/a/c"));
        assert_eq!(lexical_clean(Path::new("/a/./b")), PathBuf::from("/a/b"));
    }

    #[test]
    fn does_not_escape_root() {
        // 根之上不能再"弹出"，否则 "/../../etc" 会变成 "etc" 这种相对路径。
        assert_eq!(lexical_clean(Path::new("/../etc")), PathBuf::from("/etc"));
    }

    #[test]
    fn detects_containment() {
        let root = PathBuf::from("/tmp/sandbox");
        assert!(is_within(&root, &PathBuf::from("/tmp/sandbox/a/b.txt")));
        assert!(is_within(&root, &root));
        assert!(!is_within(&root, &PathBuf::from("/tmp/sandbox-evil/x")));
        assert!(!is_within(&root, &PathBuf::from("/etc/passwd")));
    }
}
