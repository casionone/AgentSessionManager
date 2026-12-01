//! 第三方 Agent 会话数据探测引擎（只读）。
//!
//! 输入一个本机路径（目录或单个文件），嗅探其布局与字段结构，产出
//! [`ProbeReport`]。用户确认后可把报告保存为 [`CustomSource`] descriptor，
//! 由通用解析器读取。探测过程绝不修改被探测目录中的任何文件。
//!
//! 安全约束：
//! - 路径必须绝对、存在、非符号链接；
//! - 目录遍历不跟随符号链接，限制采样文件数与单文件大小；
//! - SQLite 以只读方式打开。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde_json::Value;

use super::descriptor::{FieldMap, ProbeReport, SourceLayout, SqliteMap};
use super::providers::utils::collect_files_where_checked;

const MAX_SAMPLE_FILES: usize = 12;
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SQLITE_ROWS: usize = 8;

/// 用户可输入三种形式：本机安装路径、组件名、代码仓库地址。
/// 后两者先按常见安装位置解析为本地路径；只有本地路径能被真正探测，
/// 代码地址仅用于推断组件名，不会联网拉取源码。
pub fn resolve_and_probe(input: &str, component_name: Option<&str>) -> Result<ProbeReport, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("请输入组件名、安装路径或代码地址".to_string());
    }

    let (path_hint, name_hint) = if raw.starts_with("http://") || raw.starts_with("https://") {
        let name = raw
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .map(|segment| segment.trim_end_matches(".git"))
            .filter(|segment| !segment.is_empty() && *segment != "github.com")
            .map(str::to_string);
        (None, name)
    } else {
        // 支持 `~/...` 简写；探测本身只接受绝对路径，这里先展开。
        let expanded = if raw == "~" {
            dirs::home_dir()
        } else if let Some(rest) = raw.strip_prefix("~/") {
            dirs::home_dir().map(|home| home.join(rest))
        } else {
            None
        };
        (
            Some(
                expanded
                    .map(|path| path.to_string_lossy().to_string())
                    .unwrap_or_else(|| raw.to_string()),
            ),
            None,
        )
    };

    let component = component_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or(name_hint);

    let candidates = match path_hint {
        Some(path) => vec![path],
        None => {
            let name = component
                .clone()
                .ok_or_else(|| "无法从代码地址推断组件名，请同时填写组件名称".to_string())?;
            let candidates = install_candidates(&name);
            if candidates.is_empty() {
                return Err(format!(
                    "未在本机常见位置找到「{name}」的数据目录，请直接给出安装路径（绝对路径）"
                ));
            }
            candidates
        }
    };

    let mut last_error = None;
    let mut fallback = None;
    for candidate in candidates {
        match probe(&candidate, component.as_deref()) {
            Ok(mut report) => {
                if report.viable {
                    if candidate != raw {
                        report
                            .notes
                            .push(format!("由输入解析到本机路径：{candidate}"));
                    }
                    return Ok(report);
                }
                if fallback.is_none() {
                    fallback = Some(report);
                }
            }
            Err(error) => last_error = Some(error),
        }
    }
    if let Some(mut report) = fallback {
        report
            .notes
            .push("自动解析到的目录未能识别出可解析消息，请核对路径或手动指定字段映射".to_string());
        return Ok(report);
    }
    Err(last_error.unwrap_or_else(|| "未能探测到可用的会话数据".to_string()))
}

fn install_candidates(name: &str) -> Vec<String> {
    let trimmed = name.trim().trim_matches(|c| c == '/' || c == '\\');
    if trimmed.is_empty() {
        return Vec::new();
    }
    let normalized = trimmed.replace([' ', '_'], "-").to_ascii_lowercase();
    let pascal: String = normalized
        .split('-')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect();
    let mut names = vec![trimmed.to_string()];
    for candidate in [normalized.as_str(), pascal.as_str()] {
        if !candidate.is_empty() && !names.iter().any(|n| n == candidate) {
            names.push(candidate.to_string());
        }
    }

    let mut paths = Vec::new();
    let mut push = |path: std::path::PathBuf| {
        let text = path.to_string_lossy().to_string();
        if !paths.contains(&text) {
            paths.push(text);
        }
    };
    if let Some(home) = dirs::home_dir() {
        for n in &names {
            push(home.join(n));
            push(home.join(format!(".{n}")));
            push(home.join("Library").join("Application Support").join(n));
            push(home.join(".config").join(n));
            push(home.join(".local").join("share").join(n));
        }
    }
    #[cfg(windows)]
    for base in [dirs::config_dir(), dirs::data_local_dir()]
        .into_iter()
        .flatten()
    {
        for n in &names {
            push(base.join(n));
        }
    }
    paths.retain(|path| std::path::Path::new(path).exists());
    paths
}

