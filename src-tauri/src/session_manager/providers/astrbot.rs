//! AstrBot 会话解析器（浏览 + 受限删除）。
//!
//! AstrBot 把会话存放在 `<root>/data/data_v4.db`（标准 SQLite，WAL 模式）：
//! - 旧版（v4 早期，本机常见）：`conversations` 单表，`content` 是 JSON 数组，
//!   元素为 OpenAI 风格的 `{ role, content }` 消息。
//! - 新版（4.x master）：`conversations_v3` 元数据表 + `conversation_events`
//!   追加式事件表；`message.appended.payload.message` 存单条消息，
//!   `context.rebased.payload.messages` 存全量基线快照。
//!
//! root 解析：`ASTRBOT_ROOT/data`（环境变量优先）、桌面版 `~/.astrbot/data`、
//! 以及常见的源码目录 `~/AstrBot/data`。详见 `session_paths::astrbot_data_dirs`。
//!
//! 消息 content 部件：`text` / `think` / `image_url` / `audio_url`；
//! tool_calls 为 OpenAI 风格 `{ id, function: { name, arguments } }`。
//! 解析时剔除 `<system-reminder>` 注入片段。
//!
//! 浏览时只读打开数据库；删除仅限旧版单表 schema，新版事件表明确拒绝，见 `delete_session`。

use std::path::PathBuf;
use std::time::Duration;

use chrono::NaiveDateTime;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use crate::session_manager::cache;
use crate::session_manager::model::{ImageRef, ImageSource, SessionBlock, ToolStatus};
use crate::session_manager::{SessionMessage, SessionMeta};

use super::blocks::{assign_turn_ids, openai_tool_calls, thinking_block, tool_result_block};
use super::utils::{is_safe_session_id, parse_timestamp_to_ms, truncate_summary, TITLE_MAX_CHARS};

const PROVIDER_ID: &str = "astrbot";
const SOURCE_PREFIX: &str = "sqlite-astrbot:";
const MAX_CONTENT_BYTES: u64 = 16 * 1024 * 1024;
const DB_FILENAME: &str = "data_v4.db";

/// AstrBot 的 DATETIME 是 naive UTC（`2026-09-07 17:12:15.770239`），
/// 也可能带小数秒或已经是 RFC3339；逐种尝试。
fn ts(raw: Option<&str>) -> Option<i64> {
    let raw = raw?;
    if raw.trim().is_empty() {
        return None;
    }
    if let Some(ms) = parse_timestamp_to_ms(&Value::String(raw.to_string())) {
        return Some(ms);
    }
    NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S"))
        .ok()
        .map(|value| value.and_utc().timestamp_millis())
}

/// 探测实际存在的数据库：候选目录里第一个含 `data_v4.db` 的。
pub(crate) fn database_path() -> Option<PathBuf> {
    crate::session_paths::astrbot_data_dirs()
        .into_iter()
        .map(|dir| dir.join(DB_FILENAME))
        .find(|path| path.is_file())
}

fn source_reference(conversation_id: &str) -> String {
    format!("{SOURCE_PREFIX}{conversation_id}")
}

fn conversation_id_from_source(source: &str) -> Option<String> {
    let id = source.strip_prefix(SOURCE_PREFIX)?;
    (!id.is_empty() && is_safe_session_id(id)).then(|| id.to_string())
}

pub(crate) fn validate_sqlite_source_for_content(
    source: &str,
) -> Result<(PathBuf, String), String> {
    let id = conversation_id_from_source(source)
        .ok_or_else(|| format!("AstrBot 会话引用无效：{source}"))?;
    let db = database_path().ok_or_else(|| "AstrBot 数据库不存在".to_string())?;
    Ok((db, id))
}

/// 正文指纹依赖主库与其 WAL 边车。
pub fn transcript_sources(source: &str) -> Option<cache::TranscriptSources> {
    let (db, _) = validate_sqlite_source_for_content(source).ok()?;
    Some(cache::sqlite_transcript_sources(&db))
}

