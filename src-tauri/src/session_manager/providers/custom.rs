//! 通用第三方 Agent 会话解析器。
//!
//! 读取由「探索」功能生成的 [`CustomSource`] descriptor，按其中的布局与字段映射
//! 解析会话。支持三类布局：
//! - `JsonFiles`：目录内多个 JSON 会话文件，每个含消息数组；
//! - `JsonlFiles`：目录内多个 JSONL 文件，每行一条消息；
//! - `Sqlite`：会话表 + 消息表，按外键关联。
//!
//! 默认只读，不修改任何原始数据；只有 descriptor 显式标记 `writable = true`
//! 时，才允许删除该来源的单个会话。删除仍需通过管理器统一的 journal、
//! 根目录白名单与符号链接校验。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use rusqlite::{Connection, OpenFlags, OptionalExtension};
use serde_json::Value;

use crate::session_manager::descriptor::{
    CustomSource, CustomSourceConfig, FieldMap, SourceLayout,
};
use crate::session_manager::model::SessionBlock;
use crate::session_manager::{SessionMessage, SessionMeta};

use super::blocks::assign_turn_ids;
use super::utils::{
    checked_storage_child, collect_files_where_checked, is_reparse_or_symlink, is_safe_session_id,
    parse_timestamp_to_ms, quote_sqlite_identifier, remove_path_if_exists, sqlite_table_has_column,
    truncate_summary, TITLE_MAX_CHARS,
};

const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SESSIONS: usize = 500;

/// 内置 provider 的 id 不能被自定义源占用，否则扫描结果会同时混入两套解析逻辑。
const BUILTIN_PROVIDER_IDS: &[&str] = &[
    "codex",
    "claude",
    "gemini",
    "copilot",
    "opencode",
    "grokbuild",
    "halo",
    "weworker",
    "astrbot",
    "pi",
    "zcode",
    "deepseek",
    "workbuddy",
    "codebuddy",
    "kimi",
    "openclaw",
];

pub fn is_builtin_provider(id: &str) -> bool {
    BUILTIN_PROVIDER_IDS.contains(&id)
}

/// 保存前的 descriptor 校验：拒绝内置 id 冲突、相对路径与符号链接根。
pub fn validate_descriptor(source: &CustomSource) -> Result<(), String> {
    if !super::utils::is_safe_session_id(&source.id) {
        return Err("自定义 Agent 标识只能包含字母、数字、连字符与下划线".to_string());
    }
    if is_builtin_provider(&source.id) {
        return Err(format!("标识 `{}` 已被内置 Agent 占用", source.id));
    }
    if source.name.trim().is_empty() {
        return Err("显示名称不能为空".to_string());
    }
    let root = source.root_path();
    if !root.is_absolute() {
        return Err("会话数据根路径必须是绝对路径".to_string());
    }
    let meta =
        std::fs::symlink_metadata(&root).map_err(|e| format!("无法访问会话数据根路径：{e}"))?;
    if meta.file_type().is_symlink() {
        return Err("会话数据根路径不能是符号链接".to_string());
    }
    if !meta.is_dir() {
        return Err("会话数据根路径必须是目录".to_string());
    }
    if source.confidence > 100 {
        return Err("探测置信度必须在 0-100 之间".to_string());
    }
    if source.writable && source.layout == SourceLayout::Sqlite {
        let map = source
            .sqlite
            .as_ref()
            .ok_or_else(|| "可写 SQLite 来源缺少会话表 / 消息表映射，无法安全删除".to_string())?;
        let missing = map.conversation_table.is_none()
            || map.conversation_id_column.is_none()
            || map.message_table.is_none()
            || map.message_ref_column.is_none();
        if missing {
            return Err(
                "可写 SQLite 来源必须完整配置会话表、会话 ID 列、消息表与消息外键列".to_string(),
            );
        }
    }
    Ok(())
}

/// 在配置中新增或替换一个源，返回更新后的完整配置。
pub fn upsert_source(source: CustomSource) -> Result<CustomSourceConfig, String> {
    validate_descriptor(&source)?;
    let mut config = load_config()?;
    if let Some(existing) = config.sources.iter_mut().find(|s| s.id == source.id) {
        *existing = source;
    } else {
        config.sources.push(source);
    }
    save_config(&config)?;
    Ok(config)
}

/// 移除一个源，返回更新后的完整配置。
pub fn remove_source(id: &str) -> Result<CustomSourceConfig, String> {
    let mut config = load_config()?;
    config.sources.retain(|s| s.id != id);
    save_config(&config)?;
    Ok(config)
}

/// 进程内的 descriptor 注册表。由 Tauri command 在保存/加载配置时刷新。
static SOURCES: OnceLock<std::sync::RwLock<Vec<CustomSource>>> = OnceLock::new();

fn registry() -> &'static std::sync::RwLock<Vec<CustomSource>> {
    SOURCES.get_or_init(|| std::sync::RwLock::new(Vec::new()))
}

/// 用配置覆盖进程内注册表。
pub fn set_sources(sources: Vec<CustomSource>) {
    if let Ok(mut guard) = registry().write() {
        *guard = sources;
    }
}

