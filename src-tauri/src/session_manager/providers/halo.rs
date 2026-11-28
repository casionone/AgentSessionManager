//! Halo 会话解析器（只读接入）。
//!
//! Halo 把每个空间（space）作为一个项目，会话存放在：
//! - `{space.path}/.halo/conversations/{id}.json`（普通空间）
//! - `{space.path}/conversations/{id}.json`（临时空间）
//! - 同目录 `{id}.thoughts.json` 存放 v2 拆出的思考过程
//! - 同目录 `index.json` 是会话元数据索引
//!
//! 空间注册表是 `{haloDir}/spaces-index.json`，`haloDir` 支持 `HALO_DATA_DIR` 覆盖。
//!
//! 本解析器只读，不修改 Halo 的任何文件；接入不提供删除能力。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::session_manager::model::{EventKind, SessionBlock, ToolStatus};
use crate::session_manager::{SessionMessage, SessionMeta};

use super::blocks::{
    assign_turn_ids, parse_arguments, thinking_block, tool_call_block, tool_result_block,
    ToolSource,
};
use super::utils::{
    is_safe_session_id, path_basename, scan_warning, truncate_summary, TITLE_MAX_CHARS,
};

const PROVIDER_ID: &str = "halo";
const MAX_JSON_BYTES: u64 = 32 * 1024 * 1024;
const MAX_THOUGHTS_BYTES: u64 = 64 * 1024 * 1024;

/// 返回 Halo 数据根与全部 space 目录。
///
/// Halo 允许用户把 space 放在任意目录（`spaces-index.json` 的 `path`），
/// 会话 JSON 就在这些 space 下，因此它们都必须进入路径白名单，
/// 否则 `validated_file_source` 会拒绝正常会话。
///
/// 注意：这些根同时也构成删除白名单。本 provider 目前不提供删除能力，
/// 若将来接入删除，必须逐条比对会话文件与 space 目录，绝不可删除 space 本身。
pub fn session_roots() -> Vec<PathBuf> {
    let mut roots = vec![crate::session_paths::halo_home()];
    for (_, (_, path, _)) in load_spaces() {
        if path.is_absolute() && !roots.contains(&path) {
            roots.push(path);
        }
    }
    roots
}

fn spaces_index_path() -> PathBuf {
    crate::session_paths::halo_home().join("spaces-index.json")
}

fn ts(value: Option<&Value>) -> Option<i64> {
    value.and_then(super::utils::parse_timestamp_to_ms)
}

/// Halo 元数据里的时间戳是 RFC3339 字符串。
fn ts_str(value: Option<&str>) -> Option<i64> {
    value.and_then(|raw| {
        if raw.trim().is_empty() {
            None
        } else {
            ts(Some(&Value::String(raw.to_string())))
        }
    })
}

fn read_json_bounded(path: &Path, limit: u64) -> Result<Value, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|error| format!("无法检查 Halo 文件 {}：{error}", path.display()))?;
    if !meta.is_file() || meta.len() > limit {
        return Err(format!("Halo 文件类型或大小异常：{}", path.display()));
    }
    let bytes = fs::read(path)
        .map_err(|error| format!("无法读取 Halo 文件 {}：{error}", path.display()))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| format!("Halo 文件损坏 {}：{error}", path.display()))
}

fn insert_space(spaces: &mut HashMap<String, (String, PathBuf, bool)>, id: &str, entry: &Value) {
    let Some(raw_path) = entry.get("path").and_then(Value::as_str) else {
        return;
    };
    if !is_safe_session_id(id) || raw_path.trim().is_empty() {
        return;
    }
    let name = entry
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| path_basename(raw_path).unwrap_or_else(|| id.to_string()));
    let is_temp = entry
        .get("isTemp")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    spaces.insert(id.to_string(), (name, PathBuf::from(raw_path), is_temp));
}