fn open_readonly() -> Result<Connection, String> {
    let path = database_path().ok_or_else(|| {
        format!(
            "AstrBot 数据库不存在（已查找 {}）",
            crate::session_paths::astrbot_data_dirs()
                .iter()
                .map(|dir| dir.join(DB_FILENAME).display().to_string())
                .collect::<Vec<_>>()
                .join("、")
        )
    })?;
    let connection = Connection::open_with_flags(
        &path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("无法打开 AstrBot 数据库：{error}"))?;
    connection
        .busy_timeout(Duration::from_secs(2))
        .map_err(|error| error.to_string())?;
    Ok(connection)
}

/// 判断数据库采用哪套会话 schema。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Schema {
    /// `conversations` 单表 + JSON content（v4 早期）
    Legacy,
    /// `conversations_v3` + `conversation_events`（当前 master）
    Events,
}

fn detect_schema(connection: &Connection) -> Result<Schema, String> {
    let has_table = |name: &str| -> Result<bool, String> {
        let mut statement = connection
            .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1")
            .map_err(|error| format!("AstrBot schema 查询失败：{error}"))?;
        statement
            .exists([name])
            .map_err(|error| format!("AstrBot schema 查询失败：{error}"))
    };
    if has_table("conversation_events")? && has_table("conversations_v3")? {
        Ok(Schema::Events)
    } else if has_table("conversations")? {
        Ok(Schema::Legacy)
    } else {
        Err("AstrBot 数据库缺少会话表（conversations / conversations_v3）".to_string())
    }
}

pub fn session_roots() -> Vec<PathBuf> {
    crate::session_paths::astrbot_data_dirs()
}

