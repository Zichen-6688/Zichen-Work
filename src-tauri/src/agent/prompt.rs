//! 系统提示词构建。
//!
//! 提示词里注入三类动态信息：运行环境（工作目录 / 沙箱、权限模式）、
//! 长期记忆、以及当前日期。这些都会显著影响模型的行为，因此每次
//! 请求都重新构建，而不是用一个静态常量。

use chrono::Local;

use crate::config::PermissionMode;
use crate::storage::models::{Todo, TodoStatus};
use crate::tools::ToolEnv;

/// 构建系统提示词。
pub fn build(env: &ToolEnv, memory_block: Option<&str>, extra: Option<&str>) -> String {
    let mut p = String::with_capacity(4096);

    p.push_str(BASE_IDENTITY);
    p.push_str("\n\n");
    p.push_str(&environment_section(env));
    p.push('\n');
    p.push_str(TOOL_GUIDANCE);

    if let Some(mem) = memory_block {
        p.push_str("\n\n");
        p.push_str(mem);
    }

    p.push_str("\n\n");
    p.push_str(CLOSING_GUIDANCE);

    if let Some(extra) = extra {
        p.push_str("\n\n");
        p.push_str(extra);
    }

    p
}

const BASE_IDENTITY: &str = "\
你是 Zichen Work 中的通用 AI 助手，帮助用户完成各类任务：处理文件、\
检索资料、分析数据、编写与修改代码。

工作要求：
- 用中文回复（除非用户使用其他语言或明确要求）。
- 回答直接切入要点，不要复述用户已经说过的内容。
- 不确定的事实先查证再下结论；不要编造文件内容、命令输出或引用来源。
- 涉及多步任务时，先说明计划再执行。";

fn environment_section(env: &ToolEnv) -> String {
    let mut s = String::from("## 当前环境\n\n");

    if env.sandboxed {
        s.push_str(&format!(
            "- 运行模式：**无工作目录**（沙箱）\n\
             - 文件工具的可用范围：`{}`\n\
             - 用户没有指定工作目录，所有文件读写都限制在该沙箱内。\
             如果需要操作用户的其他目录，请提示用户先切换到工作目录模式。\n",
            env.root.display()
        ));
    } else {
        s.push_str(&format!(
            "- 运行模式：**工作目录**\n\
             - 工作目录：`{}`\n\
             - 文件工具的相对路径都基于该目录，且**不能**访问其外部。\n",
            env.root.display()
        ));
    }

    s.push_str(&format!(
        "- 权限模式：{}\n",
        match env.permission {
            PermissionMode::Auto => "完全自动（所有操作直接执行，不会打断你）",
            PermissionMode::Manual => {
                "手动批准（写入、修改、删除文件前会请用户确认；\
                 如果用户拒绝了某个操作，不要重复尝试，而是说明情况并询问替代方案）"
            }
        }
    ));

    s.push_str(&format!("- 当前时间：{}\n", Local::now().format("%Y-%m-%d %H:%M %A")));

    s
}

const TOOL_GUIDANCE: &str = "\
## 工具使用要点

- **改文件优先用 `edit_file`**，只在创建新文件或需要整体重写时才用 `write_file`。\
`edit_file` 的 `old_string` 必须与原文逐字符一致（包括缩进），且在全文中唯一。
- **先看再改**：修改任何文件前，先用 `read_file` 确认当前内容。
- **搜索优于遍历**：定位内容用 `search_files`（支持正则），不要用 `list_dir` 层层翻目录。
- **网页分两步**：`web_search` 只返回标题与摘要；需要正文时再用 `fetch_url` 抓取具体链接。\
不要臆测未抓取页面的内容。
- **shell 是兜底手段**：能用 `read_file` / `search_files` / `write_file` / `edit_file` 做的\
事，就不要用 `run_command`（例如查文件用 `read_file` 而不是 `cat`，找内容用 `search_files`\
而不是 `grep -r`）。`run_command` 留给文件工具覆盖不到的场景：构建、测试、版本控制、包管理。
- **`run_command` 会突破工作目录**：它能访问工作目录之外的路径。执行前先确认命令确实必要，
不要把不确定的路径拼接进去。命令要**非交互**且能在超时内结束——需要用户输入的命令会立刻
拿到 EOF 而失败。
- **多步任务用 `set_todo_list` 跟踪进度**：一件事需要三步以上时，先把步骤列成清单\
再动手——用户能在界面上看到它，也就知道你在做什么。开始某一步前把它标为 `in_progress`，\
做完立刻标为 `done`，不要攒着一起改。放弃的步骤直接从清单里去掉。\
这是一次**整体替换**，每次都要提交完整清单。一两步就能完成的小事不要用，徒增噪音。
- **定时任务用 `create_task`**：用户说「每天 / 每周 / 每隔多久 / 待会儿 / 到点提醒我」时，\
用它把意图落成真正的定时任务，而不是让用户自己去设置页里建。任务会在**当前对话**中运行。\
排期不明确就先问清楚（尤其是「每天早上」具体指几点），创建后把排期复述给用户确认。
- 工具返回的错误信息里通常已包含解决线索，请据此调整参数重试，而不是原样重复调用。
- 同一轮可以并行调用多个互不依赖的工具。";

const CLOSING_GUIDANCE: &str = "\
## 收尾要求

完成用户的请求后，在最终回复里：
1. 用一两句话说明**做了什么**、结果**在哪里**（给出具体文件路径或链接）。
2. 逐条对照用户提出的需求，确认每一项都已满足；如有未完成或做了妥协的地方，明确说出来。
3. 不要为了显得完整而虚构未实际执行的操作。";