/// 从 spaces-index.json 读取 space id → (name, path, isTemp) 映射。
///
/// Halo 不同版本有两种布局，必须都兼容：
/// - 对象：`{ "spaces": { "<id>": { "path": ..., "name": ... } } }`（当前版本）
/// - 数组：`{ "spaces": [ { "id": ..., "path": ... } ] }`（早期版本）
fn load_spaces() -> HashMap<String, (String, PathBuf, bool)> {
    let path = spaces_index_path();
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return HashMap::new();
    };
    if !meta.is_file() {
        return HashMap::new();
    }
    let value = match read_json_bounded(&path, MAX_JSON_BYTES) {
        Ok(value) => value,
        Err(error) => {
            scan_warning(error);
            return HashMap::new();
        }
    };
    parse_spaces(&value)
}

/// 解析 spaces 容器，同时兼容对象与数组两种布局。
fn parse_spaces(value: &Value) -> HashMap<String, (String, PathBuf, bool)> {
    let Some(container) = value.get("spaces").or_else(|| value.get("records")) else {
        return HashMap::new();
    };
    let mut spaces = HashMap::new();
    match container {
        Value::Object(entries) => {
            for (id, entry) in entries {
                insert_space(&mut spaces, id, entry);
            }
        }
        Value::Array(entries) => {
            for entry in entries {
                let Some(id) = entry.get("id").and_then(Value::as_str) else {
                    continue;
                };
                insert_space(&mut spaces, id, entry);
            }
        }
        _ => return HashMap::new(),
    }
    spaces
}

fn conversations_dir(space_path: &Path, is_temp: bool) -> PathBuf {
    if is_temp {
        space_path.join("conversations")
    } else {
        space_path.join(".halo").join("conversations")
    }
}

pub fn scan_sessions() -> Vec<SessionMeta> {
    let spaces = load_spaces();
    if spaces.is_empty() {
        return Vec::new();
    }
    let mut sessions = Vec::new();
    for (space_id, (space_name, space_path, is_temp)) in &spaces {
        let dir = conversations_dir(space_path, *is_temp);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|v| v.to_str()) != Some("json")
                || path.file_name().and_then(|v| v.to_str()) == Some("index.json")
                || path
                    .file_name()
                    .and_then(|v| v.to_str())
                    .is_some_and(|name| name.ends_with(".thoughts.json"))
            {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|v| v.to_str()) else {
                continue;
            };
            if !is_safe_session_id(id) {
                continue;
            }
            let value = match read_json_bounded(&path, MAX_JSON_BYTES) {
                Ok(value) => value,
                Err(error) => {
                    scan_warning(error);
                    continue;
                }
            };
            let title = value
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(|s| truncate_summary(s, TITLE_MAX_CHARS));
            let preview = value
                .get("preview")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(|s| truncate_summary(s, 160));
            let messages = value.get("messages").and_then(Value::as_array);
            let first_user = messages.and_then(|items| {
                items
                    .iter()
                    .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))
            });
            let title = title.or_else(|| {
                first_user
                    .and_then(|m| m.get("content").and_then(Value::as_str))
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| truncate_summary(s, TITLE_MAX_CHARS))
            });
            let created = value.get("createdAt").and_then(Value::as_str);
            let updated = value.get("updatedAt").and_then(Value::as_str);
            let ephemeral = value
                .get("ephemeral")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if ephemeral {
                continue;
            }
            sessions.push(SessionMeta {
                provider_id: PROVIDER_ID.to_string(),
                session_id: id.to_string(),
                residual: false,
                parent_session_id: None,
                archived: false,
                cleanup_pending: false,
                sidebar_section: None,
                title,
                summary: preview,
                project_name: Some(space_name.clone()),
                project_dir: Some(space_path.to_string_lossy().to_string()),
                created_at: ts_str(created),
                last_active_at: ts_str(updated).or_else(|| ts_str(created)),
                source_path: Some(path.to_string_lossy().to_string()),
            });
            let _ = space_id;
        }
    }
    sessions
}

