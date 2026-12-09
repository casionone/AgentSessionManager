//! WeWorker 会话解析器（浏览 + 显式删除）。
//!
//! WeWorker 把会话存放在 `~/.weworker/works.db`（标准 SQLite）：
//! - `works(id, title, project_id, workspace_directory, created_at, updated_at)`
//! - `projects(id, name, folder_path, ...)`
//! - `messages(id, work_id, role, content, created_at)`，`content` 是 JSON 数组，
//!   元素类型为 `text` / `file_attachment` / `image_url` / `tool_use` / `timing` / `error`。
//!
//! 归档状态在 `~/.weworker/archived-works.json` 的 `ids` 数组。
//!
//! 浏览时只读打开数据库；删除仅限显式调用 `delete_session`，事务内删 works/messages。

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use crate::session_manager::cache;
use crate::session_manager::model::{
    EventKind, ImageRef, ImageSource, MessageMeta, SessionBlock, StepPhase, ToolStatus,
};
use crate::session_manager::{SessionMessage, SessionMeta};

use super::blocks::{
    assign_turn_ids, openai_tool_calls, parse_arguments, tool_call_block, tool_result_block,
    ToolSource,
};
use super::utils::{is_safe_session_id, parse_timestamp_to_ms, truncate_summary, TITLE_MAX_CHARS};

const PROVIDER_ID: &str = "weworker";

fn ts(value: &str) -> Option<i64> {
    parse_timestamp_to_ms(&Value::String(value.to_string()))
}
const SOURCE_PREFIX: &str = "sqlite-weworker:";
const MAX_CONTENT_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) fn database_path() -> PathBuf {
    crate::session_paths::weworker_home().join("works.db")
}

fn archive_path() -> PathBuf {
    crate::session_paths::weworker_home().join("archived-works.json")
}

fn source_reference(work_id: &str) -> String {
    format!("{SOURCE_PREFIX}{work_id}")
}

fn work_id_from_source(source: &str) -> Option<String> {
    let id = source.strip_prefix(SOURCE_PREFIX)?;
    (!id.is_empty() && is_safe_session_id(id)).then(|| id.to_string())
}

pub(crate) fn validate_sqlite_source_for_content(
    source: &str,
) -> Result<(PathBuf, String), String> {
    let work_id =
        work_id_from_source(source).ok_or_else(|| format!("WeWorker 会话引用无效：{source}"))?;
    Ok((database_path(), work_id))
}

/// 正文指纹依赖主库与其 WAL 边车。
pub fn transcript_sources(source: &str) -> Option<cache::TranscriptSources> {
    let (db, _) = validate_sqlite_source_for_content(source).ok()?;
    Some(cache::sqlite_transcript_sources(&db))
}

fn read_archived_ids() -> HashSet<String> {
    let path = archive_path();
    let Ok(bytes) = std::fs::read(&path) else {
        return HashSet::new();
    };
    if bytes.len() as u64 > MAX_CONTENT_BYTES {
        return HashSet::new();
    }
    let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
        return HashSet::new();
    };
    value
        .get("ids")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// 打开只读连接的失败原因。区分「未安装 WeWorker」与真实读取故障：
/// 前者是预期内的缺失，扫描期静默跳过（不产生"扫描未完整完成"提示）；
/// 后者（权限、损坏等）仍照常上报，避免掩盖真正的问题。
enum OpenError {
    Missing,
    Other(String),
}

fn open_readonly() -> Result<Connection, OpenError> {
    let path = database_path();
    if !path.is_file() {
        return Err(OpenError::Missing);
    }
    let connection = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| OpenError::Other(format!("无法打开 WeWorker 数据库：{error}")))?;
    connection
        .busy_timeout(Duration::from_secs(2))
        .map_err(|error| OpenError::Other(error.to_string()))?;
    Ok(connection)
}

pub fn session_roots() -> Vec<PathBuf> {
    vec![crate::session_paths::weworker_home()]
}

