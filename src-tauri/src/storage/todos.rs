//! 会话内待办清单的持久化。
//!
//! 待办是助手在对话过程中自己拆解出来的步骤，用于向用户展示"现在做到哪了"。
//! 它不排期、不后台执行，也不产生任何外部副作用——唯一的作用是把进度可视化。

use rusqlite::{params, Connection, OptionalExtension};

use super::models::{Todo, TodoStatus};
use super::{new_id, now_ms, Db};
use crate::error::{AppError, AppResult};

/// 助手提交的一份待办。整体替换时按数组顺序决定展示顺序。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewTodo {
    pub content: String,
    #[serde(default = "default_pending")]
    pub status: String,
}

fn default_pending() -> String {
    "pending".into()
}

/// 一次能提交的待办条数上限。
///
/// 清单是给人看的进度条，不是需求文档——超过二十条时用户已经读不过来了，
/// 通常意味着模型把粒度切得太碎。
pub const MAX_TODOS_PER_SESSION: usize = 20;

/// 单条待办的字符上限。
pub const MAX_TODO_CHARS: usize = 200;

impl Db {
    /// 按顺序列出某会话的待办。
    pub fn list_todos(&self, session_id: &str) -> AppResult<Vec<Todo>> {
        let conn = self.conn.lock().unwrap();
        query_todos(&conn, session_id)
    }