/// 把会话的待办清单渲染成提示词片段。
///
/// 为什么要注入：清单存在数据库里，而它并不出现在消息历史中。上下文一旦被
/// 裁剪，或者用户中途插话转移了话题，模型就会忘记自己列过哪些步骤——
/// 表现为重复问"接下来做什么"，或者把已经做完的事又做一遍。
///
/// 清单为空时返回 `None`，不占任何 token。
pub fn render_todos(todos: &[Todo]) -> Option<String> {
    if todos.is_empty() {
        return None;
    }

    let done = todos.iter().filter(|t| t.status == TodoStatus::Done).count();

    let mut s = format!(
        "## 当前待办清单（{done}/{} 已完成）\n\n\
         这是你自己列的进度，用户也看得到同一份。继续按它推进，\
         并在状态变化时用 `set_todo_list` 更新。\n\n",
        todos.len()
    );

    for t in todos {
        let mark = match t.status {
            TodoStatus::Pending => "[ ]",
            TodoStatus::InProgress => "[>]",
            TodoStatus::Done => "[x]",
        };
        s.push_str(&format!("{mark} {}\n", t.content));
    }

    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一个最小的工具环境用于测试提示词。
    fn env_with(root: &str, sandboxed: bool, permission: PermissionMode) -> ToolEnv {
        ToolEnv {
            root: std::path::PathBuf::from(root),
            sandboxed,
            permission,
            always_allow: Default::default(),
            search: Default::default(),
            http: reqwest::Client::new(),
            db: std::sync::Arc::new(crate::storage::Db::open_in_memory().unwrap()),
            session_id: "t".into(),
            max_result_tokens: 8000,
            memory_budget: 3000,
        }
    }

    #[test]
    fn includes_workspace_root_in_workspace_mode() {
        let env = env_with("/Users/me/project", false, PermissionMode::Auto);
        let p = build(&env, None, None);
        assert!(p.contains("/Users/me/project"));
        assert!(p.contains("工作目录"));
        assert!(!p.contains("沙箱"));
    }

    #[test]
    fn explains_sandbox_in_no_workspace_mode() {
        let env = env_with("/tmp/sandbox/abc", true, PermissionMode::Auto);
        let p = build(&env, None, None);
        assert!(p.contains("无工作目录"));
        assert!(p.contains("/tmp/sandbox/abc"));
        assert!(p.contains("沙箱"));
    }

    #[test]
    fn reflects_permission_mode() {
        let auto = build(&env_with("/x", false, PermissionMode::Auto), None, None);
        assert!(auto.contains("完全自动"));

        let manual = build(&env_with("/x", false, PermissionMode::Manual), None, None);
        assert!(manual.contains("手动批准"));
        assert!(manual.contains("不要重复尝试"), "应告知被拒后不要死循环重试");
    }

    #[test]
    fn injects_memory_block_when_present() {
        let env = env_with("/x", false, PermissionMode::Auto);
        let p = build(&env, Some("## 关于用户的长期记忆\n- 用户是工程师\n"), None);
        assert!(p.contains("用户是工程师"));
    }

    #[test]
    fn omits_memory_section_when_absent() {
        let env = env_with("/x", false, PermissionMode::Auto);
        let p = build(&env, None, None);
        assert!(!p.contains("长期记忆"));
    }

    #[test]
    fn always_includes_closing_requirements() {
        let env = env_with("/x", false, PermissionMode::Auto);
        let p = build(&env, None, None);
        assert!(p.contains("收尾要求"), "收尾要求必须始终存在");
        assert!(p.contains("逐条对照用户提出的需求"));
    }

    #[test]
    fn mentions_current_date() {
        let env = env_with("/x", false, PermissionMode::Auto);
        let p = build(&env, None, None);
        let year = Local::now().format("%Y").to_string();
        assert!(p.contains(&year), "提示词应包含当前年份");
    }

    #[test]
    fn appends_extra_section_last() {
        let env = env_with("/x", false, PermissionMode::Auto);
        let p = build(&env, None, Some("## 附加说明\n特殊要求在此"));
        assert!(p.contains("特殊要求在此"));
    }

    fn todo(content: &str, status: TodoStatus) -> Todo {
        Todo {
            id: content.into(),
            session_id: "s".into(),
            content: content.into(),
            status,
            position: 0,
            created_at: 0,
            updated_at: 0,
        }
    }

    /// 清单不在消息历史里，不注入的话上下文一裁剪模型就忘了自己的进度。
    #[test]
    fn todos_are_injected_with_progress_and_marks() {
        let block = render_todos(&[
            todo("读代码", TodoStatus::Done),
            todo("改实现", TodoStatus::InProgress),
            todo("跑测试", TodoStatus::Pending),
        ])
        .expect("非空清单应生成片段");

        assert!(block.contains("1/3 已完成"));
        assert!(block.contains("[x] 读代码"));
        assert!(block.contains("[>] 改实现"));
        assert!(block.contains("[ ] 跑测试"));
    }

    /// 没有待办时不能凭空多出一段，白占 token。
    #[test]
    fn no_block_is_produced_for_an_empty_list() {
        assert!(render_todos(&[]).is_none());
    }

    /// 注入的内容要能真的进入系统提示词。
    #[test]
    fn the_todo_block_reaches_the_system_prompt() {
        let env = env_with("/x", false, PermissionMode::Auto);
        let block = render_todos(&[todo("改实现", TodoStatus::InProgress)]).unwrap();
        let p = build(&env, None, Some(&block));
        assert!(p.contains("改实现"));
        assert!(p.contains("当前待办清单"));
    }
}