pub fn scan_sessions() -> Vec<SessionMeta> {
    let connection = match open_readonly() {
        Ok(connection) => connection,
        // 未安装 WeWorker 属预期情况：静默跳过，不打扰用户。
        Err(OpenError::Missing) => return Vec::new(),
        Err(OpenError::Other(error)) => {
            super::utils::scan_warning(error);
            return Vec::new();
        }
    };
    let archived = read_archived_ids();
    let mut statement = match connection.prepare(
        "SELECT w.id, w.title, w.workspace_directory, w.created_at, w.updated_at, \
                COALESCE(p.name, '') \
         FROM works w LEFT JOIN projects p ON w.project_id = p.id \
         ORDER BY COALESCE(w.updated_at, w.created_at) DESC",
    ) {
        Ok(statement) => statement,
        Err(error) => {
            super::utils::scan_warning(format!("WeWorker works 表查询失败：{error}"));
            return Vec::new();
        }
    };
    let rows = match statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
        ))
    }) {
        Ok(rows) => rows,
        Err(error) => {
            super::utils::scan_warning(format!("WeWorker works 表读取失败：{error}"));
            return Vec::new();
        }
    };

    let mut sessions = Vec::new();
    for row in rows {
        let (id, title, workspace, created, updated, project_name) = match row {
            Ok(row) => row,
            Err(error) => {
                super::utils::scan_warning(format!("WeWorker 会话行读取失败：{error}"));
                continue;
            }
        };
        if !is_safe_session_id(&id) {
            super::utils::scan_warning(format!("WeWorker 会话 ID 不安全，已跳过：{id}"));
            continue;
        }
        let project_dir = (!workspace.trim().is_empty()).then_some(workspace);
        sessions.push(SessionMeta {
            provider_id: PROVIDER_ID.to_string(),
            session_id: id.clone(),
            residual: false,
            parent_session_id: None,
            archived: archived.contains(&id),
            cleanup_pending: false,
            sidebar_section: None,
            title: (!title.trim().is_empty()).then(|| truncate_summary(&title, TITLE_MAX_CHARS)),
            summary: None,
            project_name: (!project_name.trim().is_empty()).then_some(project_name),
            project_dir,
            created_at: ts(&created),
            last_active_at: ts(&updated),
            source_path: Some(source_reference(&id)),
        });
    }
    sessions
}

fn image_from_value(value: &Value) -> Option<SessionBlock> {
    let url = value
        .get("image_url")
        .and_then(|v| v.get("url").and_then(Value::as_str).or_else(|| v.as_str()))
        .or_else(|| value.as_str())
        .or_else(|| value.get("url").and_then(Value::as_str))?;
    if url.is_empty() {
        return None;
    }
    Some(SessionBlock::Image {
        image: ImageRef {
            source: ImageSource::LocalFile {
                path: url.to_string(),
            },
            media_type: "image/unknown".to_string(),
            size: 0,
            alt: None,
        },
    })
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn content_to_blocks(content: &Value) -> Vec<SessionBlock> {
    let Some(parts) = content.as_array() else {
        let text = text_of(content);
        return if text.trim().is_empty() {
            Vec::new()
        } else {
            vec![SessionBlock::text(text)]
        };
    };

    let mut blocks = Vec::new();
    for part in parts {
        let kind = part.get("type").and_then(Value::as_str).unwrap_or_default();
        match kind {
            "text" => {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    if !text.trim().is_empty() {
                        blocks.push(SessionBlock::text(text.to_string()));
                    }
                }
            }
            "tool_use" => {
                let id = part
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let name = part
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let input = part
                    .get("args")
                    .or_else(|| part.get("input"))
                    .map(parse_arguments)
                    .unwrap_or(Value::Null);
                blocks.push(tool_call_block(
                    ToolSource::WeWorker,
                    &id,
                    name,
                    &input,
                    || None,
                ));
                let status = match part.get("status").and_then(Value::as_str) {
                    Some("error") => ToolStatus::Error,
                    Some("success") => ToolStatus::Success,
                    Some("pending" | "running") => ToolStatus::Pending,
                    _ => ToolStatus::Unknown,
                };
                let result = part
                    .get("result")
                    .and_then(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .or_else(|| Some(v.to_string()))
                    })
                    .unwrap_or_default();
                let mut result_block = tool_result_block(&id, status, &result, || None);
                if let SessionBlock::ToolResult {
                    duration_ms: ref mut slot,
                    ..
                } = result_block
                {
                    *slot = part
                        .get("execMs")
                        .or_else(|| part.get("thinkMs"))
                        .and_then(Value::as_u64);
                }
                blocks.push(result_block);
                if let Some(image) = part.get("image").and_then(image_from_value) {
                    blocks.push(image);
                }
            }
            "image_url" => {
                if let Some(image) = image_from_value(part) {
                    blocks.push(image);
                }
            }
            "error" => {
                let text = text_of(part);
                blocks.push(SessionBlock::event(
                    EventKind::Error,
                    (!text.trim().is_empty()).then_some(text),
                    None,
                ));
            }
            "timing" if part.get("totalMs").and_then(Value::as_u64).is_some() => {
                blocks.push(SessionBlock::Step {
                    phase: StepPhase::Finish,
                    tokens: None,
                    cost_usd: None,
                    reason: None,
                });
            }
            "file_attachment" => {
                let name = part
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("attachment");
                blocks.push(SessionBlock::text(format!("[附件: {name}]")));
            }
            _ => {}
        }
    }
    if blocks.is_empty() {
        if let Some(calls) = content.get("tool_calls") {
            blocks.extend(openai_tool_calls(Some(calls), |_| None));
        }
    }
    blocks
}