/// 顶层入口：探测给定路径。
pub fn probe(input: &str, component_name: Option<&str>) -> Result<ProbeReport, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("探测路径不能为空".to_string());
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err("探测路径必须是绝对路径".to_string());
    }
    let meta =
        std::fs::symlink_metadata(&path).map_err(|error| format!("无法访问路径：{error}"))?;
    if meta.file_type().is_symlink() {
        return Err("探测路径不能是符号链接".to_string());
    }

    let suggested_name = component_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            super::providers::utils::path_basename(&path.to_string_lossy())
                .unwrap_or_else(|| "自定义 Agent".to_string())
        });
    let suggested_id = slugify(&suggested_name);

    let mut report = if meta.is_file() {
        let mut report = probe_single_file(&path)?;
        // descriptor 的根始终是目录：单文件探测时把它的父目录作为根，
        // 并记录提示，避免用户误以为只会读取这一个文件。
        if let Some(parent) = path.parent() {
            report.path = parent.to_string_lossy().to_string();
            report.notes.push(format!(
                "探测了单文件 {}，已把所在目录作为会话根（目录内同类文件都会被读取）",
                path.file_name().and_then(|v| v.to_str()).unwrap_or("文件")
            ));
        }
        report
    } else if meta.is_dir() {
        let mut report = probe_directory(&path)?;
        report.path = path.to_string_lossy().to_string();
        report
    } else {
        return Err("探测路径既不是文件也不是目录".to_string());
    };

    report.suggested_name = suggested_name;
    report.suggested_id = suggested_id;
    Ok(report)
}

fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "custom".to_string()
    } else {
        out
    }
}

fn base_report(layout: SourceLayout) -> ProbeReport {
    ProbeReport {
        path: String::new(),
        suggested_name: String::new(),
        suggested_id: String::new(),
        layout,
        fields: FieldMap::default(),
        sqlite: None,
        confidence: 0,
        sample_count: 0,
        message_count: 0,
        notes: Vec::new(),
        viable: false,
    }
}

fn finish(mut report: ProbeReport) -> ProbeReport {
    // 置信度：布局识别 30 + 关键字段命中（role/content 各 20，时间 10，id 10）
    let mut score = 30u32;
    if report.fields.role.is_some() {
        score += 20;
    }
    if report.fields.content.is_some() {
        score += 20;
    }
    if report.fields.timestamp.is_some()
        || report.fields.created_at.is_some()
        || report
            .sqlite
            .as_ref()
            .and_then(|s| s.updated_column.as_ref())
            .is_some()
    {
        score += 10;
    }
    if report.fields.message_id.is_some() {
        score += 10;
    }
    if report.sample_count == 0 {
        score = score.saturating_sub(20);
        report
            .notes
            .push("未找到可解析的会话文件或数据表".to_string());
    }
    if report.message_count == 0 {
        report
            .notes
            .push("未能从样本中识别出消息，请核对字段映射".to_string());
    }
    report.confidence = score.min(100) as u8;
    report.viable = report.sample_count > 0
        && report.message_count > 0
        && report.fields.role.is_some()
        && report.fields.content.is_some();
    report
}

fn probe_single_file(path: &Path) -> Result<ProbeReport, String> {
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name.ends_with(".db") || name.ends_with(".sqlite") || name.ends_with(".sqlite3") {
        return probe_sqlite(path);
    }
    if name.ends_with(".jsonl") {
        let mut report = base_report(SourceLayout::JsonlFiles);
        let (fields, messages) = sniff_jsonl(path)?;
        report.fields = fields;
        report.message_count = messages;
        report.sample_count = 1;
        report.notes.push("识别为单个 JSONL 消息流文件".to_string());
        return Ok(finish(report));
    }
    if name.ends_with(".json") {
        let mut report = base_report(SourceLayout::JsonFiles);
        let (fields, messages) = sniff_json_conversation(path)?;
        report.fields = fields;
        report.message_count = messages;
        report.sample_count = 1;
        report.notes.push("识别为单个 JSON 会话文件".to_string());
        return Ok(finish(report));
    }
    Err("不支持的文件类型（仅支持 .db/.sqlite/.json/.jsonl）".to_string())
}