/// 当前启用的源。
pub fn enabled_sources() -> Vec<CustomSource> {
    registry()
        .read()
        .map(|guard| guard.iter().filter(|s| s.enabled).cloned().collect())
        .unwrap_or_default()
}

/// 按 id 找到一个启用的源。
pub fn find_source(id: &str) -> Option<CustomSource> {
    registry()
        .read()
        .ok()?
        .iter()
        .find(|s| s.enabled && s.id == id)
        .cloned()
}

/// 配置文件路径：`<data_local_dir>/AgentSessionManager/custom-sources.json`。
pub fn config_path() -> Result<PathBuf, String> {
    Ok(dirs::data_local_dir()
        .ok_or_else(|| "无法定位本地数据目录".to_string())?
        .join("AgentSessionManager")
        .join("custom-sources.json"))
}

/// 从磁盘加载配置并刷新注册表。文件不存在时视为空配置。
pub fn load_config() -> Result<CustomSourceConfig, String> {
    let path = config_path()?;
    if !path.is_file() {
        set_sources(Vec::new());
        return Ok(CustomSourceConfig::default());
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("读取自定义源配置失败：{e}"))?;
    let config: CustomSourceConfig =
        serde_json::from_slice(&bytes).map_err(|e| format!("解析自定义源配置失败：{e}"))?;
    set_sources(config.sources.clone());
    Ok(config)
}

/// 保存配置到磁盘并刷新注册表。
pub fn save_config(config: &CustomSourceConfig) -> Result<(), String> {
    let path = config_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
    }
    super::utils::atomic_write_json(&path, config)?;
    set_sources(config.sources.clone());
    Ok(())
}

pub fn scan_sessions_for(source: &CustomSource) -> Vec<SessionMeta> {
    let root = source.root_path();
    if !root.is_dir() {
        return Vec::new();
    }
    if source.layout == SourceLayout::Sqlite {
        return scan_sqlite_source(source).unwrap_or_default();
    }
    let files = collect_files(&root, source.layout);
    let mut sessions = Vec::new();
    for path in files.into_iter().take(MAX_SESSIONS) {
        match source.layout {
            SourceLayout::JsonFiles => {
                if let Ok(meta) = scan_json_file(source, &path) {
                    sessions.push(meta);
                }
            }
            SourceLayout::JsonlFiles => {
                if let Ok(meta) = scan_jsonl_file(source, &path) {
                    sessions.push(meta);
                }
            }
            SourceLayout::Sqlite => {}
        }
    }
    sessions
}

fn collect_files(root: &Path, layout: SourceLayout) -> Vec<PathBuf> {
    let ext = match layout {
        SourceLayout::JsonFiles => "json",
        SourceLayout::JsonlFiles => "jsonl",
        SourceLayout::Sqlite => return Vec::new(),
    };
    let mut files = Vec::new();
    let _ = collect_files_where_checked(
        root,
        |path| path.extension().and_then(|v| v.to_str()) == Some(ext),
        &mut files,
    );
    files.sort();
    files
}

fn source_ref(provider_id: &str, path: &Path) -> String {
    format!("custom:{}:{}", provider_id, path.to_string_lossy())
}

/// SQLite 一个库里有多段会话，引用里额外带会话 ID。
fn source_ref_with_session(provider_id: &str, path: &Path, session_id: &str) -> String {
    format!(
        "custom:{}:{}#{}",
        provider_id,
        path.to_string_lossy(),
        session_id
    )
}

fn session_id_from_ref(source: &str) -> Option<String> {
    let rest = source.strip_prefix("custom:")?;
    let (_, raw) = rest.split_once(':')?;
    let (_, id) = raw.split_once('#')?;
    (!id.is_empty() && is_safe_session_id(id)).then(|| id.to_string())
}

fn parse_source_ref(source: &str) -> Option<(String, PathBuf)> {
    let rest = source.strip_prefix("custom:")?;
    let (id, raw) = rest.split_once(':')?;
    // 会话 ID 后缀不属于路径。
    let raw = raw.split('#').next().unwrap_or(raw);
    if !is_safe_session_id(id) || raw.is_empty() {
        return None;
    }
    Some((id.to_string(), PathBuf::from(raw)))
}

fn open_sqlite(path: &Path) -> Result<Connection, String> {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("无法打开 SQLite 会话库：{e}"))
}

fn value_to_string(value: &rusqlite::types::Value) -> Option<String> {
    match value {
        rusqlite::types::Value::Text(text) => Some(text.clone()),
        rusqlite::types::Value::Integer(number) => Some(number.to_string()),
        rusqlite::types::Value::Real(number) => Some(number.to_string()),
        rusqlite::types::Value::Blob(_) | rusqlite::types::Value::Null => None,
    }
}

fn timestamp_from_value(value: &rusqlite::types::Value) -> Option<i64> {
    value_to_string(value).and_then(|text| parse_timestamp_to_ms(&Value::String(text)))
}