/// 去掉系统注入片段。AstrBot 用下划线 `<system_reminder>`，
/// 其他工具用连字符 `<system-reminder>`，两种都兼容。
fn strip_system_reminders(raw: &str) -> String {
    const TAGS: [(&str, &str); 2] = [
        ("<system_reminder>", "</system_reminder>"),
        ("<system-reminder>", "</system-reminder>"),
    ];
    let mut rest = raw;
    let mut out = String::new();
    loop {
        let mut found = None;
        for (open, close) in TAGS {
            if let Some(start) = rest.find(open) {
                if found.is_none_or(|(prev, _, _)| start < prev) {
                    found = Some((start, open, close));
                }
            }
        }
        let Some((start, open, close)) = found else {
            break;
        };
        out.push_str(&rest[..start]);
        let after = &rest[start + open.len()..];
        if let Some(end) = after.find(close) {
            rest = &after[end + close.len()..];
        } else {
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// 从消息 content 部件中提取纯文本用于标题推断。
fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => strip_system_reminders(text),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                let kind = part.get("type").and_then(Value::as_str).unwrap_or_default();
                if kind == "think" {
                    return None;
                }
                let text = part
                    .get("text")
                    .and_then(Value::as_str)
                    .or_else(|| part.get("plain").and_then(Value::as_str))
                    .unwrap_or_default();
                let cleaned = strip_system_reminders(text);
                (!cleaned.trim().is_empty()).then_some(cleaned)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// 从首条 user 消息推断标题。
fn infer_title(messages: &[Value]) -> Option<String> {
    messages
        .iter()
        .find(|message| message.get("role").and_then(Value::as_str) == Some("user"))
        .and_then(|message| message.get("content"))
        .map(content_text)
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .map(|text| truncate_summary(&text, TITLE_MAX_CHARS))
}

fn scan_legacy(connection: &Connection, sessions: &mut Vec<SessionMeta>) -> Result<(), String> {
    let mut statement = connection
        .prepare(
            "SELECT conversation_id, platform_id, title, created_at, updated_at, content \
             FROM conversations ORDER BY updated_at DESC",
        )
        .map_err(|error| format!("AstrBot conversations 查询失败：{error}"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })
        .map_err(|error| format!("AstrBot conversations 读取失败：{error}"))?;
    for row in rows {
        let (id, platform, title, created, updated, content) =
            row.map_err(|error| format!("AstrBot 会话行读取失败：{error}"))?;
        if !is_safe_session_id(&id) {
            super::utils::scan_warning(format!("AstrBot 会话 ID 不安全，已跳过：{id}"));
            continue;
        }
        let inferred = content
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|value| {
                value
                    .as_array()
                    .map(|items| infer_title(items))
                    .unwrap_or_default()
            });
        let title = title
            .filter(|text| !text.trim().is_empty())
            .or(inferred)
            .map(|text| truncate_summary(&text, TITLE_MAX_CHARS));
        sessions.push(SessionMeta {
            provider_id: PROVIDER_ID.to_string(),
            session_id: id.clone(),
            residual: false,
            parent_session_id: None,
            archived: false,
            cleanup_pending: false,
            sidebar_section: None,
            title,
            summary: None,
            project_name: (!platform.trim().is_empty()).then_some(platform),
            project_dir: None,
            created_at: ts(Some(&created)),
            last_active_at: ts(Some(&updated)).or_else(|| ts(Some(&created))),
            source_path: Some(source_reference(&id)),
        });
    }
    Ok(())
}

fn scan_events(connection: &Connection, sessions: &mut Vec<SessionMeta>) -> Result<(), String> {
    let mut statement = connection
        .prepare(
            "SELECT conversation_id, platform_id, umo, title, created_at, updated_at \
             FROM conversations_v3 ORDER BY updated_at DESC",
        )
        .map_err(|error| format!("AstrBot conversations_v3 查询失败：{error}"))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
            ))
        })
        .map_err(|error| format!("AstrBot conversations_v3 读取失败：{error}"))?;
    for row in rows {
        let (id, platform, umo, title, created, updated) =
            row.map_err(|error| format!("AstrBot 会话行读取失败：{error}"))?;
        if !is_safe_session_id(&id) {
            super::utils::scan_warning(format!("AstrBot 会话 ID 不安全，已跳过：{id}"));
            continue;
        }
        // umo 形如 `platform:MessageType:session_id`，末段可作为项目/用户标识的补充。
        let summary = umo
            .rsplit(':')
            .next()
            .filter(|tail| !tail.trim().is_empty())
            .map(|tail| truncate_summary(tail, TITLE_MAX_CHARS));
        sessions.push(SessionMeta {
            provider_id: PROVIDER_ID.to_string(),
            session_id: id.clone(),
            residual: false,
            parent_session_id: None,
            archived: false,
            cleanup_pending: false,
            sidebar_section: None,
            title: title
                .filter(|text| !text.trim().is_empty())
                .map(|text| truncate_summary(&text, TITLE_MAX_CHARS)),
            summary,
            project_name: (!platform.trim().is_empty()).then_some(platform),
            project_dir: None,
            created_at: ts(Some(&created)),
            last_active_at: ts(Some(&updated)).or_else(|| ts(Some(&created))),
            source_path: Some(source_reference(&id)),
        });
    }
    Ok(())
}

pub fn scan_sessions() -> Vec<SessionMeta> {
    let connection = match open_readonly() {
        Ok(connection) => connection,
        Err(error) => {
            super::utils::scan_warning(error);
            return Vec::new();
        }
    };
    let schema = match detect_schema(&connection) {
        Ok(schema) => schema,
        Err(error) => {
            super::utils::scan_warning(error);
            return Vec::new();
        }
    };
    let mut sessions = Vec::new();
    let result = match schema {
        Schema::Legacy => scan_legacy(&connection, &mut sessions),
        Schema::Events => scan_events(&connection, &mut sessions),
    };
    if let Err(error) = result {
        super::utils::scan_warning(error);
    }
    sessions
}