fn report_score(report: &ProbeReport) -> (u8, usize) {
    (report.confidence, report.message_count)
}

/// 目录里可能同时有 SQLite 状态库和真正的会话文件（Hermes 就是这种：
/// `state.db` 里未必有消息表，`sessions/*.jsonl` 才是转录）。
/// 逐个尝试所有候选，优先返回可解析的那个；都不可行时返回信息量最大的一份。
fn keep_best(current: &mut Option<ProbeReport>, mut candidate: ProbeReport) {
    let better = current
        .as_ref()
        .is_none_or(|best| report_score(&candidate) > report_score(best));
    if better {
        *current = Some(candidate);
    } else if let Some(best) = current.as_mut() {
        best.notes.append(&mut candidate.notes);
    }
}

fn probe_directory(dir: &Path) -> Result<ProbeReport, String> {
    let mut fallback: Option<ProbeReport> = None;

    // 先看是否直接含 SQLite 库
    let mut db_files = Vec::new();
    let _ = collect_files_where_checked(
        dir,
        |path| {
            path.extension()
                .and_then(|v| v.to_str())
                .is_some_and(|ext| matches!(ext, "db" | "sqlite" | "sqlite3"))
        },
        &mut db_files,
    );
    for db in &db_files {
        if let Ok(mut report) = probe_sqlite(db) {
            report.notes.push(format!(
                "在目录中找到数据库 {}，以该库为会话源",
                db.file_name().and_then(|v| v.to_str()).unwrap_or("数据库")
            ));
            if report.viable {
                return Ok(report);
            }
            keep_best(&mut fallback, report);
        }
    }

    // JSONL 优先（每行一条消息，通用性更强）
    let mut jsonl = Vec::new();
    let _ = collect_files_where_checked(
        dir,
        |path| path.extension().and_then(|v| v.to_str()) == Some("jsonl"),
        &mut jsonl,
    );
    if !jsonl.is_empty() {
        let report = probe_jsonl_dir(&jsonl)?;
        if report.viable {
            return Ok(report);
        }
        keep_best(&mut fallback, report);
    }

    // 其次 JSON 会话文件
    let mut json = Vec::new();
    let _ = collect_files_where_checked(
        dir,
        |path| path.extension().and_then(|v| v.to_str()) == Some("json"),
        &mut json,
    );
    if !json.is_empty() {
        let report = probe_json_dir(&json)?;
        if report.viable {
            return Ok(report);
        }
        keep_best(&mut fallback, report);
    }

    if let Some(report) = fallback {
        return Ok(report);
    }
    let mut report = base_report(SourceLayout::JsonFiles);
    report
        .notes
        .push("目录中未找到 JSON/JSONL/SQLite 会话数据".to_string());
    Ok(finish(report))
}

fn probe_jsonl_dir(files: &[PathBuf]) -> Result<ProbeReport, String> {
    let mut report = base_report(SourceLayout::JsonlFiles);
    let mut total = 0usize;
    let mut usable = 0usize;
    let mut merged: HashMap<String, usize> = HashMap::new();
    for path in files.iter().take(MAX_SAMPLE_FILES) {
        let (fields, messages) = sniff_jsonl(path)?;
        if messages == 0 {
            continue;
        }
        usable += 1;
        total += messages;
        for key in [
            fields.role.as_deref(),
            fields.content.as_deref(),
            fields.timestamp.as_deref(),
            fields.message_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            *merged.entry(key.to_string()).or_default() += 1;
        }
    }
    report.sample_count = usable;
    report.message_count = total;
    report.fields = pick_fields(&merged, report.sample_count);
    report.notes.push(format!(
        "识别为 {} 个 JSONL 文件（其中 {} 个含消息）",
        files.len(),
        usable
    ));
    Ok(finish(report))
}