fn column_index(names: &[String], name: Option<&str>) -> Option<usize> {
    let name = name?;
    names
        .iter()
        .position(|candidate| candidate.eq_ignore_ascii_case(name))
}

fn scan_sqlite_source(source: &CustomSource) -> Result<Vec<SessionMeta>, String> {
    let mut files = Vec::new();
    let _ = collect_files_where_checked(
        &source.root_path(),
        |path| {
            path.extension()
                .and_then(|v| v.to_str())
                .is_some_and(|ext| matches!(ext, "db" | "sqlite" | "sqlite3"))
        },
        &mut files,
    );
    files.sort();
    let mut sessions = Vec::new();
    for path in files.into_iter().take(MAX_SESSIONS) {
        sessions.extend(scan_sqlite_file(source, &path)?);
    }
    Ok(sessions)
}

fn scan_sqlite_file(source: &CustomSource, path: &Path) -> Result<Vec<SessionMeta>, String> {
    let connection = open_sqlite(path)?;
    let map = source
        .sqlite
        .as_ref()
        .ok_or_else(|| "SQLite 自定义源缺少字段映射".to_string())?;
    let mut sessions = Vec::new();

    if let Some(table) = map.conversation_table.as_deref() {
        let sql = format!(
            "SELECT * FROM {} LIMIT {}",
            super::utils::quote_sqlite_identifier(table),
            MAX_SESSIONS
        );
        let mut statement = connection.prepare(&sql).map_err(|e| e.to_string())?;
        let names: Vec<String> = statement
            .column_names()
            .into_iter()
            .map(str::to_string)
            .collect();
        let id_index = column_index(
            &names,
            Some(
                map.conversation_id_column
                    .as_deref()
                    .filter(|value| !value.is_empty())
                    .unwrap_or("id"),
            ),
        )
        .ok_or_else(|| format!("会话表 {table} 缺少 ID 列"))?;
        let title_index = column_index(&names, map.title_column.as_deref());
        let time_index = column_index(&names, map.updated_column.as_deref());
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, rusqlite::types::Value>(id_index)?,
                    title_index
                        .map(|i| row.get::<_, rusqlite::types::Value>(i))
                        .transpose()?,
                    time_index
                        .map(|i| row.get::<_, rusqlite::types::Value>(i))
                        .transpose()?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (id, title, time) = row.map_err(|e| e.to_string())?;
            let Some(id) = value_to_string(&id).filter(|id| is_safe_session_id(id)) else {
                continue;
            };
            let updated = time.as_ref().and_then(timestamp_from_value);
            sessions.push(SessionMeta {
                provider_id: source.id.clone(),
                session_id: id.clone(),
                residual: false,
                parent_session_id: None,
                archived: false,
                cleanup_pending: false,
                sidebar_section: None,
                title: title
                    .as_ref()
                    .and_then(value_to_string)
                    .map(|title| truncate_summary(&title, TITLE_MAX_CHARS)),
                summary: None,
                project_name: Some(source.name.clone()),
                project_dir: Some(source.root.clone()),
                created_at: updated,
                last_active_at: updated,
                source_path: Some(source_ref_with_session(&source.id, path, &id)),
            });
        }
    }

    if sessions.is_empty() {
        // 没有会话表（或表为空）时，把整库当成一段会话。
        sessions.push(SessionMeta {
            provider_id: source.id.clone(),
            session_id: "default".to_string(),
            residual: false,
            parent_session_id: None,
            archived: false,
            cleanup_pending: false,
            sidebar_section: None,
            title: Some(
                path.file_stem()
                    .and_then(|v| v.to_str())
                    .unwrap_or(&source.name)
                    .to_string(),
            ),
            summary: None,
            project_name: Some(source.name.clone()),
            project_dir: Some(source.root.clone()),
            created_at: None,
            last_active_at: None,
            source_path: Some(source_ref_with_session(&source.id, path, "default")),
        });
    }
    Ok(sessions)
}

/// 校验 source 归属：provider_id 必须与自定义源的 id 一致，且路径在该源根下。
pub fn validate_source(provider_id: &str, source: &str) -> Result<(CustomSource, PathBuf), String> {
    let (id, path) =
        parse_source_ref(source).ok_or_else(|| format!("自定义会话引用无效：{source}"))?;
    if id != provider_id {
        return Err("会话来源与 Agent 不匹配".to_string());
    }
    let source_def =
        find_source(provider_id).ok_or_else(|| format!("自定义 Agent 未启用：{provider_id}"))?;
    let root = source_def.root_path();
    if !path.is_absolute() || !path.starts_with(&root) {
        return Err("会话路径不在自定义源目录内".to_string());
    }
    Ok((source_def, path))
}

fn require_writable(source: &CustomSource) -> Result<(), String> {
    if !source.writable {
        return Err(format!(
            "自定义 Agent「{}」是只读来源，不支持在此删除会话",
            source.name
        ));
    }
    let root = source.root_path();
    if !root.is_absolute() {
        return Err("可写来源的会话根目录必须是绝对路径".to_string());
    }
    let meta = std::fs::symlink_metadata(&root)
        .map_err(|error| format!("无法访问可写来源根目录：{error}"))?;
    if is_reparse_or_symlink(&meta) {
        return Err("可写来源根目录不能是符号链接".to_string());
    }
    if !meta.is_dir() {
        return Err("可写来源根目录必须是目录".to_string());
    }
    Ok(())
}