pub fn load_messages(source: &str) -> Result<Vec<SessionMessage>, String> {
    let (db, work_id) = validate_sqlite_source_for_content(source)?;
    let connection = Connection::open_with_flags(
        &db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("无法打开 WeWorker 数据库：{error}"))?;
    connection
        .busy_timeout(Duration::from_secs(2))
        .map_err(|error| error.to_string())?;

    let mut statement = connection
        .prepare(
            "SELECT id, role, content, created_at FROM messages \
             WHERE work_id = ?1 ORDER BY created_at ASC, rowid ASC",
        )
        .map_err(|error| format!("WeWorker 消息查询失败：{error}"))?;
    let rows = statement
        .query_map([&work_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|error| format!("WeWorker 消息读取失败：{error}"))?;

    let mut messages = Vec::new();
    for row in rows {
        let (id, role, raw_content, created) =
            row.map_err(|error| format!("WeWorker 消息行读取失败：{error}"))?;
        if raw_content.len() as u64 > MAX_CONTENT_BYTES {
            continue;
        }
        let content: Value = match serde_json::from_str(&raw_content) {
            Ok(value) => value,
            Err(_) => Value::String(raw_content),
        };
        let blocks = content_to_blocks(&content);
        if blocks.is_empty() {
            continue;
        }
        let role = if matches!(role.as_str(), "user" | "assistant" | "system" | "tool") {
            role
        } else {
            "assistant".to_string()
        };
        let mut message = SessionMessage::from_blocks(role, ts(&created), blocks);
        message.id = Some(id);
        if message.role == "assistant" {
            message.meta = MessageMeta {
                duration_ms: content
                    .as_array()
                    .and_then(|parts| {
                        parts
                            .iter()
                            .find(|part| part.get("type").and_then(Value::as_str) == Some("timing"))
                    })
                    .and_then(|part| part.get("totalMs").and_then(Value::as_u64)),
                ..MessageMeta::default()
            }
            .into_option();
        }
        messages.push(message);
    }
    assign_turn_ids(&mut messages);
    Ok(messages)
}

/// 删除 WeWorker 会话：在一个 Immediate 事务里删除 `messages` 与 `works` 记录，
/// 并从归档清单移除该 work id。
///
/// 安全边界：会话引用必须是 `sqlite-weworker:<id>` 且 id 合法；数据库路径必须
/// 落在 WeWorker home 内；sql 参数化绑定，无字符串拼接。
pub fn delete_session(source: &str, session_id: &str) -> Result<bool, String> {
    let (db_path, work_id) = validate_sqlite_source_for_content(source)?;
    if work_id != session_id {
        return Err("WeWorker 会话 ID 与源引用不匹配".to_string());
    }
    let home = crate::session_paths::weworker_home();
    let checked_db = super::utils::checked_storage_child(&home, &db_path)?;

    let mut connection = Connection::open(&checked_db)
        .map_err(|error| format!("打开 WeWorker 数据库失败：{error}"))?;
    connection
        .busy_timeout(Duration::from_secs(3))
        .map_err(|error| format!("配置 WeWorker 超时失败：{error}"))?;
    connection
        .pragma_update(None, "foreign_keys", "ON")
        .map_err(|error| format!("启用 WeWorker 外键失败：{error}"))?;

    let transaction = connection
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|error| format!("启动 WeWorker 删除事务失败：{error}"))?;

    // 先删子表，兼容未开启外键级联的旧库。
    let deleted_messages = transaction
        .execute("DELETE FROM messages WHERE work_id = ?1", [&work_id])
        .map_err(|error| format!("删除 WeWorker messages 失败：{error}"))?;
    let deleted_works = transaction
        .execute("DELETE FROM works WHERE id = ?1", [&work_id])
        .map_err(|error| format!("删除 WeWorker works 失败：{error}"))?;
    transaction
        .commit()
        .map_err(|error| format!("提交 WeWorker 删除失败：{error}"))?;

    let removed = deleted_works > 0 || deleted_messages > 0;
    if removed {
        remove_from_archive(&work_id)?;
    }
    Ok(removed)
}