fn probe_json_dir(files: &[PathBuf]) -> Result<ProbeReport, String> {
    let mut report = base_report(SourceLayout::JsonFiles);
    let mut total = 0usize;
    let mut usable = 0usize;
    let mut merged: HashMap<String, usize> = HashMap::new();
    let mut messages_key: Option<String> = None;
    for path in files.iter().take(MAX_SAMPLE_FILES) {
        let (fields, messages) = sniff_json_conversation(path)?;
        if messages == 0 {
            continue;
        }
        usable += 1;
        total += messages;
        if messages_key.is_none() {
            messages_key = fields.messages_key.clone();
        }
        for key in [
            fields.role.as_deref(),
            fields.content.as_deref(),
            fields.timestamp.as_deref(),
            fields.message_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            *merged.entry(key.to_string()).or_default() += 1;
        }
    }
    report.sample_count = usable;
    report.message_count = total;
    report.fields = pick_fields(&merged, report.sample_count);
    report.fields.messages_key = messages_key;
    report.notes.push(format!(
        "识别为 {} 个 JSON 文件（其中 {} 个含会话）",
        files.len(),
        usable
    ));
    Ok(finish(report))
}

/// 从键名频率中挑选字段映射。候选键按常见 Agent 约定打分。
fn pick_fields(counts: &HashMap<String, usize>, samples: usize) -> FieldMap {
    let pick = |candidates: &[&str]| -> Option<String> {
        let mut best: Option<(String, usize, usize)> = None;
        for (idx, candidate) in candidates.iter().enumerate() {
            let count = counts.get(*candidate).copied().unwrap_or(0);
            if count == 0 {
                continue;
            }
            // count 越高越好；同频时越靠前的候选越优
            let rank = (count, usize::MAX - idx);
            if best.as_ref().is_none_or(|(_, bc, br)| rank > (*bc, *br)) {
                best = Some(((*candidate).to_string(), count, usize::MAX - idx));
            }
        }
        let (name, count, _) = best?;
        // 至少在半数样本中出现才采信
        (count * 2 >= samples).then_some(name)
    };
    FieldMap {
        role: pick(&["role", "type", "sender", "author"]),
        content: pick(&["content", "text", "message", "body"]),
        timestamp: pick(&["timestamp", "createdAt", "created_at", "time", "ts"]),
        message_id: pick(&["id", "messageId", "message_id", "uuid"]),
        title: pick(&["title", "name", "subject"]),
        created_at: pick(&["createdAt", "created_at", "created", "startTime"]),
        updated_at: pick(&["updatedAt", "updated_at", "updated", "lastActiveAt"]),
        messages_key: None,
    }
}

/// 嗅探一个 JSONL 文件，返回字段映射与消息条数。
fn sniff_jsonl(path: &Path) -> Result<(FieldMap, usize), String> {
    if std::fs::metadata(path)
        .map_err(|e| format!("获取文件信息失败：{e}"))?
        .len()
        > MAX_FILE_BYTES
    {
        return Ok((FieldMap::default(), 0));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("读取 JSONL 失败：{e}"))?;
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut messages = 0usize;
    for line in text.lines().take(64) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if value.is_object() {
            messages += 1;
            for key in value.as_object().unwrap().keys() {
                *counts.entry(key.clone()).or_default() += 1;
            }
        }
    }
    let fields = pick_fields(&counts, messages.max(1));
    Ok((fields, messages))
}

/// 嗅探一个 JSON 会话文件，返回字段映射与消息条数。
fn sniff_json_conversation(path: &Path) -> Result<(FieldMap, usize), String> {
    if std::fs::metadata(path)
        .map_err(|e| format!("获取文件信息失败：{e}"))?
        .len()
        > MAX_FILE_BYTES
    {
        return Ok((FieldMap::default(), 0));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("读取 JSON 失败：{e}"))?;
    let value: Value = serde_json::from_str(&text).map_err(|e| format!("解析 JSON 失败：{e}"))?;

    // 找消息数组：优先 messages，其次含 role 字段的对象数组
    let messages_key = ["messages", "history", "conversation", "events"]
        .into_iter()
        .find(|key| value.get(key).and_then(Value::as_array).is_some())
        .or_else(|| {
            value.as_object().and_then(|obj| {
                obj.iter()
                    .find(|(_, v)| {
                        v.as_array().is_some_and(|arr| {
                            arr.iter()
                                .any(|item| item.get("role").and_then(Value::as_str).is_some())
                        })
                    })
                    .map(|(key, _)| key.as_str())
            })
        });

    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut message_count = 0usize;
    if let Some(key) = messages_key {
        if let Some(arr) = value.get(key).and_then(Value::as_array) {
            message_count = arr.len();
            for item in arr.iter().take(64) {
                if let Some(obj) = item.as_object() {
                    for k in obj.keys() {
                        *counts.entry(k.clone()).or_default() += 1;
                    }
                }
            }
        }
    }
    // 顶层会话元数据（title/createdAt 等）
    if let Some(obj) = value.as_object() {
        for k in obj.keys() {
            *counts.entry(k.clone()).or_default() += 1;
        }
    }
    let mut fields = pick_fields(&counts, message_count.max(1));
    fields.messages_key = messages_key.map(str::to_string);
    Ok((fields, message_count))
}