/// 文件型来源的删除目标校验：路径必须来自该 source、文件名等于会话 ID、
/// 位于根目录内且自身与中间目录都不是符号链接。
fn writable_file_target(
    source: &CustomSource,
    source_path: &str,
    session_id: &str,
    allow_missing: bool,
) -> Result<Option<PathBuf>, String> {
    require_writable(source)?;
    if source.layout == SourceLayout::Sqlite {
        return Err("SQLite 来源不能使用文件型删除路径".to_string());
    }
    let (id, raw) = parse_source_ref(source_path)
        .ok_or_else(|| format!("自定义会话引用无效：{source_path}"))?;
    if id != source.id {
        return Err("会话来源与 Agent 不匹配".to_string());
    }
    let path = raw;
    let expected_ext = match source.layout {
        SourceLayout::JsonFiles => "json",
        SourceLayout::JsonlFiles => "jsonl",
        SourceLayout::Sqlite => unreachable!(),
    };
    if !path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(expected_ext))
    {
        return Err("会话文件扩展名与来源布局不匹配".to_string());
    }
    if path.file_stem().and_then(|value| value.to_str()) != Some(session_id) {
        return Err("会话文件与会话标识不匹配".to_string());
    }
    if path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err("会话路径包含上级目录跳转".to_string());
    }
    let resolved = checked_storage_child(&source.root_path(), &path)
        .map_err(|error| format!("会话路径不在可写来源目录内：{error}"))?;
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if is_reparse_or_symlink(&meta) => {
            Err("会话文件不能是符号链接或重解析点".to_string())
        }
        Ok(meta) if !meta.is_file() => Err("会话来源不是普通文件".to_string()),
        Ok(_) => Ok(Some(resolved)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && allow_missing => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err("会话文件已消失，请重新扫描".to_string())
        }
        Err(error) => Err(format!("无法检查会话文件：{error}")),
    }
}

fn sqlite_target(
    source: &CustomSource,
    source_path: &str,
    session_id: &str,
) -> Result<(PathBuf, String), String> {
    require_writable(source)?;
    let (id, raw) = parse_source_ref(source_path)
        .ok_or_else(|| format!("自定义会话引用无效：{source_path}"))?;
    if id != source.id {
        return Err("会话来源与 Agent 不匹配".to_string());
    }
    let embedded =
        session_id_from_ref(source_path).ok_or_else(|| "SQLite 会话引用缺少会话 ID".to_string())?;
    if embedded != session_id {
        return Err("会话标识与来源引用不匹配".to_string());
    }
    if embedded == "default" {
        return Err("整库默认会话不允许删除，请在原工具中处理".to_string());
    }
    let map = source
        .sqlite
        .as_ref()
        .ok_or_else(|| "可写 SQLite 来源缺少字段映射".to_string())?;
    let conversation_table = map
        .conversation_table
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "可写 SQLite 来源缺少会话表".to_string())?;
    let conversation_id = map
        .conversation_id_column
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "可写 SQLite 来源缺少会话 ID 列".to_string())?;
    let message_table = map
        .message_table
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "可写 SQLite 来源缺少消息表".to_string())?;
    let message_ref = map
        .message_ref_column
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "可写 SQLite 来源缺少消息外键列".to_string())?;

    let path = raw;
    if !path
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| matches!(value, "db" | "sqlite" | "sqlite3"))
    {
        return Err("SQLite 来源文件扩展名不匹配".to_string());
    }
    if path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err("会话路径包含上级目录跳转".to_string());
    }
    let resolved = checked_storage_child(&source.root_path(), &path)
        .map_err(|error| format!("会话路径不在可写来源目录内：{error}"))?;
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if is_reparse_or_symlink(&meta) => {
            return Err("SQLite 会话库不能是符号链接或重解析点".to_string());
        }
        Ok(meta) if !meta.is_file() => return Err("SQLite 来源不是普通文件".to_string()),
        Ok(_) => {}
        Err(error) => return Err(format!("无法检查 SQLite 会话库：{error}")),
    }
    let connection = open_sqlite_rw(&resolved)?;
    for (table, column) in [
        (conversation_table, conversation_id),
        (message_table, message_ref),
    ] {
        if !sqlite_table_has_column(&connection, table, column)? {
            return Err(format!("SQLite 表 {table} 缺少列 {column}"));
        }
    }
    Ok((resolved, embedded))
}

fn open_sqlite_rw(path: &Path) -> Result<Connection, String> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| format!("无法以可写方式打开 SQLite 会话库：{error}"))?;
    connection
        .busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|error| format!("设置 SQLite 等待超时失败：{error}"))?;
    Ok(connection)
}