    /// **整体替换**某会话的待办清单。
    ///
    /// 传空数组即清空。语义与模型的工具约定一致：它每次都提交完整清单，
    /// 而不是增量追加——这样"删掉放弃的项"与"调整顺序"都无需额外接口。
    pub fn replace_todos(&self, session_id: &str, items: &[NewTodo]) -> AppResult<Vec<Todo>> {
        if items.len() > MAX_TODOS_PER_SESSION {
            return Err(AppError::Config(format!(
                "待办最多 {MAX_TODOS_PER_SESSION} 条，当前 {} 条",
                items.len()
            )));
        }

        let now = now_ms();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        // 先砍掉超出的尾巴，再逐条写入——顺序不能反，
        // 否则缩短清单时旧的后缀会留在库里。
        tx.execute(
            "DELETE FROM todos WHERE session_id = ?1 AND position >= ?2",
            params![session_id, items.len() as i64],
        )?;

        for (idx, item) in items.iter().enumerate() {
            let position = idx as i64;

            // 按 position 就地更新而不是"全删全插"。
            //
            // 后者会让每一条的 id 都变，前端列表整片重挂载：勾选动画丢失、
            // 展开状态被重置。位置相同即视为同一条，id 得以保留。
            let updated = tx.execute(
                "UPDATE todos SET content = ?1, status = ?2, updated_at = ?3
                 WHERE session_id = ?4 AND position = ?5",
                params![item.content, item.status, now, session_id, position],
            )?;

            if updated == 0 {
                tx.execute(
                    "INSERT INTO todos
                        (id, session_id, content, status, position, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                    params![
                        new_id(),
                        session_id,
                        item.content,
                        item.status,
                        position,
                        now
                    ],
                )?;
            }
        }

        // 必须在事务内查，且**不能**走 self.list_todos()：
        // `conn` 是 std 的 Mutex，不可重入，持锁再取锁会直接死锁。
        let todos = query_todos(&tx, session_id)?;
        tx.commit()?;
        Ok(todos)
    }

    /// 清空某会话的待办。
    pub fn clear_todos(&self, session_id: &str) -> AppResult<Vec<Todo>> {
        self.replace_todos(session_id, &[])
    }

    /// 设置单条待办的状态（用户在界面上勾选）。
    pub fn set_todo_status(&self, id: &str, status: TodoStatus) -> AppResult<()> {
        let now = now_ms();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        let session_id: Option<String> = tx
            .query_row("SELECT session_id FROM todos WHERE id = ?1", params![id], |row| {
                row.get(0)
            })
            .optional()?;
        let Some(session_id) = session_id else {
            return Err(AppError::NotFound(format!("待办 {id}")));
        };

        // "正在做"同一时刻只允许一条。用户勾选时同样维持这个约束——
        // 否则会出现两条同时在做的项，进度条上的"正在做：xxx"就失去了意义。
        if status == TodoStatus::InProgress {
            tx.execute(
                "UPDATE todos SET status = 'pending', updated_at = ?1
                 WHERE session_id = ?2 AND status = 'in_progress' AND id <> ?3",
                params![now, session_id, id],
            )?;
        }

        tx.execute(
            "UPDATE todos SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![status.as_str(), now, id],
        )?;

        tx.commit()?;
        Ok(())
    }

    /// 删除单条待办，后续项自动补位以保持 position 连续。
    pub fn delete_todo(&self, id: &str) -> AppResult<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;

        let (session_id, position): (String, i64) = tx
            .query_row(
                "SELECT session_id, position FROM todos WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| AppError::NotFound(format!("待办 {id}")))?;

        tx.execute("DELETE FROM todos WHERE id = ?1", params![id])?;
        tx.execute(
            "UPDATE todos SET position = position - 1
             WHERE session_id = ?1 AND position > ?2",
            params![session_id, position],
        )?;

        tx.commit()?;
        Ok(())
    }
}

fn query_todos(conn: &Connection, session_id: &str) -> AppResult<Vec<Todo>> {
    let mut stmt = conn.prepare(
        "SELECT id, session_id, content, status, position, created_at, updated_at
         FROM todos WHERE session_id = ?1 ORDER BY position ASC",
    )?;
    let rows = stmt.query_map(params![session_id], map_todo)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn map_todo(row: &rusqlite::Row<'_>) -> rusqlite::Result<Todo> {
    let status: String = row.get(3)?;
    Ok(Todo {
        id: row.get(0)?,
        session_id: row.get(1)?,
        content: row.get(2)?,
        // 读自己的库，遇到脏数据宁可退化成 pending 也别让整条查询失败；
        // 解析**模型输入**时才是严格拒绝（见 tools::todo）。
        status: TodoStatus::parse(&status).unwrap_or(TodoStatus::Pending),
        position: row.get(4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn todo(content: &str, status: &str) -> NewTodo {
        NewTodo {
            content: content.into(),
            status: status.into(),
        }
    }

    fn session(db: &Db) -> String {
        db.create_session(Some("测试"), None, None).unwrap().id
    }

    #[test]
    fn replace_writes_the_whole_list_in_order() {
        let db = Db::open_in_memory().unwrap();
        let sid = session(&db);

        let todos = db
            .replace_todos(
                &sid,
                &[todo("第一步", "in_progress"), todo("第二步", "pending")],
            )
            .unwrap();

        assert_eq!(todos.len(), 2);
        assert_eq!(todos[0].content, "第一步");
        assert_eq!(todos[0].position, 0);
        assert_eq!(todos[0].status, TodoStatus::InProgress);
        assert_eq!(todos[1].content, "第二步");
        assert_eq!(todos[1].position, 1);
    }

    #[test]
    fn replace_is_a_full_replacement_not_an_append() {
        let db = Db::open_in_memory().unwrap();
        let sid = session(&db);

        db.replace_todos(&sid, &[todo("旧一", "done"), todo("旧二", "done")])
            .unwrap();
        let todos = db.replace_todos(&sid, &[todo("新一", "pending")]).unwrap();

        assert_eq!(todos.len(), 1, "未列出的旧项必须被删掉");
        assert_eq!(todos[0].content, "新一");
    }

    /// 同位置重写要保住 id：前端列表靠它做 key，换 id 会让整片重挂载。
    #[test]
    fn replacing_at_the_same_position_keeps_the_id() {
        let db = Db::open_in_memory().unwrap();
        let sid = session(&db);

        let before = db
            .replace_todos(&sid, &[todo("写代码", "pending"), todo("跑测试", "pending")])
            .unwrap();
        let after = db
            .replace_todos(&sid, &[todo("写代码", "done"), todo("跑测试", "in_progress")])
            .unwrap();

        assert_eq!(after[0].id, before[0].id);
        assert_eq!(after[1].id, before[1].id);
        assert_eq!(after[0].status, TodoStatus::Done);
        assert_eq!(after[1].status, TodoStatus::InProgress);
    }

    #[test]
    fn clear_empties_the_list() {
        let db = Db::open_in_memory().unwrap();
        let sid = session(&db);

        db.replace_todos(&sid, &[todo("一件", "pending")]).unwrap();
        assert!(db.clear_todos(&sid).unwrap().is_empty());
        assert!(db.list_todos(&sid).unwrap().is_empty());
    }

    #[test]
    fn todos_are_isolated_per_session() {
        let db = Db::open_in_memory().unwrap();
        let a = session(&db);
        let b = session(&db);

        db.replace_todos(&a, &[todo("A 的事", "pending")]).unwrap();
        db.replace_todos(&b, &[todo("B 的事", "pending")]).unwrap();

        assert_eq!(db.list_todos(&a).unwrap().len(), 1);
        assert_eq!(db.list_todos(&a).unwrap()[0].content, "A 的事");
        assert_eq!(db.list_todos(&b).unwrap()[0].content, "B 的事");
    }

    /// 删会话时靠外键级联清理，不留孤儿行。
    #[test]
    fn deleting_a_session_removes_its_todos() {
        let db = Db::open_in_memory().unwrap();
        let sid = session(&db);
        db.replace_todos(&sid, &[todo("待办", "pending")]).unwrap();

        db.delete_session(&sid).unwrap();

        assert!(db.list_todos(&sid).unwrap().is_empty());
    }

    #[test]
    fn too_many_todos_are_rejected() {
        let db = Db::open_in_memory().unwrap();
        let sid = session(&db);

        let items: Vec<NewTodo> = (0..MAX_TODOS_PER_SESSION + 1)
            .map(|i| todo(&format!("第 {i} 项"), "pending"))
            .collect();

        assert!(db.replace_todos(&sid, &items).is_err());
        assert!(db.list_todos(&sid).unwrap().is_empty(), "拒绝时不应留下半截数据");
    }

    #[test]
    fn set_status_promotes_one_and_demotes_the_previous() {
        let db = Db::open_in_memory().unwrap();
        let sid = session(&db);

        let todos = db
            .replace_todos(&sid, &[todo("一", "in_progress"), todo("二", "pending")])
            .unwrap();
        db.set_todo_status(&todos[1].id, TodoStatus::InProgress).unwrap();

        let after = db.list_todos(&sid).unwrap();
        assert_eq!(after[1].status, TodoStatus::InProgress);
        assert_eq!(after[0].status, TodoStatus::Pending, "旧的进行中项要退回 pending");
    }

    #[test]
    fn set_status_on_a_missing_todo_reports_not_found() {
        let db = Db::open_in_memory().unwrap();
        assert!(matches!(
            db.set_todo_status("不存在", TodoStatus::Done),
            Err(AppError::NotFound(_))
        ));
    }

    #[test]
    fn delete_keeps_positions_contiguous() {
        let db = Db::open_in_memory().unwrap();
        let sid = session(&db);

        let todos = db
            .replace_todos(
                &sid,
                &[todo("一", "pending"), todo("二", "pending"), todo("三", "pending")],
            )
            .unwrap();
        db.delete_todo(&todos[0].id).unwrap();

        let after = db.list_todos(&sid).unwrap();
        assert_eq!(after.len(), 2);
        assert_eq!(after[0].content, "二");
        assert_eq!(after[0].position, 0, "后续项要补位");
        assert_eq!(after[1].position, 1);
    }
}