fn load_thoughts(path: &Path) -> HashMap<String, Vec<Value>> {
    let thoughts_path = PathBuf::from(format!(
        "{}.thoughts.json",
        path.with_extension("").display()
    ));
    let Ok(value) = read_json_bounded(&thoughts_path, MAX_THOUGHTS_BYTES) else {
        return HashMap::new();
    };
    let Some(messages) = value.get("messages").and_then(Value::as_object) else {
        return HashMap::new();
    };
    messages
        .iter()
        .filter_map(|(id, thoughts)| thoughts.as_array().map(|items| (id.clone(), items.clone())))
        .collect()
}

fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                part.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| part.as_str())
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn thought_to_block(thought: &Value, pointer: &str) -> Option<SessionBlock> {
    let kind = thought.get("type").and_then(Value::as_str)?;
    let text = text_of(thought.get("content").unwrap_or(&Value::Null));
    match kind {
        "thinking" => Some(thinking_block(
            &text,
            None,
            thought.get("duration").and_then(Value::as_u64),
            || None,
        )),
        "tool_use" => {
            let id = thought
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let name = thought
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let input = thought
                .get("toolInput")
                .map(parse_arguments)
                .unwrap_or(Value::Null);
            let mut block = tool_call_block(ToolSource::Halo, &id, name, &input, || None);
            if let SessionBlock::ToolCall {
                ref mut input_preview,
                ..
            } = block
            {
                if input_preview.trim().is_empty() {
                    *input_preview = pointer.to_string();
                }
            }
            Some(block)
        }
        "tool_result" => {
            let id = thought
                .get("parentToolUseId")
                .or_else(|| thought.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let status = if thought.get("isError").and_then(Value::as_bool) == Some(true) {
                ToolStatus::Error
            } else {
                ToolStatus::Success
            };
            Some(tool_result_block(id, status, &text, || None))
        }
        "error" => Some(SessionBlock::event(EventKind::Error, Some(text), None)),
        "system" => Some(SessionBlock::event(EventKind::Info, Some(text), None)),
        _ => None,
    }
}

pub fn load_messages(path: &Path) -> Result<Vec<SessionMessage>, String> {
    let conversation = read_json_bounded(path, MAX_JSON_BYTES)?;
    let messages = conversation
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("Halo 会话缺少 messages：{}", path.display()))?;
    let thoughts = load_thoughts(path);

    let mut parsed = Vec::new();
    for message in messages {
        let id = message
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .filter(|role| matches!(*role, "user" | "assistant" | "system"))
            .unwrap_or("assistant")
            .to_string();
        let text = text_of(message.get("content").unwrap_or(&Value::Null));
        let mut blocks = Vec::new();
        if !text.trim().is_empty() {
            blocks.push(SessionBlock::text(text));
        }
        if let Some(items) = thoughts.get(&id) {
            for (index, thought) in items.iter().enumerate() {
                if let Some(block) = thought_to_block(thought, &format!("thoughts/{index}")) {
                    blocks.push(block);
                }
                // Halo 当前版本把工具执行结果内嵌在 tool_use.toolResult 中，
                // 而不是单独的 tool_result thought，需要一并还原成 ToolResult。
                if thought.get("type").and_then(Value::as_str) == Some("tool_use") {
                    if let Some(result) = thought.get("toolResult") {
                        let call_id = thought
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        let output = result
                            .get("output")
                            .and_then(Value::as_str)
                            .or_else(|| result.as_str())
                            .unwrap_or_default();
                        if !output.trim().is_empty() {
                            let status =
                                if result.get("isError").and_then(Value::as_bool) == Some(true) {
                                    ToolStatus::Error
                                } else {
                                    ToolStatus::Success
                                };
                            blocks.push(tool_result_block(call_id, status, output, || None));
                        }
                    }
                }
            }
        }
        if let Some(tool_calls) = message.get("toolCalls") {
            for call in tool_calls.as_array().into_iter().flatten() {
                let call_id = call.get("id").and_then(Value::as_str).unwrap_or_default();
                let name = call
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let input = call
                    .get("input")
                    .map(parse_arguments)
                    .unwrap_or(Value::Null);
                blocks.push(tool_call_block(
                    ToolSource::Halo,
                    call_id,
                    name,
                    &input,
                    || None,
                ));
                let status = match call.get("status").and_then(Value::as_str) {
                    Some("error") => ToolStatus::Error,
                    Some("success") => ToolStatus::Success,
                    Some("pending" | "running" | "waiting_approval") => ToolStatus::Pending,
                    _ => ToolStatus::Unknown,
                };
                let output = call
                    .get("output")
                    .and_then(Value::as_str)
                    .or_else(|| call.get("error").and_then(Value::as_str))
                    .unwrap_or_default();
                blocks.push(tool_result_block(call_id, status, output, || None));
            }
        }
        if let Some(error) = message.get("error").and_then(Value::as_str) {
            if !error.trim().is_empty() {
                blocks.push(SessionBlock::event(
                    EventKind::Error,
                    Some(error.to_string()),
                    None,
                ));
            }
        }
        if blocks.is_empty() {
            continue;
        }
        let mut parsed_message =
            SessionMessage::from_blocks(role.clone(), ts(message.get("timestamp")), blocks);
        parsed_message.id = (!id.is_empty()).then_some(id);
        parsed_message.injected = role == "system"
            || matches!(
                message.get("source").and_then(Value::as_str),
                Some("injection" | "cross-conversation-notice" | "team-message")
            );
        parsed.push(parsed_message);
    }
    assign_turn_ids(&mut parsed);
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn conversation_dir_rules() {
        let space = Path::new("/spaces/abc");
        assert_eq!(
            conversations_dir(space, false),
            Path::new("/spaces/abc/.halo/conversations")
        );
        assert_eq!(
            conversations_dir(space, true),
            Path::new("/spaces/abc/conversations")
        );
    }

    #[test]
    fn parses_spaces_index_as_object() {
        // 当前 Halo 版本：spaces 是以 id 为 key 的对象。
        let value = json!({
            "version": 3,
            "spaces": {
                "8ce64dec-d58d-46a1-8b99-9615ada0e059": {
                    "path": "/Users/xiachen/.halo/spaces/8ce64dec-d58d-46a1-8b99-9615ada0e059",
                    "name": "ai-projects",
                    "workingDir": "/Users/xiachen/ai-projects"
                }
            }
        });
        let spaces = parse_spaces(&value);
        assert_eq!(spaces.len(), 1);
        let (name, path, is_temp) = &spaces["8ce64dec-d58d-46a1-8b99-9615ada0e059"];
        assert_eq!(name, "ai-projects");
        assert_eq!(
            path,
            Path::new("/Users/xiachen/.halo/spaces/8ce64dec-d58d-46a1-8b99-9615ada0e059")
        );
        assert!(!is_temp);
    }

    #[test]
    fn parses_spaces_index_as_array() {
        let value = json!({
            "spaces": [
                { "id": "abc-123", "path": "/spaces/abc", "name": "legacy", "isTemp": true }
            ]
        });
        let spaces = parse_spaces(&value);
        assert_eq!(spaces.len(), 1);
        assert_eq!(spaces["abc-123"].0, "legacy");
        assert!(spaces["abc-123"].2);
    }

    #[test]
    fn maps_thought_kinds() {
        assert!(matches!(
            thought_to_block(
                &json!({ "type": "thinking", "content": "reasoning", "duration": 1000 }),
                "thoughts/0"
            ),
            Some(SessionBlock::Thinking { .. })
        ));
        assert!(matches!(
            thought_to_block(
                &json!({ "type": "tool_use", "id": "t1", "toolName": "Read", "toolInput": { "file_path": "a.rs" } }),
                "thoughts/1"
            ),
            Some(SessionBlock::ToolCall { .. })
        ));
    }
}