/// 删除前的统一校验。文件缺失只在 journal 重试时允许，避免把正常删除变成误删。
pub fn preflight_delete(
    source: &CustomSource,
    session_id: &str,
    source_path: &str,
    allow_missing: bool,
) -> Result<(), String> {
    require_writable(source)?;
    if source.layout == SourceLayout::Sqlite {
        let (path, embedded) = sqlite_target(source, source_path, session_id)?;
        let map = source.sqlite.as_ref().expect("sqlite mapping validated");
        let table = map.conversation_table.as_deref().expect("table validated");
        let id_column = map
            .conversation_id_column
            .as_deref()
            .expect("id column validated");
        let connection = open_sqlite_rw(&path)?;
        let sql = format!(
            "SELECT 1 FROM {} WHERE CAST({} AS TEXT) = ?1 LIMIT 1",
            quote_sqlite_identifier(table),
            quote_sqlite_identifier(id_column)
        );
        let exists = connection
            .query_row(&sql, rusqlite::params![embedded], |_| Ok(()))
            .optional()
            .map_err(|error| error.to_string())?
            .is_some();
        if !exists && !allow_missing {
            return Err("会话已变化或不存在，请重新扫描".to_string());
        }
        return Ok(());
    }
    let target = writable_file_target(source, source_path, session_id, allow_missing)?;
    if target.is_none() && !allow_missing {
        return Err("会话文件已消失，请重新扫描".to_string());
    }
    Ok(())
}

/// 删除可写来源中的单个会话。JSON / JSONL 删除对应文件；SQLite 在一个事务中
/// 删除消息行与会话行，任一步失败都会回滚。
pub fn delete_session(
    source: &CustomSource,
    session_id: &str,
    source_path: &str,
) -> Result<bool, String> {
    require_writable(source)?;
    if source.layout == SourceLayout::Sqlite {
        let (path, embedded) = sqlite_target(source, source_path, session_id)?;
        let map = source.sqlite.as_ref().expect("sqlite mapping validated");
        let conversation_table = map
            .conversation_table
            .as_deref()
            .expect("conversation table validated");
        let conversation_id = map
            .conversation_id_column
            .as_deref()
            .expect("conversation id validated");
        let message_table = map
            .message_table
            .as_deref()
            .expect("message table validated");
        let message_ref = map
            .message_ref_column
            .as_deref()
            .expect("message ref validated");
        let mut connection = open_sqlite_rw(&path)?;
        let transaction = connection
            .transaction()
            .map_err(|error| format!("无法开始 SQLite 删除事务：{error}"))?;
        let message_sql = format!(
            "DELETE FROM {} WHERE CAST({} AS TEXT) = ?1",
            quote_sqlite_identifier(message_table),
            quote_sqlite_identifier(message_ref)
        );
        let conversation_sql = format!(
            "DELETE FROM {} WHERE CAST({} AS TEXT) = ?1",
            quote_sqlite_identifier(conversation_table),
            quote_sqlite_identifier(conversation_id)
        );
        let deleted_messages = transaction
            .execute(&message_sql, rusqlite::params![embedded])
            .map_err(|error| format!("删除会话消息失败：{error}"))?;
        let deleted_conversations = transaction
            .execute(&conversation_sql, rusqlite::params![embedded])
            .map_err(|error| format!("删除会话记录失败：{error}"))?;
        transaction
            .commit()
            .map_err(|error| format!("提交 SQLite 删除失败：{error}"))?;
        return Ok(deleted_messages > 0 || deleted_conversations > 0);
    }
    let Some(path) = writable_file_target(source, source_path, session_id, true)? else {
        return Ok(false);
    };
    remove_path_if_exists(&path).map_err(|error| format!("删除会话文件失败：{error}"))?;
    Ok(true)
}

pub fn load_messages(provider_id: &str, source: &str) -> Result<Vec<SessionMessage>, String> {
    let (source_def, path) = validate_source(provider_id, source)?;
    if source_def.layout == SourceLayout::Sqlite {
        return load_sqlite_messages(&source_def, source, &path);
    }
    if std::fs::metadata(&path)
        .map_err(|e| format!("读取会话文件失败：{e}"))?
        .len()
        > MAX_FILE_BYTES
    {
        return Err("会话文件过大".to_string());
    }
    match source_def.layout {
        SourceLayout::JsonFiles => load_json_messages(&source_def, &path),
        SourceLayout::JsonlFiles => load_jsonl_messages(&source_def, &path),
        SourceLayout::Sqlite => unreachable!(),
    }
}

fn normalize_role(raw: &str) -> String {
    let lowered = raw.to_ascii_lowercase();
    if lowered.contains("user") || lowered.contains("human") {
        "user"
    } else if lowered.contains("system") {
        "system"
    } else if lowered.contains("tool") {
        "tool"
    } else {
        "assistant"
    }
    .to_string()
}