fn remove_from_archive(work_id: &str) -> Result<(), String> {
    let path = archive_path();
    let Ok(bytes) = std::fs::read(&path) else {
        return Ok(());
    };
    let Ok(mut value) = serde_json::from_slice::<Value>(&bytes) else {
        return Err("WeWorker 归档清单损坏，拒绝继续".to_string());
    };
    let changed = if let Some(ids) = value.get_mut("ids").and_then(Value::as_array_mut) {
        let before = ids.len();
        ids.retain(|id| id.as_str() != Some(work_id));
        ids.len() != before
    } else {
        false
    };
    if changed {
        let mut json = serde_json::to_string_pretty(&value)
            .map_err(|error| format!("序列化 WeWorker 归档清单失败：{error}"))?;
        json.push('\n');
        std::fs::write(&path, json)
            .map_err(|error| format!("写入 WeWorker 归档清单失败：{error}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    static WEWORKER_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn create_schema(connection: &Connection) {
        connection
            .execute_batch(
                "CREATE TABLE works (id TEXT PRIMARY KEY, title TEXT, project_id TEXT, \
                 workspace_directory TEXT, created_at TEXT, updated_at TEXT); \
                 CREATE TABLE messages (id TEXT PRIMARY KEY, work_id TEXT, role TEXT, \
                 content TEXT, created_at TEXT);",
            )
            .expect("create schema");
    }

    #[test]
    #[allow(deprecated)]
    fn delete_session_removes_work_and_messages() {
        let _guard = WEWORKER_ENV_LOCK.lock().expect("lock");
        let temp = tempdir().expect("tempdir");
        let original = std::env::var_os("WEWORKER_HOME");
        std::env::set_var("WEWORKER_HOME", temp.path());

        let db_path = database_path();
        let connection = Connection::open(&db_path).expect("open db");
        create_schema(&connection);
        connection
            .execute(
                "INSERT INTO works (id, title) VALUES ('work-1', 't')",
                [],
            )
            .expect("insert work");
        connection
            .execute(
                "INSERT INTO messages (id, work_id, role, content) VALUES ('m1', 'work-1', 'user', '[]')",
                [],
            )
            .expect("insert message");
        drop(connection);

        let deleted = delete_session("sqlite-weworker:work-1", "work-1").expect("delete");
        assert!(deleted);
        let check = Connection::open(&db_path).expect("reopen db");
        let works: i64 = check
            .query_row("SELECT COUNT(*) FROM works", [], |row| row.get(0))
            .unwrap();
        let messages: i64 = check
            .query_row("SELECT COUNT(*) FROM messages", [], |row| row.get(0))
            .unwrap();
        assert_eq!(works, 0);
        assert_eq!(messages, 0);

        match original {
            Some(value) => std::env::set_var("WEWORKER_HOME", value),
            None => std::env::remove_var("WEWORKER_HOME"),
        }
    }

    #[test]
    #[allow(deprecated)]
    fn delete_session_rejects_mismatched_id() {
        let _guard = WEWORKER_ENV_LOCK.lock().expect("lock");
        let temp = tempdir().expect("tempdir");
        let original = std::env::var_os("WEWORKER_HOME");
        std::env::set_var("WEWORKER_HOME", temp.path());

        let db_path = database_path();
        let connection = Connection::open(&db_path).expect("open db");
        create_schema(&connection);
        drop(connection);

        let result = delete_session("sqlite-weworker:work-1", "work-2");
        assert!(result.is_err(), "ID 不匹配必须拒绝");

        match original {
            Some(value) => std::env::set_var("WEWORKER_HOME", value),
            None => std::env::remove_var("WEWORKER_HOME"),
        }
    }

    #[test]
    fn source_reference_roundtrip() {
        let source = source_reference("work-123");
        assert_eq!(work_id_from_source(&source).as_deref(), Some("work-123"));
        assert!(work_id_from_source("sqlite-zcode:work-123").is_none());
    }

    #[test]
    fn missing_database_is_silent_not_a_warning() {
        // 未安装 WeWorker 时，扫描必须静默：既不报错也不产生 warning。
        // 若本机恰好装了 WeWorker（有库），此项只验证 open_readonly 能成功。
        if !database_path().is_file() {
            assert!(matches!(open_readonly(), Err(OpenError::Missing)));
            let (sessions, warnings) =
                crate::session_manager::providers::utils::scan_with_diagnostics(
                    "weworker",
                    super::scan_sessions,
                );
            assert!(sessions.is_empty());
            assert!(
                warnings.is_empty(),
                "数据库缺失不应产生扫描警告：{warnings:?}"
            );
        } else {
            assert!(open_readonly().is_ok());
        }
    }

    #[test]
    fn maps_content_blocks() {
        let blocks = content_to_blocks(&json!([
            { "type": "text", "text": "hello" },
            {
                "type": "tool_use",
                "id": "call_1",
                "name": "webcli_call",
                "args": { "tool": "github.com.trending" },
                "result": "ok",
                "status": "success"
            },
            { "type": "error", "text": "failed" }
        ]));
        assert!(matches!(blocks.first(), Some(SessionBlock::Text { .. })));
        assert!(blocks
            .iter()
            .any(|block| matches!(block, SessionBlock::ToolCall { .. })));
        assert!(blocks
            .iter()
            .any(|block| matches!(block, SessionBlock::ToolResult { .. })));
        assert!(blocks
            .iter()
            .any(|block| matches!(block, SessionBlock::Event { .. })));
    }
}
