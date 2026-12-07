//! SQLite 持久化层。
//!
//! 使用 `rusqlite` + bundled SQLite，避免依赖用户机器上的系统库。
//! 连接由 `Db` 持有并以 `Mutex` 串行化——桌面应用的写入量很小，
//! 简单可靠优先于并发吞吐。

pub mod memory;
pub mod models;
pub mod sessions;
pub mod tasks;
pub mod todos;

use std::path::Path;
use std::sync::Mutex;

use rusqlite::Connection;

use crate::error::AppResult;

pub struct Db {
    pub(crate) conn: Mutex<Connection>,
}

impl Db {
    pub fn open(path: &Path) -> AppResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::prepare(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// 内存库，仅测试用。
    #[cfg(test)]
    pub fn open_in_memory() -> AppResult<Self> {
        let conn = Connection::open_in_memory()?;
        Self::prepare(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn prepare(conn: &Connection) -> AppResult<()> {
        // WAL 让读写不互相阻塞；外键约束默认是关的，必须显式打开。
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        Self::migrate(conn)?;
        Ok(())
    }

    fn migrate(conn: &Connection) -> AppResult<()> {
        conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS sessions (
                id             TEXT PRIMARY KEY,
                title          TEXT NOT NULL DEFAULT '新对话',
                created_at     INTEGER NOT NULL,
                updated_at     INTEGER NOT NULL,
                workspace_root TEXT,
                model_id       TEXT,
                pinned         INTEGER NOT NULL DEFAULT 0,
                archived       INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_sessions_updated
                ON sessions(archived, pinned DESC, updated_at DESC);

            CREATE TABLE IF NOT EXISTS messages (
                id         TEXT PRIMARY KEY,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                role       TEXT NOT NULL,
                content    TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                meta       TEXT NOT NULL DEFAULT '{}'
            );
            CREATE INDEX IF NOT EXISTS idx_messages_session
                ON messages(session_id, created_at);

            CREATE TABLE IF NOT EXISTS memories (
                id              TEXT PRIMARY KEY,
                kind            TEXT NOT NULL,
                content         TEXT NOT NULL,
                importance      INTEGER NOT NULL DEFAULT 3,
                created_at      INTEGER NOT NULL,
                updated_at      INTEGER NOT NULL,
                last_used_at    INTEGER NOT NULL DEFAULT 0,
                use_count       INTEGER NOT NULL DEFAULT 0,
                source_session  TEXT,
                superseded_by   TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_memories_active
                ON memories(superseded_by, importance DESC);

            CREATE TABLE IF NOT EXISTS tasks (
                id                   TEXT PRIMARY KEY,
                name                 TEXT NOT NULL,
                prompt               TEXT NOT NULL,
                schedule_kind        TEXT NOT NULL DEFAULT 'manual',
                run_at               INTEGER,
                interval_secs        INTEGER,
                cron_expr            TEXT,
                session_id           TEXT,
                workspace_root       TEXT,
                background           INTEGER NOT NULL DEFAULT 0,
                enabled              INTEGER NOT NULL DEFAULT 1,
                status               TEXT NOT NULL DEFAULT 'idle',
                last_run_at          INTEGER,
                next_run_at          INTEGER,
                consecutive_failures INTEGER NOT NULL DEFAULT 0,
                run_count            INTEGER NOT NULL DEFAULT 0,
                created_at           INTEGER NOT NULL,
                updated_at           INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_tasks_due
                ON tasks(enabled, next_run_at);
            -- 任务归属到会话后要按会话列出来。
            CREATE INDEX IF NOT EXISTS idx_tasks_session
                ON tasks(session_id);

            -- 会话内的待办清单（对话过程中由助手拆解出的步骤）。
            --
            -- 与 tasks.session_id 的处理相反：待办脱离会话毫无意义，
            -- 因此用外键级联——删会话时一并清掉，不留孤儿行。
            CREATE TABLE IF NOT EXISTS todos (
                id         TEXT PRIMARY KEY,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                content    TEXT NOT NULL,
                status     TEXT NOT NULL DEFAULT 'pending',
                position   INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_todos_session
                ON todos(session_id, position);

            CREATE TABLE IF NOT EXISTS task_runs (
                id          TEXT PRIMARY KEY,
                task_id     TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
                session_id  TEXT,
                started_at  INTEGER NOT NULL,
                finished_at INTEGER,
                status      TEXT NOT NULL,
                output      TEXT NOT NULL DEFAULT '',
                error       TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_task_runs_task
                ON task_runs(task_id, started_at DESC);
            "#,
        )?;
        Ok(())
    }
}

/// 当前 Unix 毫秒时间戳。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 生成一个短随机 id。会话 / 消息 / 任务共用。
pub fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let millis = now_ms() as u64;
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;
    // 时间戳 + 进程内序号 + 进程 id，足够区分同一毫秒内的并发生成。
    format!("{:x}{:04x}{:04x}", millis, seq & 0xffff, pid & 0xffff)
}