fn load_sqlite_messages(
    source: &CustomSource,
    source_path: &str,
    path: &Path,
) -> Result<Vec<SessionMessage>, String> {
    let connection = open_sqlite(path)?;
    let map = source
        .sqlite
        .as_ref()
        .ok_or_else(|| "SQLite 自定义源缺少字段映射".to_string())?;
    let table = map
        .message_table
        .as_deref()
        .ok_or_else(|| "SQLite 自定义源缺少消息表".to_string())?;
    let session_id = session_id_from_ref(source_path);
    let (sql, params): (String, Vec<String>) = match (map.message_ref_column.as_deref(), session_id)
    {
        (Some(column), Some(id)) if !column.is_empty() => (
            format!(
                "SELECT * FROM {} WHERE CAST({} AS TEXT) = ?1 LIMIT {}",
                super::utils::quote_sqlite_identifier(table),
                super::utils::quote_sqlite_identifier(column),
                MAX_SESSIONS * 100
            ),
            vec![id],
        ),
        _ => (
            format!(
                "SELECT * FROM {} LIMIT {}",
                super::utils::quote_sqlite_identifier(table),
                MAX_SESSIONS * 100
            ),
            Vec::new(),
        ),
    };
    let mut statement = connection.prepare(&sql).map_err(|e| e.to_string())?;
    let names: Vec<String> = statement
        .column_names()
        .into_iter()
        .map(str::to_string)
        .collect();
    let role_index = column_index(
        &names,
        Some(source.fields.role.as_deref().unwrap_or("role")),
    );
    let content_index = column_index(
        &names,
        Some(source.fields.content.as_deref().unwrap_or("content")),
    );
    let time_index = column_index(&names, source.fields.timestamp.as_deref());
    let rows = statement
        .query_map(rusqlite::params_from_iter(params.iter()), |row| {
            Ok((
                role_index
                    .map(|i| row.get::<_, rusqlite::types::Value>(i))
                    .transpose()?,
                content_index
                    .map(|i| row.get::<_, rusqlite::types::Value>(i))
                    .transpose()?,
                time_index
                    .map(|i| row.get::<_, rusqlite::types::Value>(i))
                    .transpose()?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut messages = Vec::new();
    for row in rows {
        let (role, content, time) = row.map_err(|e| e.to_string())?;
        let Some(text) = content.as_ref().and_then(value_to_string) else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        let role = role
            .as_ref()
            .and_then(value_to_string)
            .map(|value| normalize_role(&value))
            .unwrap_or_else(|| "assistant".to_string());
        let ts = time.as_ref().and_then(timestamp_from_value);
        let mut message = SessionMessage::from_blocks(role, ts, vec![SessionBlock::text(text)]);
        message.id = Some(messages.len().to_string());
        messages.push(message);
    }
    assign_turn_ids(&mut messages);
    Ok(messages)
}

fn ts_from(fields: &FieldMap, obj: &Value, fallback: Option<i64>) -> Option<i64> {
    fields
        .timestamp
        .as_deref()
        .and_then(|key| obj.get(key))
        .and_then(|v| match v {
            Value::String(s) => parse_timestamp_to_ms(&Value::String(s.clone())),
            other => parse_timestamp_to_ms(other),
        })
        .or(fallback)
}

fn message_from_value(
    fields: &FieldMap,
    obj: &Value,
    ts: Option<i64>,
    id: Option<String>,
) -> Option<SessionMessage> {
    let role_key = fields.role.as_deref().unwrap_or("role");
    let content_key = fields.content.as_deref().unwrap_or("content");
    let role = obj
        .get(role_key)
        .and_then(Value::as_str)
        .filter(|r| matches!(*r, "user" | "assistant" | "system" | "tool"))
        .unwrap_or("assistant")
        .to_string();
    let text = obj
        .get(content_key)
        .map(super::utils::extract_text)
        .unwrap_or_default();
    if text.trim().is_empty() {
        return None;
    }
    let mut message = SessionMessage::from_blocks(role, ts, vec![SessionBlock::text(text)]);
    message.id = id;
    Some(message)
}

fn load_json_messages(source: &CustomSource, path: &Path) -> Result<Vec<SessionMessage>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("读取会话失败：{e}"))?;
    let value: Value = serde_json::from_str(&text).map_err(|e| format!("解析会话失败：{e}"))?;
    let key = source.fields.messages_key.as_deref().unwrap_or("messages");
    let arr = value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("会话缺少消息数组：{key}"))?;
    let base = source
        .fields
        .created_at
        .as_deref()
        .and_then(|k| value.get(k))
        .and_then(parse_timestamp_to_ms);
    let mut messages = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        if let Some(m) = message_from_value(
            &source.fields,
            item,
            ts_from(&source.fields, item, base),
            Some(format!("{idx}")),
        ) {
            messages.push(m);
        }
    }
    assign_turn_ids(&mut messages);
    Ok(messages)
}

fn load_jsonl_messages(source: &CustomSource, path: &Path) -> Result<Vec<SessionMessage>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("读取会话失败：{e}"))?;
    let mut messages = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(m) = message_from_value(
            &source.fields,
            &value,
            ts_from(&source.fields, &value, None),
            Some(format!("{idx}")),
        ) {
            messages.push(m);
        }
    }
    assign_turn_ids(&mut messages);
    Ok(messages)
}

