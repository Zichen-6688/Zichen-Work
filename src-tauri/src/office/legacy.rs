//! 旧版二进制 Office 格式（.doc / .xls / .ppt）的兜底转换。
//!
//! 这些是 OLE 复合文档，不是 zip，Rust 生态没有成熟的纯 Rust 解析方案。
//! macOS 自带 `textutil` 可以转换，于是走外部进程；其他平台明确报错，
//! 而不是静默返回空内容让模型以为文件是空的。

use std::path::Path;
use std::process::Command;

use crate::error::{AppError, AppResult};

/// 用系统工具把旧格式转成纯文本。
pub fn convert_with_textutil(path: &Path) -> AppResult<String> {
    #[cfg(target_os = "macos")]
    {
        // textutil 对不存在的文件会"成功"退出并输出空内容，
        // 不先检查就会把缺文件误报成"文档没有文字"。
        if !path.exists() {
            return Err(AppError::NotFound(format!(
                "文件不存在: {}",
                path.display()
            )));
        }

        let output = Command::new("textutil")
            .arg("-convert")
            .arg("txt")
            .arg("-stdout")
            .arg(path)
            .output()
            .map_err(|e| AppError::Io(format!("调用 textutil 失败: {e}")))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(AppError::Parse(format!(
                "textutil 转换失败（{}）: {}",
                output.status,
                stderr.trim()
            )));
        }

        // textutil 输出的 txt 在中文环境下是 UTF-8，但保险起见统一解码。
        Ok(super::decode_text(&output.stdout))
    }

    #[cfg(not(target_os = "macos"))]
    {
        let ext = super::extension_of(path);
        Err(AppError::Parse(format!(
            "无法读取旧版 .{ext} 文件：该格式需要系统转换工具，当前平台不支持。\
             请先用 Office 或 LibreOffice 另存为 .{}x 格式。",
            if ext == "ppt" { "ppt" } else { ext.as_str() }
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_reports_error_not_panic() {
        let r = convert_with_textutil(Path::new("/definitely/not/here.doc"));
        assert!(r.is_err());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn non_macos_gives_actionable_message() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.doc");
        std::fs::write(&p, b"\xD0\xCF\x11\xE0").unwrap();
        let err = convert_with_textutil(&p).unwrap_err().to_string();
        assert!(err.contains("另存为"), "应提示用户如何解决: {err}");
    }
}
