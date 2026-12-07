//! 执行 shell 命令。
//!
//! 这是工具层里**唯一能突破工作目录沙箱**的能力：`resolve_path` 只能约束命令的
//! 工作目录，约束不了命令本身（`cat /etc/passwd`、`rm -rf ~` 都拦不住）。
//! 因此防线不放在这里，而放在权限门控上——`is_mutating` 把它判定为写操作，
//! 手动批准模式下每次调用都会弹窗并显示**完整命令全文**；完全自动模式下直接执行
//! （包括定时任务无人值守时），这是用户选择该模式时接受的权衡。
//!
//! 不做命令黑名单：`sh -c` 的绕过方式太多（引号拼接、变量展开、`$IFS`、
//! base64 解回再执行），黑名单既拦不住有意的绕过，又会给人虚假的安全感。
//! 宁可把边界如实写进工具描述与系统提示词，让用户清楚自己在批准什么。

use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::process::Command;

use crate::error::{AppError, AppResult};

use super::{ToolEnv, ToolOutcome, arg_str, arg_usize, resolve_path};

/// 默认超时。
///
/// 工具调用是**串行**执行的（`agent::execute_tool_call` 逐个 await），
/// 一条卡住的命令会阻塞同轮后续所有工具乃至整个回合，所以超时是必需项而非可选项。
const DEFAULT_TIMEOUT_SECS: u64 = 60;

/// 允许模型请求的最长超时，防止一条命令把回合挂死。
const MAX_TIMEOUT_SECS: u64 = 600;

/// 执行一条 shell 命令并把输出回填给模型。
pub async fn run_command(env: &ToolEnv, args: &Value) -> AppResult<ToolOutcome> {
    let command = arg_str(args, "command")?;
    if command.trim().is_empty() {
        return Err(AppError::Config("command 不能为空".into()));
    }

    // cwd 必须走沙箱校验：这是本工具唯一能约束住的部分。
    let cwd = resolve_path(
        env,
        args.get("cwd").and_then(|v| v.as_str()).unwrap_or("."),
    )?;
    if !cwd.is_dir() {
        return Err(AppError::Config(format!(
            "工作目录不存在或不是目录: {}",
            cwd.display()
        )));
    }

    let timeout_secs = arg_usize(args, "timeout_secs")
        .map(|v| v as u64)
        .unwrap_or(DEFAULT_TIMEOUT_SECS)
        .clamp(1, MAX_TIMEOUT_SECS);

    let mut cmd = shell_command(&command);
    cmd.current_dir(&cwd)
        // 命令若尝试交互式读取，立刻拿到 EOF 而不是把回合挂死。
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // 超时（或在回合被中断时 drop 掉 future）会自动杀掉子进程，不留孤儿。
        // 注意：对 `sh -c "a; b"` 这类命令，被杀的是 sh 本身，它已 fork 出去的
        // 孙进程可能存活——要做到完全彻底需要进程组，暂不引入该复杂度。
        .kill_on_drop(true);

    match tokio::time::timeout(Duration::from_secs(timeout_secs), cmd.output()).await {
        Ok(Ok(output)) => {
            let stdout = crate::office::decode_text(&output.stdout);
            let stderr = crate::office::decode_text(&output.stderr);
            Ok(ToolOutcome::text(format_output(
                &command,
                &cwd,
                output.status.code(),
                &stdout,
                &stderr,
            )))
        }

        Ok(Err(e)) => Err(AppError::Io(format!("执行命令失败: {e}"))),

        // 超时**不算工具错误**：模型需要据此区分"命令写错了"和"耗时太长"，
        // 两者的下一步动作完全不同。
        Err(_) => Ok(ToolOutcome::text(format!(
            "$ {command}\n\
             工作目录: {}\n\n\
             命令超时（超过 {timeout_secs} 秒），已被终止，未取得输出。\n\
             若这是预期内的长任务，可用更大的 timeout_secs 重试（上限 {MAX_TIMEOUT_SECS}），\
             或把它拆成更小的步骤。",
            cwd.display()
        ))),
    }
}

/// 按平台选择 shell。
///
/// 用 `sh -c <整串>` 而不是把命令拆成 argv：模型给的是完整命令行，
/// 里面可能有管道、重定向、`&&`、引号，拆开就破坏了这些语法。
fn shell_command(command: &str) -> Command {
    if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(command);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command);
        c
    }
}

/// 拼装给模型看的结果。
///
/// 非零退出**不当成工具错误**——`grep` 无匹配返回 1、`git diff` 有差异返回 1，
/// 这些都是正常结果；而且 stderr 里往往正是模型需要的那条线索。
/// 把它们判成失败会让模型误以为调用本身出了问题，转而重试同样的命令。
fn format_output(command: &str, cwd: &std::path::Path, code: Option<i32>, stdout: &str, stderr: &str) -> String {
    let exit = match code {
        Some(c) => c.to_string(),
        // 被信号杀死时 code() 为 None，如实说明而不是伪装成 0。
        None => "（被信号终止）".to_string(),
    };

    let stdout = stdout.trim_end();
    let stderr = stderr.trim_end();

    let mut out = format!("$ {command}\n工作目录: {}\n退出码: {exit}\n", cwd.display());

    if stdout.is_empty() && stderr.is_empty() {
        out.push_str("\n（命令执行成功，但没有产生任何输出）");
        return out;
    }

    if !stdout.is_empty() {
        out.push_str("\n--- stdout ---\n");
        out.push_str(stdout);
    }
    if !stderr.is_empty() {
        out.push_str("\n--- stderr ---\n");
        out.push_str(stderr);
    }

    out
}