fn infer_title(source: &CustomSource, path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let name = path
        .file_stem()
        .and_then(|v| v.to_str())
        .unwrap_or("会话")
        .to_string();
    let preview = if source.layout == SourceLayout::JsonFiles {
        let value: Value = serde_json::from_str(&text).ok()?;
        source
            .fields
            .title
            .as_deref()
            .and_then(|k| value.get(k))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or(name)
    } else {
        name
    };
    Some(truncate_summary(&preview, TITLE_MAX_CHARS))
}

fn scan_json_file(source: &CustomSource, path: &Path) -> Result<SessionMeta, String> {
    let id = path
        .file_stem()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_string();
    if !is_safe_session_id(&id) {
        return Err("会话 ID 不安全".to_string());
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let value: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    // 目录里可能混有配置等非会话 JSON；没有消息数组的一律跳过，避免列出假会话。
    let key = source.fields.messages_key.as_deref().unwrap_or("messages");
    if value
        .get(key)
        .and_then(Value::as_array)
        .is_none_or(|arr| arr.is_empty())
    {
        return Err("不是会话文件".to_string());
    }
    let base = source
        .fields
        .created_at
        .as_deref()
        .and_then(|k| value.get(k))
        .and_then(parse_timestamp_to_ms);
    let updated = source
        .fields
        .updated_at
        .as_deref()
        .and_then(|k| value.get(k))
        .and_then(parse_timestamp_to_ms);
    Ok(SessionMeta {
        provider_id: source.id.clone(),
        session_id: id,
        residual: false,
        parent_session_id: None,
        archived: false,
        cleanup_pending: false,
        sidebar_section: None,
        title: infer_title(source, path),
        summary: None,
        project_name: Some(source.name.clone()),
        project_dir: Some(source.root.clone()),
        created_at: base,
        last_active_at: updated.or(base),
        source_path: Some(source_ref(&source.id, path)),
    })
}

fn scan_jsonl_file(source: &CustomSource, path: &Path) -> Result<SessionMeta, String> {
    let id = path
        .file_stem()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_string();
    if !is_safe_session_id(&id) {
        return Err("会话 ID 不安全".to_string());
    }
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    if !text.lines().any(|line| {
        let line = line.trim();
        if line.is_empty() {
            return false;
        }
        serde_json::from_str::<Value>(line)
            .ok()
            .is_some_and(|value| {
                let role_key = source.fields.role.as_deref().unwrap_or("role");
                let content_key = source.fields.content.as_deref().unwrap_or("content");
                value.get(role_key).is_some() && value.get(content_key).is_some()
            })
    }) {
        return Err("不是消息流文件".to_string());
    }
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64);
    Ok(SessionMeta {
        provider_id: source.id.clone(),
        session_id: id,
        residual: false,
        parent_session_id: None,
        archived: false,
        cleanup_pending: false,
        sidebar_section: None,
        title: infer_title(source, path),
        summary: None,
        project_name: Some(source.name.clone()),
        project_dir: Some(source.root.clone()),
        created_at: modified,
        last_active_at: modified,
        source_path: Some(source_ref(&source.id, path)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_manager::descriptor::SqliteMap;

    #[test]
    fn source_ref_roundtrip() {
        let path = PathBuf::from("/tmp/agent/sessions/s1.json");
        let refstr = source_ref("my-agent", &path);
        assert_eq!(
            parse_source_ref(&refstr),
            Some(("my-agent".to_string(), path))
        );
        assert!(parse_source_ref("sqlite-zcode:abc").is_none());
    }

    #[test]
    fn descriptor_rejects_builtin_and_relative_roots() {
        let dir = tempfile::tempdir().unwrap();
        let mut source = CustomSource {
            id: "my-agent".to_string(),
            name: "My Agent".to_string(),
            root: dir.path().to_string_lossy().to_string(),
            layout: SourceLayout::JsonFiles,
            fields: FieldMap::default(),
            sqlite: None,
            confidence: 70,
            enabled: true,
            writable: false,
        };
        validate_descriptor(&source).unwrap();
        source.id = "codex".to_string();
        assert!(validate_descriptor(&source).is_err());
        source.id = "my-agent".to_string();
        source.root = "relative/path".to_string();
        assert!(validate_descriptor(&source).is_err());
    }

    #[test]
    fn scans_and_reads_sqlite_custom_source() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.db");
        let connection = Connection::open(&db).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE conversations (id TEXT PRIMARY KEY, title TEXT, updated_at TEXT);
                 CREATE TABLE messages (id INTEGER, conversation_id TEXT, role TEXT, content TEXT, timestamp TEXT);
                 INSERT INTO conversations VALUES ('abc-123', '演示会话', '2026-01-01T00:00:00Z');
                 INSERT INTO messages VALUES (1, 'abc-123', 'user', '你好', '2026-01-01T00:00:01Z');
                 INSERT INTO messages VALUES (2, 'abc-123', 'assistant', '你好呀', '2026-01-01T00:00:02Z');",
            )
            .unwrap();
        drop(connection);

        let source = CustomSource {
            id: "demo-agent".to_string(),
            name: "Demo Agent".to_string(),
            root: dir.path().to_string_lossy().to_string(),
            layout: SourceLayout::Sqlite,
            fields: FieldMap {
                role: Some("role".to_string()),
                content: Some("content".to_string()),
                timestamp: Some("timestamp".to_string()),
                ..Default::default()
            },
            sqlite: Some(SqliteMap {
                conversation_table: Some("conversations".to_string()),
                conversation_id_column: Some("id".to_string()),
                title_column: Some("title".to_string()),
                updated_column: Some("updated_at".to_string()),
                message_table: Some("messages".to_string()),
                message_ref_column: Some("conversation_id".to_string()),
                message_time_column: Some("timestamp".to_string()),
            }),
            confidence: 90,
            enabled: true,
            writable: false,
        };
        set_sources(vec![source.clone()]);

        let sessions = scan_sqlite_source(&source).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "abc-123");
        let source_path = sessions[0].source_path.as_deref().unwrap();
        let messages = load_messages("demo-agent", source_path).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[1].content, "你好呀");
    }

    #[test]
    fn parses_jsonl_messages_by_field_map() {
        let fields = FieldMap {
            role: Some("role".to_string()),
            content: Some("text".to_string()),
            timestamp: None,
            ..Default::default()
        };
        let obj: Value = serde_json::from_str(r#"{"role":"user","text":"hello"}"#).unwrap();
        let m = message_from_value(&fields, &obj, None, Some("1".to_string())).unwrap();
        assert_eq!(m.role, "user");
        assert_eq!(m.content, "hello");
    }

    fn jsonl_source(root: &Path, writable: bool) -> CustomSource {
        CustomSource {
            id: "writable-agent".to_string(),
            name: "Writable Agent".to_string(),
            root: root.to_string_lossy().to_string(),
            layout: SourceLayout::JsonlFiles,
            fields: FieldMap {
                role: Some("role".to_string()),
                content: Some("content".to_string()),
                ..Default::default()
            },
            sqlite: None,
            confidence: 80,
            enabled: true,
            writable,
        }
    }

    #[test]
    fn readonly_source_rejects_delete() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("session-1.jsonl");
        std::fs::write(&file, "{\"role\":\"user\",\"content\":\"hello\"}\n").unwrap();
        let source = jsonl_source(dir.path(), false);
        let reference = source_ref("writable-agent", &file);
        assert!(preflight_delete(&source, "session-1", &reference, false).is_err());
        assert!(delete_session(&source, "session-1", &reference).is_err());
        assert!(file.is_file());
    }

    #[test]
    fn writable_jsonl_source_deletes_one_session_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("session-1.jsonl");
        std::fs::write(&file, "{\"role\":\"user\",\"content\":\"hello\"}\n").unwrap();
        let source = jsonl_source(dir.path(), true);
        let reference = source_ref("writable-agent", &file);
        preflight_delete(&source, "session-1", &reference, false).unwrap();
        assert!(delete_session(&source, "session-1", &reference).unwrap());
        assert!(!file.exists());
        assert!(!delete_session(&source, "session-1", &reference).unwrap());
    }

    #[test]
    fn writable_sqlite_source_deletes_conversation_and_messages() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("sessions.db");
        let connection = Connection::open(&db).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE conversations (id TEXT PRIMARY KEY, title TEXT);
                 CREATE TABLE messages (id INTEGER, conversation_id TEXT, role TEXT, content TEXT);
                 INSERT INTO conversations VALUES ('abc-123', 'demo');
                 INSERT INTO conversations VALUES ('keep-456', 'keep');
                 INSERT INTO messages VALUES (1, 'abc-123', 'user', 'hello');
                 INSERT INTO messages VALUES (2, 'keep-456', 'user', 'keep');",
            )
            .unwrap();
        drop(connection);

        let source = CustomSource {
            id: "sqlite-writable".to_string(),
            name: "SQLite Writable".to_string(),
            root: dir.path().to_string_lossy().to_string(),
            layout: SourceLayout::Sqlite,
            fields: FieldMap::default(),
            sqlite: Some(SqliteMap {
                conversation_table: Some("conversations".to_string()),
                conversation_id_column: Some("id".to_string()),
                title_column: Some("title".to_string()),
                updated_column: None,
                message_table: Some("messages".to_string()),
                message_ref_column: Some("conversation_id".to_string()),
                message_time_column: None,
            }),
            confidence: 90,
            enabled: true,
            writable: true,
        };
        validate_descriptor(&source).unwrap();
        let reference = source_ref_with_session("sqlite-writable", &db, "abc-123");
        preflight_delete(&source, "abc-123", &reference, false).unwrap();
        assert!(delete_session(&source, "abc-123", &reference).unwrap());

        let connection = open_sqlite(&db).unwrap();
        let conversations: i64 = connection
            .query_row("SELECT COUNT(*) FROM conversations", [], |row| row.get(0))
            .unwrap();
        let messages: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE conversation_id = 'abc-123'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(conversations, 1);
        assert_eq!(messages, 0);
    }
}