/// 嗅探 SQLite 数据库。
fn probe_sqlite(path: &Path) -> Result<ProbeReport, String> {
    let mut report = base_report(SourceLayout::Sqlite);
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("无法打开数据库：{e}"))?;

    let mut stmt = connection
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .map_err(|e| format!("读取表清单失败：{e}"))?;
    let tables: Vec<String> = stmt
        .query_map([], |row| row.get(0))
        .map_err(|e| format!("读取表清单失败：{e}"))?
        .filter_map(Result::ok)
        .collect();
    report.notes.push(format!("发现 {} 张表", tables.len()));

    // 找最像「消息表」的表：综合特征列、行数、表名语义。
    // 排除明显的配置/附件表，避免把 attachments(0 行) 误判为消息表。
    const NON_MESSAGE: &[&str] = &[
        "attachment",
        "preference",
        "config",
        "stat",
        "persona",
        "cron",
        "command",
        "device",
        "key",
        "project",
        "thread",
        "alias",
        "folder",
    ];
    let mut best: Option<(String, Vec<String>, usize, usize)> = None;
    for table in &tables {
        if table.starts_with("sqlite_") {
            continue;
        }
        let lower = table.to_ascii_lowercase();
        if NON_MESSAGE.iter().any(|kw| lower.contains(kw)) {
            continue;
        }
        let cols = columns_of(&connection, table)?;
        let has_role = cols.iter().any(|c| c.eq_ignore_ascii_case("role"));
        let has_content = cols.iter().any(|c| {
            matches!(
                c.to_ascii_lowercase().as_str(),
                "content" | "text" | "message" | "body"
            )
        });
        if !has_role && !has_content {
            continue;
        }
        let rows = count_rows(&connection, table);
        // 评分：role+content 双特征 +30；表名含 message/history +20；行数加权（上限 30）
        let mut score = 0usize;
        if has_role {
            score += 15;
        }
        if has_content {
            score += 15;
        }
        if lower.contains("message") || lower.contains("history") {
            score += 20;
        }
        score += rows.min(30);
        if best.as_ref().is_none_or(|(_, _, _, s)| score > *s) {
            best = Some((table.clone(), cols, rows, score));
        }
    }

    if let Some((message_table, cols, count, _)) = best {
        let fields = FieldMap {
            role: find_col(&cols, &["role", "type", "sender"]),
            content: find_col(&cols, &["content", "text", "message", "body"]),
            timestamp: find_col(&cols, &["timestamp", "created_at", "time", "ts"]),
            message_id: find_col(&cols, &["id", "message_id", "uuid"]),
            ..Default::default()
        };

        // 找会话表：名字含 conversation/session，但排除 project/attachment 等辅助表
        let conv_table = tables.iter().find(|t| {
            let lower = t.to_ascii_lowercase();
            (lower.contains("conversation") || lower.contains("session"))
                && !lower.contains("project")
                && !lower.contains("platform")
                && !lower.contains("history")
        });
        let conv_cols = match conv_table {
            Some(t) => columns_of(&connection, t)?,
            None => Vec::new(),
        };
        let message_ref = cols
            .iter()
            .find(|c| {
                c.ends_with("_id")
                    && conv_table.is_some_and(|ct| {
                        let singular = ct.trim_end_matches('s');
                        c.starts_with(singular) || c.contains(singular)
                    })
            })
            .cloned();

        report.message_count = count;
        report.sample_count = 1;
        report.fields = fields;
        report.sqlite = Some(SqliteMap {
            conversation_table: conv_table.cloned(),
            conversation_id_column: conv_cols.iter().find(|c| c.contains("id")).cloned(),
            title_column: find_col(&conv_cols, &["title", "name"]),
            updated_column: find_col(&conv_cols, &["updated_at", "updated", "last_active_at"]),
            message_table: Some(message_table.clone()),
            message_ref_column: message_ref,
            message_time_column: find_col(&cols, &["timestamp", "created_at", "time"]),
        });
        report.notes.push(format!(
            "消息表 `{}` 含 {} 行；会话表 {:?}",
            message_table, count, conv_table
        ));
    } else {
        report.notes.push("未能从表结构中识别出消息表".to_string());
    }
    Ok(finish(report))
}