fn image_from_value(value: &Value) -> Option<SessionBlock> {
    let url = value
        .get("url")
        .and_then(Value::as_str)
        .or_else(|| value.as_str())
        .filter(|url| !url.is_empty())?;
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

/// 把一条 AstrBot 消息（OpenAI 风格）映射为统一块。
fn message_to_blocks(message: &Value) -> Vec<SessionBlock> {
    let mut blocks = Vec::new();
    match message.get("content") {
        Some(Value::String(text)) => {
            let cleaned = strip_system_reminders(text);
            if !cleaned.trim().is_empty() {
                blocks.push(SessionBlock::text(cleaned));
            }
        }
        Some(Value::Array(parts)) => {
            for part in parts {
                let kind = part.get("type").and_then(Value::as_str).unwrap_or_default();
                match kind {
                    "text" => {
                        if let Some(text) = part.get("text").and_then(Value::as_str) {
                            let cleaned = strip_system_reminders(text);
                            if !cleaned.trim().is_empty() {
                                blocks.push(SessionBlock::text(cleaned));
                            }
                        }
                    }
                    "think" => {
                        let text = part
                            .get("think")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if !text.trim().is_empty() {
                            blocks.push(thinking_block(text, None, None, || None));
                        }
                    }
                    "image_url" => {
                        if let Some(image) = image_from_value(part) {
                            blocks.push(image);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
    if let Some(calls) = message.get("tool_calls") {
        blocks.extend(openai_tool_calls(Some(calls), |_| None));
    }
    blocks
}

fn push_message(
    messages: &mut Vec<SessionMessage>,
    raw: &Value,
    timestamp: Option<i64>,
    id: Option<String>,
) {
    let mut blocks = message_to_blocks(raw);
    if blocks.is_empty() {
        // tool 角色的消息没有 content parts 时，仍以 ToolResult 呈现工具输出。
        if raw.get("role").and_then(Value::as_str) == Some("tool") {
            let call_id = raw
                .get("tool_call_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let output = raw.get("content").map(content_text).unwrap_or_default();
            if !output.trim().is_empty() {
                blocks.push(tool_result_block(
                    call_id,
                    ToolStatus::Success,
                    &output,
                    || None,
                ));
            }
        }
    }
    if blocks.is_empty() {
        return;
    }
    let role = raw
        .get("role")
        .and_then(Value::as_str)
        .filter(|role| matches!(*role, "user" | "assistant" | "system" | "tool"))
        .unwrap_or("assistant")
        .to_string();
    // tool_calls 既有工具调用也有同名结果：若本条仅含 tool_calls 而无文本，
    // 用 openai_tool_calls 已生成的 ToolCall 即可，不额外制造结果块。
    let mut message = SessionMessage::from_blocks(role.clone(), timestamp, blocks);
    message.id = id;
    message.injected = role == "system"
        || matches!(
            raw.get("source").and_then(Value::as_str),
            Some("injection" | "cross-conversation-notice" | "team-message")
        );
    messages.push(message);
}

fn load_messages_legacy(connection: &Connection, id: &str) -> Result<Vec<SessionMessage>, String> {
    let mut statement = connection
        .prepare("SELECT content, created_at FROM conversations WHERE conversation_id = ?1")
        .map_err(|error| format!("AstrBot 会话查询失败：{error}"))?;
    let content: Option<String> = statement
        .query_row([id], |row| row.get(0))
        .map_err(|error| format!("AstrBot 会话读取失败：{error}"))?;
    let created: Option<String> = statement.query_row([id], |row| row.get(1)).ok();
    let Some(raw) = content else {
        return Ok(Vec::new());
    };
    if raw.len() as u64 > MAX_CONTENT_BYTES {
        return Err("AstrBot 会话正文过大，已跳过".to_string());
    }
    let values: Vec<Value> =
        serde_json::from_str(&raw).map_err(|error| format!("AstrBot 会话正文解析失败：{error}"))?;
    let base = created
        .as_deref()
        .and_then(|raw| ts(Some(raw)))
        .unwrap_or(0);
    let mut messages = Vec::new();
    for (index, value) in values.iter().enumerate() {
        push_message(
            &mut messages,
            value,
            (base != 0).then_some(base + index as i64),
            Some(format!("{id}-{index}")),
        );
    }
    assign_turn_ids(&mut messages);
    Ok(messages)
}

/// 当前 master 的事件重放：取最近一次 `context.rebased` 基线 + 后续 `message.appended`。
fn load_messages_events(connection: &Connection, id: &str) -> Result<Vec<SessionMessage>, String> {
    let mut statement = connection
        .prepare(
            "SELECT e.type, e.payload, e.created_at, e.event_id \
             FROM conversation_events e \
             JOIN conversations_v3 c ON c.id = e.conversation_ref \
             WHERE c.conversation_id = ?1 ORDER BY e.seq ASC",
        )
        .map_err(|error| format!("AstrBot 事件查询失败：{error}"))?;
    let rows = statement
        .query_map([id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|error| format!("AstrBot 事件读取失败：{error}"))?;

    // 每项：(消息 JSON, 时间戳, 事件 id)
    let mut entries: Vec<(Value, Option<i64>, String)> = Vec::new();
    for row in rows {
        let (kind, payload, created, event_id) =
            row.map_err(|error| format!("AstrBot 事件行读取失败：{error}"))?;
        let Some(payload) = payload else { continue };
        if payload.len() as u64 > MAX_CONTENT_BYTES {
            continue;
        }
        let payload: Value = match serde_json::from_str(&payload) {
            Ok(value) => value,
            Err(_) => continue,
        };
        let timestamp = ts(Some(&created));
        match kind.as_str() {
            "context.rebased" => {
                // 基线是全量替换；payload 为 null/无 messages 表示上下文已被回收。
                entries.clear();
                if let Some(items) = payload.get("messages").and_then(Value::as_array) {
                    for item in items {
                        let message = item.get("message").unwrap_or(item);
                        let msg_id = item
                            .get("id")
                            .and_then(Value::as_str)
                            .or_else(|| message.get("id").and_then(Value::as_str))
                            .unwrap_or(&event_id)
                            .to_string();
                        entries.push((message.clone(), timestamp, msg_id));
                    }
                }
            }
            "message.appended" => {
                if let Some(message) = payload.get("message") {
                    entries.push((message.clone(), timestamp, event_id.clone()));
                }
            }
            _ => {}
        }
    }

    let mut messages = Vec::new();
    for (value, timestamp, event_id) in entries {
        push_message(&mut messages, &value, timestamp, Some(event_id));
    }
    assign_turn_ids(&mut messages);
    Ok(messages)
}

pub fn load_messages(source: &str) -> Result<Vec<SessionMessage>, String> {
    let (db, id) = validate_sqlite_source_for_content(source)?;
    let connection = Connection::open_with_flags(
        &db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("无法打开 AstrBot 数据库：{error}"))?;
    connection
        .busy_timeout(Duration::from_secs(2))
        .map_err(|error| error.to_string())?;
    match detect_schema(&connection)? {
        Schema::Legacy => load_messages_legacy(&connection, &id),
        Schema::Events => load_messages_events(&connection, &id),
    }
}

/// 删除 AstrBot 会话。
///
/// 安全边界：
/// - 只支持旧版单表 schema（`conversations`）。新版追加式事件表
///   （`conversations_v3` + `conversation_events`）删除语义未定义，**显式拒绝**，
///   避免在事件链里留下不一致状态；
/// - 会话引用必须是 `sqlite-astrbot:<id>` 且 id 合法；
/// - 数据库路径必须落在 AstrBot data root 内（checked_storage_child 校验符号链接）；
/// - 事务用 Immediate 锁定，删前确认目标存在。
pub fn delete_session(source: &str, session_id: &str) -> Result<bool, String> {
    let (db_path, id) = validate_sqlite_source_for_content(source)?;
    if id != session_id {
        return Err("AstrBot 会话 ID 与源引用不匹配".to_string());
    }
    let roots = crate::session_paths::astrbot_data_dirs();
    let checked_db = roots
        .iter()
        .find_map(|root| super::utils::checked_storage_child(root, &db_path).ok())
        .ok_or_else(|| {
            format!(
                "AstrBot 数据库路径不在允许的 data root 内：{}",
                db_path.display()
            )
        })?;

    let mut connection = Connection::open(&checked_db)
        .map_err(|error| format!("打开 AstrBot 数据库失败：{error}"))?;
    connection
        .busy_timeout(Duration::from_secs(3))
        .map_err(|error| format!("配置 AstrBot 超时失败：{error}"))?;

    match detect_schema(&connection)? {
        Schema::Events => Err(
            "当前 AstrBot 使用追加式事件表（conversations_v3 + conversation_events），删除语义未定义；请在 AstrBot 工具内清理该会话"
                .to_string(),
        ),
        Schema::Legacy => {
            let transaction = connection
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|error| format!("启动 AstrBot 删除事务失败：{error}"))?;
            let changed = transaction
                .execute(
                    "DELETE FROM conversations WHERE conversation_id = ?1",
                    [&id],
                )
                .map_err(|error| format!("删除 AstrBot 会话失败：{error}"))?;
            transaction
                .commit()
                .map_err(|error| format!("提交 AstrBot 删除失败：{error}"))?;
            Ok(changed > 0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    static ASTRBOT_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn setup_root(temp: &std::path::Path) -> PathBuf {
        let root = temp.join("astrbot");
        std::fs::create_dir_all(root.join("data")).expect("create data dir");
        root
    }

    #[test]
    #[allow(deprecated)]
    fn delete_session_removes_legacy_conversation() {
        let _guard = ASTRBOT_ENV_LOCK.lock().expect("lock");
        let temp = tempdir().expect("tempdir");
        let root = setup_root(temp.path());
        let original = std::env::var_os("ASTRBOT_ROOT");
        std::env::set_var("ASTRBOT_ROOT", &root);

        let db_path = root.join("data").join(DB_FILENAME);
        let connection = Connection::open(&db_path).expect("open db");
        connection
            .execute_batch(
                "CREATE TABLE conversations (conversation_id TEXT UNIQUE NOT NULL, \
                 platform_id TEXT NOT NULL, user_id TEXT NOT NULL, content JSON, \
                 title TEXT, created_at DATETIME NOT NULL, updated_at DATETIME NOT NULL, \
                 token_usage INTEGER NOT NULL, PRIMARY KEY (conversation_id)); \
                 CREATE TABLE conversation_events (id TEXT); \
                 CREATE TABLE conversations_v3 (id TEXT);",
            )
            .expect("create schema");
        connection
            .execute(
                "INSERT INTO conversations (conversation_id, platform_id, user_id, created_at, updated_at, token_usage) \
                 VALUES ('conv-1', 'p', 'u', '2026-01-01', '2026-01-01', 0)",
                [],
            )
            .expect("insert conversation");
        drop(connection);

        // 事件表 schema 必须被明确拒绝，即使目标会话在旧表里存在。
        let rejected = delete_session("sqlite-astrbot:conv-1", "conv-1");
        assert!(rejected.is_err(), "事件表 schema 必须拒绝删除");
        let check = Connection::open(&db_path).expect("reopen");
        let count: i64 = check
            .query_row("SELECT COUNT(*) FROM conversations", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1, "被拒绝时不能删数据");
        drop(check);

        match original {
            Some(value) => std::env::set_var("ASTRBOT_ROOT", value),
            None => std::env::remove_var("ASTRBOT_ROOT"),
        }
    }

    #[test]
    #[allow(deprecated)]
    fn delete_session_legacy_succeeds() {
        let _guard = ASTRBOT_ENV_LOCK.lock().expect("lock");
        let temp = tempdir().expect("tempdir");
        let root = setup_root(temp.path());
        let original = std::env::var_os("ASTRBOT_ROOT");
        std::env::set_var("ASTRBOT_ROOT", &root);

        let db_path = root.join("data").join(DB_FILENAME);
        let connection = Connection::open(&db_path).expect("open db");
        connection
            .execute_batch(
                "CREATE TABLE conversations (conversation_id TEXT UNIQUE NOT NULL, \
                 platform_id TEXT NOT NULL, user_id TEXT NOT NULL, content JSON, \
                 title TEXT, created_at DATETIME NOT NULL, updated_at DATETIME NOT NULL, \
                 token_usage INTEGER NOT NULL, PRIMARY KEY (conversation_id));",
            )
            .expect("create schema");
        connection
            .execute(
                "INSERT INTO conversations (conversation_id, platform_id, user_id, created_at, updated_at, token_usage) \
                 VALUES ('conv-2', 'p', 'u', '2026-01-01', '2026-01-01', 0)",
                [],
            )
            .expect("insert conversation");
        drop(connection);

        let deleted = delete_session("sqlite-astrbot:conv-2", "conv-2").expect("delete");
        assert!(deleted);
        let check = Connection::open(&db_path).expect("reopen");
        let count: i64 = check
            .query_row("SELECT COUNT(*) FROM conversations", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);

        match original {
            Some(value) => std::env::set_var("ASTRBOT_ROOT", value),
            None => std::env::remove_var("ASTRBOT_ROOT"),
        }
    }

    #[test]
    fn source_reference_roundtrip() {
        let source = source_reference("b49e5eea-3585-4e94-a598-4c116df75b9b");
        assert_eq!(
            conversation_id_from_source(&source).as_deref(),
            Some("b49e5eea-3585-4e94-a598-4c116df75b9b")
        );
        assert!(conversation_id_from_source("sqlite-weworker:abc").is_none());
    }

    #[test]
    fn parses_naive_utc_timestamp() {
        assert_eq!(
            ts(Some("2026-09-07 17:12:15.770239")),
            Some(1_788_801_135_770)
        );
        assert!(ts(Some("2026-09-07T17:12:15.770239+08:00")).is_some());
    }

    #[test]
    fn maps_message_parts() {
        let message = json!({
            "role": "assistant",
            "content": [
                { "type": "think", "think": "reasoning" },
                { "type": "text", "text": "hello" },
                { "type": "text", "text": "<system-reminder>injected</system-reminder>" }
            ],
            "tool_calls": [
                { "id": "call_1", "function": { "name": "web_search", "arguments": "{}" } }
            ]
        });
        let blocks = message_to_blocks(&message);
        assert!(blocks
            .iter()
            .any(|block| matches!(block, SessionBlock::Thinking { .. })));
        assert!(blocks
            .iter()
            .any(|block| matches!(block, SessionBlock::ToolCall { .. })));
        assert!(blocks.iter().any(|block| match block {
            SessionBlock::Text { text, .. } => text == "hello",
            _ => false,
        }));
        assert!(!blocks.iter().any(|block| match block {
            SessionBlock::Text { text, .. } => text.contains("injected"),
            _ => false,
        }));
    }

    #[test]
    fn infer_title_from_first_user() {
        let messages = vec![
            json!({
                "role": "user",
                "content": [
                    { "type": "text", "text": "<system_reminder>Current datetime: 2026-09-08</system_reminder>" },
                    { "type": "text", "text": "飞书消息突然不回复了" }
                ]
            }),
            json!({ "role": "assistant", "content": "我在" }),
        ];
        assert_eq!(
            infer_title(&messages).as_deref(),
            Some("飞书消息突然不回复了")
        );
    }
}