fn columns_of(connection: &Connection, table: &str) -> Result<Vec<String>, String> {
    let sql = format!(
        "PRAGMA table_info({})",
        super::providers::utils::quote_sqlite_identifier(table)
    );
    let mut stmt = connection.prepare(&sql).map_err(|e| e.to_string())?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    Ok(cols)
}

fn find_col(cols: &[String], candidates: &[&str]) -> Option<String> {
    for candidate in candidates {
        if let Some(col) = cols.iter().find(|c| c.eq_ignore_ascii_case(candidate)) {
            return Some(col.clone());
        }
    }
    None
}

fn count_rows(connection: &Connection, table: &str) -> usize {
    let sql = format!(
        "SELECT COUNT(*) FROM {}",
        super::providers::utils::quote_sqlite_identifier(table)
    );
    connection
        .query_row(&sql, [], |row| row.get::<_, i64>(0))
        .map(|n| (n as usize).min(MAX_SQLITE_ROWS * 100_000))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugify_generates_stable_id() {
        assert_eq!(slugify("My Cool Agent"), "my-cool-agent");
        assert_eq!(slugify("Kimi CLI 2"), "kimi-cli-2");
        assert_eq!(slugify("---"), "custom");
    }

    #[test]
    fn pick_fields_requires_half_samples() {
        let mut counts = HashMap::new();
        counts.insert("role".to_string(), 3);
        counts.insert("content".to_string(), 3);
        counts.insert("weird".to_string(), 1);
        let fields = pick_fields(&counts, 4);
        assert_eq!(fields.role.as_deref(), Some("role"));
        assert_eq!(fields.content.as_deref(), Some("content"));
        assert!(fields.timestamp.is_none());
    }

    #[test]
    fn sniff_json_conversation_detects_messages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        std::fs::write(
            &path,
            r#"{"title":"demo","messages":[{"role":"user","content":"hi","timestamp":"2026-01-01T00:00:00Z"},{"role":"assistant","content":"hello","timestamp":"2026-01-01T00:00:01Z"}]}"#,
        )
        .unwrap();
        let (fields, count) = sniff_json_conversation(&path).unwrap();
        assert_eq!(count, 2);
        assert_eq!(fields.role.as_deref(), Some("role"));
        assert_eq!(fields.content.as_deref(), Some("content"));
        assert_eq!(fields.messages_key.as_deref(), Some("messages"));
    }

    #[test]
    fn sniff_jsonl_detects_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.jsonl");
        std::fs::write(
            &path,
            "{\"role\":\"user\",\"content\":\"a\",\"ts\":1}\n{\"role\":\"assistant\",\"content\":\"b\",\"ts\":2}\n",
        )
        .unwrap();
        let (fields, count) = sniff_jsonl(&path).unwrap();
        assert_eq!(count, 2);
        assert_eq!(fields.role.as_deref(), Some("role"));
    }

    #[test]
    fn directory_probe_falls_back_from_unrelated_sqlite_to_jsonl() {
        let dir = tempfile::tempdir().unwrap();
        let connection = Connection::open(dir.path().join("state.db")).unwrap();
        connection
            .execute_batch("CREATE TABLE async_delegations (id TEXT PRIMARY KEY);")
            .unwrap();
        drop(connection);
        std::fs::write(
            dir.path().join("chat.jsonl"),
            "{\"role\":\"session_meta\",\"session_id\":\"s1\"}\n\
             {\"role\":\"user\",\"content\":\"你好\",\"timestamp\":\"2026-01-01T00:00:00Z\"}\n\
             {\"role\":\"assistant\",\"content\":\"你好呀\",\"timestamp\":\"2026-01-01T00:00:01Z\"}\n",
        )
        .unwrap();

        let report = probe(&dir.path().to_string_lossy(), Some("Hermes")).unwrap();
        assert!(report.viable, "notes: {:?}", report.notes);
        assert_eq!(report.layout, SourceLayout::JsonlFiles);
        assert_eq!(report.fields.role.as_deref(), Some("role"));
        assert_eq!(report.fields.content.as_deref(), Some("content"));
    }

    #[test]
    fn parse_timestamp_helper_accepts_rfc3339() {
        assert!(
            super::super::providers::utils::parse_timestamp_to_ms(&Value::String(
                "2026-01-01T00:00:00Z".to_string()
            ))
            .is_some()
        );
    }
}
