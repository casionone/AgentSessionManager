mod session_manager;
mod session_paths;
mod tray;

use tauri::tray::TrayIconBuilder;
use tauri::Theme;

#[tauri::command]
async fn list_sessions() -> Result<session_manager::SessionScanReport, String> {
    tauri::async_runtime::spawn_blocking(session_manager::checked_list_sessions)
        .await
        .map_err(|error| format!("扫描会话失败：{error}"))?
}

#[tauri::command]
async fn get_session_messages(
    #[allow(non_snake_case)] providerId: String,
    #[allow(non_snake_case)] sourcePath: String,
) -> Result<Vec<session_manager::wire::SessionMessageWire>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        session_manager::load_transcript(&providerId, &sourcePath).map(|transcript| {
            session_manager::wire::wire_messages(
                transcript.cacheable,
                &providerId,
                &transcript.messages,
            )
        })
    })
    .await
    .map_err(|error| format!("读取会话失败：{error}"))?
}

/// 取回一条被截断消息的全文。
///
/// `expectedChars` 与 `expectedIdentity` 描述列表里那一版正文：两次请求之间会话若
/// 已被改写，同一下标可能指向另一条消息，校验不过就拒绝返回，让前端重新打开，而不是
/// 张冠李戴。只比长度不足以确认身份——改写后的消息可能长度恰好相同，所以身份摘要
/// 才是真正的判据；长度继续保留，用于兼容未携带摘要的旧调用。
#[tauri::command]
async fn get_message_content(
    #[allow(non_snake_case)] providerId: String,
    #[allow(non_snake_case)] sourcePath: String,
    index: usize,
    #[allow(non_snake_case)] expectedChars: usize,
    #[allow(non_snake_case)] expectedIdentity: Option<String>,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let transcript = session_manager::load_transcript(&providerId, &sourcePath)?;
        let message = transcript
            .messages
            .get(index)
            .ok_or("会话已更新，请重新打开")?;
        if message.content.chars().count() != expectedChars {
            return Err("会话已更新，请重新打开".into());
        }
        if let Some(expected) = expectedIdentity {
            let actual = session_manager::wire::content_identity_hex(
                &message.role,
                message.ts,
                &message.content,
            );
            if actual != expected {
                return Err("会话已更新，请重新打开".into());
            }
        }
        Ok(message.content.clone())
    })
    .await
    .map_err(|error| format!("读取消息失败：{error}"))?
}

static STREAM_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 分块流式读取会话：依次下发 `Header` → 若干 `Messages` → `Done`。
///
/// 大会话不再一次性序列化成单个 IPC 负载，前端可以边到边渲染。读取失败时先发一个
/// `Error` 包，再以同样的文案返回 `Err`，前端任选一处处理。
#[tauri::command]
async fn stream_session_messages(
    #[allow(non_snake_case)] providerId: String,
    #[allow(non_snake_case)] sourcePath: String,
    #[allow(non_snake_case)] onChunk: tauri::ipc::Channel<session_manager::wire::TranscriptChunk>,
) -> Result<(), String> {
    use std::sync::atomic::Ordering;

    let generation = STREAM_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    tauri::async_runtime::spawn_blocking(move || {
        use session_manager::cache::chunk_ranges;
        use session_manager::wire::{wire_range, TranscriptChunk};

        let is_superseded = || STREAM_GENERATION.load(Ordering::SeqCst) != generation;
        if is_superseded() {
            return Err("会话读取已取消".to_string());
        }

        let transcript = match session_manager::load_transcript(&providerId, &sourcePath) {
            Ok(transcript) => transcript,
            Err(message) => {
                if is_superseded() {
                    return Err("会话读取已取消".to_string());
                }
                let _ = onChunk.send(TranscriptChunk::Error {
                    message: message.clone(),
                });
                return Err(message);
            }
        };

        let send = |chunk: TranscriptChunk| {
            if is_superseded() {
                return Err("会话读取已取消".to_string());
            }
            onChunk
                .send(chunk)
                .map_err(|error| format!("下发会话分块失败：{error}"))
        };
        send(TranscriptChunk::Header {
            total: transcript.messages.len(),
            approx_bytes: transcript.approx_bytes as u64,
            turns: transcript.turns.clone(),
        })?;
        for (start, end) in chunk_ranges(&transcript.message_bytes) {
            send(TranscriptChunk::Messages {
                start,
                messages: wire_range(
                    transcript.cacheable,
                    &providerId,
                    &transcript.messages,
                    start,
                    end,
                ),
            })?;
        }
        send(TranscriptChunk::Done {
            delivered: transcript.messages.len(),
        })
    })
    .await
    .map_err(|error| format!("读取会话失败：{error}"))?
}

#[tauri::command]
async fn get_session_block_content(
    #[allow(non_snake_case)] providerId: String,
    #[allow(non_snake_case)] sourcePath: String,
    #[allow(non_snake_case)] contentRef: session_manager::model::ContentRef,
    offset: Option<u32>,
    limit: Option<u32>,
) -> Result<session_manager::content::BlockContent, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = session_manager::content::validate_source(&providerId, &sourcePath)?;
        let full = session_manager::content::resolve_content_ref(&source, &contentRef)?;
        Ok(session_manager::content::paginate(&full, offset, limit))
    })
    .await
    .map_err(|error| format!("读取内容块失败：{error}"))?
}

#[tauri::command]
async fn get_session_image(
    #[allow(non_snake_case)] providerId: String,
    #[allow(non_snake_case)] sourcePath: String,
    image: session_manager::model::ImageRef,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let source = session_manager::content::validate_source(&providerId, &sourcePath)?;
        session_manager::content::load_image_data_url(&source, &image)
    })
    .await
    .map_err(|error| format!("读取会话图片失败：{error}"))?
}

#[tauri::command]
async fn search_session_messages(
    #[allow(non_snake_case)] providerId: String,
    #[allow(non_snake_case)] sourcePath: String,
    query: String,
) -> Result<Vec<usize>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let transcript = session_manager::load_transcript(&providerId, &sourcePath)?;
        Ok(session_manager::search_messages(
            &transcript.messages,
            &query,
        ))
    })
    .await
    .map_err(|error| format!("搜索会话失败：{error}"))?
}

#[tauri::command]
async fn delete_session(
    #[allow(non_snake_case)] providerId: String,
    #[allow(non_snake_case)] sessionId: String,
    #[allow(non_snake_case)] sourcePath: String,
    #[allow(non_snake_case)] includeProject: Option<bool>,
) -> Result<session_manager::DeleteSessionReply, String> {
    tauri::async_runtime::spawn_blocking(move || {
        session_manager::delete_session_checked(
            &providerId,
            &sessionId,
            &sourcePath,
            includeProject.unwrap_or(false),
        )
    })
    .await
    .map_err(|error| format!("删除会话失败：{error}"))?
}

#[tauri::command]
async fn delete_sessions(
    items: Vec<session_manager::DeleteSessionRequest>,
) -> Result<Vec<session_manager::DeleteSessionOutcome>, String> {
    tauri::async_runtime::spawn_blocking(move || session_manager::delete_sessions(&items))
        .await
        .map_err(|error| format!("批量删除会话失败：{error}"))
}

#[tauri::command]
async fn get_pi_session_discovery(
) -> Result<session_manager::providers::pi::PiSessionDiscovery, String> {
    tauri::async_runtime::spawn_blocking(session_manager::providers::pi::session_discovery)
        .await
        .map_err(|error| format!("读取 Pi 会话配置失败：{error}"))
}

/// 探测一个本机路径，推断它能否作为第三方 Agent 的只读会话源。
#[tauri::command]
async fn probe_agent_source(
    input: String,
    #[allow(non_snake_case)] componentName: Option<String>,
) -> Result<session_manager::descriptor::ProbeReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        session_manager::probe::resolve_and_probe(&input, componentName.as_deref())
    })
    .await
    .map_err(|error| format!("探测失败：{error}"))?
}

/// 列出已保存的第三方 Agent 会话源（同时从磁盘刷新进程内注册表）。
#[tauri::command]
async fn list_custom_sources() -> Result<session_manager::descriptor::CustomSourceConfig, String> {
    tauri::async_runtime::spawn_blocking(session_manager::providers::custom::load_config)
        .await
        .map_err(|error| format!("读取自定义 Agent 配置失败：{error}"))?
}

#[tauri::command]
async fn save_custom_source(
    source: session_manager::descriptor::CustomSource,
) -> Result<session_manager::descriptor::CustomSourceConfig, String> {
    let config = tauri::async_runtime::spawn_blocking(move || {
        session_manager::providers::custom::upsert_source(source)
    })
    .await
    .map_err(|error| format!("保存自定义 Agent 失败：{error}"))??;
    session_manager::cache::global().clear();
    Ok(config)
}

#[tauri::command]
async fn remove_custom_source(
    id: String,
) -> Result<session_manager::descriptor::CustomSourceConfig, String> {
    let config = tauri::async_runtime::spawn_blocking(move || {
        session_manager::providers::custom::remove_source(&id)
    })
    .await
    .map_err(|error| format!("移除自定义 Agent 失败：{error}"))??;
    session_manager::cache::global().clear();
    Ok(config)
}

#[tauri::command]
async fn sync_session_index(
    app: tauri::AppHandle,
) -> Result<session_manager::search_index::IndexStatus, String> {
    use tauri::Emitter;
    tauri::async_runtime::spawn_blocking(move || {
        session_manager::search_index::sync_index(|status| {
            let _ = app.emit("session-index-status", status);
        })
    })
    .await
    .map_err(|error| format!("同步正文索引失败：{error}"))?
}

#[tauri::command]
async fn search_session_content(
    query: String,
    #[allow(non_snake_case)] providerId: Option<String>,
    limit: Option<usize>,
    #[allow(non_snake_case)] searchId: Option<String>,
) -> Result<session_manager::search_index::ContentSearchResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        session_manager::search_index::search_content(
            &query,
            providerId.as_deref(),
            limit,
            searchId.as_deref(),
        )
    })
    .await
    .map_err(|error| format!("正文搜索失败：{error}"))?
}

#[tauri::command]
fn cancel_session_content_search(#[allow(non_snake_case)] searchId: String) {
    session_manager::search_index::cancel_search(&searchId);
}

#[tauri::command]
async fn clear_session_index() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(session_manager::search_index::clear_index)
        .await
        .map_err(|error| format!("清理正文索引失败：{error}"))?
}

fn strip_path_location_suffix(value: &str) -> &str {
    let without_hash = match value.rfind("#L") {
        Some(idx)
            if value[idx + 2..]
                .chars()
                .all(|c| c.is_ascii_digit() || c == '-' || c == 'L' || c == 'l') =>
        {
            &value[..idx]
        }
        _ => value,
    };
    // 剥离末尾 `:line` 或 `:line:col`，但保留盘符 `C:`
    let mut cur = without_hash;
    for _ in 0..2 {
        if let Some(colon) = cur.rfind(':') {
            let tail = &cur[colon + 1..];
            let is_drive_only = colon == 1 && cur.as_bytes()[0].is_ascii_alphabetic();
            if !is_drive_only && !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
                cur = &cur[..colon];
                continue;
            }
        }
        break;
    }
    cur
}

fn expand_tilde_path(raw: &str) -> Result<Option<std::path::PathBuf>, String> {
    if raw == "~" {
        return dirs::home_dir()
            .map(Some)
            .ok_or_else(|| "无法解析当前用户主目录（~）".to_string());
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        let home = dirs::home_dir().ok_or_else(|| "无法解析当前用户主目录（~）".to_string())?;
        return Ok(Some(home.join(rest)));
    }
    Ok(None)
}

fn is_bare_filesystem_root(path: &std::path::Path) -> bool {
    path.parent().is_none()
}

fn resolve_reveal_target(raw: &str) -> Result<std::path::PathBuf, String> {
    use std::path::{Component, Path, PathBuf};

    let trimmed = strip_path_location_suffix(raw.trim()).trim();
    if trimmed.is_empty() {
        return Err("路径不能为空".into());
    }
    let owned_storage: PathBuf;
    let candidate = if trimmed.starts_with("file://") {
        owned_storage = session_manager::content::parse_file_url(trimmed)?;
        owned_storage.as_path()
    } else if let Some(expanded) = expand_tilde_path(trimmed)? {
        owned_storage = expanded;
        owned_storage.as_path()
    } else {
        Path::new(trimmed)
    };
    if !candidate.is_absolute() {
        return Err(format!("仅支持打开本地绝对路径：{trimmed}"));
    }
    if candidate
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(format!("路径不能包含上级目录组件（..）：{trimmed}"));
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if let Some(Component::Prefix(prefix)) = candidate.components().next() {
            if !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
                return Err(format!("不支持定位网络共享或设备路径：{trimmed}"));
            }
        }
    }

    let existing = if candidate.exists() {
        candidate.to_path_buf()
    } else {
        // 若会话内引用的历史文件或子目录已被重构删除，向上回退到最近存在的非盘符根祖先目录
        candidate
            .ancestors()
            .skip(1)
            .find(|ancestor| ancestor.exists() && !is_bare_filesystem_root(ancestor))
            .map(Path::to_path_buf)
            .ok_or_else(|| format!("目标路径不存在：{trimmed}"))?
    };

    let canonical = existing
        .canonicalize()
        .map_err(|e| format!("无法解析路径 {}：{e}", existing.display()))?;
    #[cfg(windows)]
    {
        let text = canonical.to_string_lossy();
        if let Some(stripped) = text.strip_prefix("\\\\?\\") {
            if !stripped.starts_with("UNC\\") {
                return Ok(PathBuf::from(stripped));
            }
        }
    }
    Ok(canonical)
}

fn validate_external_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("链接不能为空".into());
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err("链接包含非法控制字符或空白字符".into());
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty() {
            return Err(format!("链接缺少有效域名：{trimmed}"));
        }
        return Ok(trimmed.to_string());
    }
    if let Some(rest) = lower.strip_prefix("mailto:") {
        let recipient = rest.split('?').next().unwrap_or("");
        if recipient.contains('@') && !recipient.starts_with('@') && !recipient.ends_with('@') {
            return Ok(trimmed.to_string());
        }
        return Err(format!("无效的邮件链接：{trimmed}"));
    }
    Err("仅允许打开 HTTP、HTTPS 或 mailto 链接".into())
}

#[tauri::command]
async fn open_external_url(url: String) -> Result<(), String> {
    let validated = validate_external_url(&url)?;
    tauri::async_runtime::spawn_blocking(move || {
        tauri_plugin_opener::open_url(&validated, None::<&str>)
            .map_err(|error| format!("无法在浏览器中打开链接：{error}"))
    })
    .await
    .map_err(|error| format!("打开链接失败：{error}"))?
}

#[tauri::command]
async fn reveal_session_path(path: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let target = resolve_reveal_target(&path)?;
        tauri_plugin_opener::reveal_item_in_dir(&target)
            .map_err(|error| format!("无法在文件管理器中定位 {}：{error}", target.display()))
    })
    .await
    .map_err(|error| format!("定位路径失败：{error}"))?
}

#[tauri::command]
async fn save_markdown_export(
    window: tauri::WebviewWindow,
    #[allow(non_snake_case)] defaultFilename: String,
    #[allow(non_snake_case)] defaultDir: Option<String>,
    content: String,
) -> Result<Option<String>, String> {
    #[cfg(windows)]
    let owner_hwnd = window.hwnd().map(|hwnd| hwnd.0 as usize).unwrap_or(0);
    #[cfg(not(windows))]
    let owner_hwnd = {
        let _ = &window;
        0usize
    };

    tauri::async_runtime::spawn_blocking(move || {
        session_manager::export::save_markdown_with_dialog(
            owner_hwnd,
            &defaultFilename,
            defaultDir.as_deref(),
            &content,
        )
    })
    .await
    .map_err(|error| format!("导出会话失败：{error}"))?
}

/// 全量导出压缩包：前端遍历会话生成 Markdown 后，把 `(相对路径, 内容)` 条目打包成
/// zip 并弹系统保存面板。条目路径必须为 zip 内相对路径，后端会拒绝越界（`..`）与绝对路径。
#[tauri::command]
async fn save_zip_export(
    window: tauri::WebviewWindow,
    #[allow(non_snake_case)] defaultFilename: String,
    #[allow(non_snake_case)] defaultDir: Option<String>,
    entries: Vec<session_manager::archive::ArchiveEntry>,
) -> Result<Option<String>, String> {
    #[cfg(windows)]
    let owner_hwnd = window.hwnd().map(|hwnd| hwnd.0 as usize).unwrap_or(0);
    #[cfg(not(windows))]
    let owner_hwnd = {
        let _ = &window;
        0usize
    };

    tauri::async_runtime::spawn_blocking(move || {
        session_manager::archive::save_zip_with_dialog(
            owner_hwnd,
            &defaultFilename,
            defaultDir.as_deref(),
            &entries,
        )
    })
    .await
    .map_err(|error| format!("导出压缩包失败：{error}"))?
}

/// 生成指定会话的结构化元数据标签（M2，无需模型）。
#[tauri::command]
async fn get_session_tags(
    meta: session_manager::SessionMeta,
) -> Result<session_manager::tagging::SessionTags, String> {
    Ok(session_manager::tagging::SessionTags::from_meta(&meta))
}

/// 读取模型配置（M1）。文件不存在时返回默认空配置。
#[tauri::command]
async fn list_model_settings() -> Result<session_manager::llm::ModelSettings, String> {
    session_manager::llm::load_settings()
}

/// 保存模型配置（M1）。原子写盘，`api_key` 仅存本地配置文件。
#[tauri::command]
async fn save_model_settings(settings: session_manager::llm::ModelSettings) -> Result<(), String> {
    session_manager::llm::save_settings(&settings)
}

/// 测试模型连接：发一条极短消息验证端点与密钥，返回回复文本。
#[tauri::command]
async fn ping_model(config: session_manager::llm::ModelConfig) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || session_manager::llm::ping(&config))
        .await
        .map_err(|error| format!("测试模型连接失败：{error}"))?
}

/// 对一条会话做语义打标（M3），需模型配置且已显式启用。
#[tauri::command]
async fn tag_session_with_model(
    meta: session_manager::SessionMeta,
) -> Result<session_manager::tagging_pipeline::TagOutcome, String> {
    let config = require_tagging_model()?;
    tauri::async_runtime::spawn_blocking(move || {
        session_manager::tagging_pipeline::tag_session(&meta, &config)
    })
    .await
    .map_err(|error| format!("打标失败：{error}"))
}

/// 批量语义打标（M3）。逐条调用模型，进度经 `onProgress` 回调。
#[tauri::command]
async fn tag_sessions_with_model(
    metas: Vec<session_manager::SessionMeta>,
) -> Result<Vec<session_manager::tagging_pipeline::TagOutcome>, String> {
    let config = require_tagging_model()?;
    tauri::async_runtime::spawn_blocking(move || {
        let mut outcomes = Vec::with_capacity(metas.len());
        for meta in &metas {
            outcomes.push(session_manager::tagging_pipeline::tag_session(
                meta, &config,
            ));
        }
        outcomes
    })
    .await
    .map_err(|error| format!("批量打标失败：{error}"))
}

/// 取当前启用的打标模型；未配置或未启用则报错（默认关闭，显式授权后才可用）。
fn require_tagging_model() -> Result<session_manager::llm::ModelConfig, String> {
    let settings = session_manager::llm::load_settings()?;
    if !settings.tagging_enabled {
        return Err("语义打标未启用：请先在设置中开启并配置模型".into());
    }
    let index = settings
        .tagging_model_index
        .ok_or_else(|| "未选择打标使用的模型".to_string())?;
    let config = settings
        .models
        .get(index)
        .ok_or_else(|| "打标模型配置不存在".to_string())?
        .clone();
    Ok(config)
}

fn require_evolution_model() -> Result<session_manager::llm::ModelConfig, String> {
    let settings = session_manager::llm::load_settings()?;
    if !settings.evolution_enabled {
        return Err("本地自进化未启用：请先在模型配置中显式开启".into());
    }
    let index = settings
        .evolution_model_index
        .ok_or_else(|| "未选择自进化使用的模型".to_string())?;
    settings
        .models
        .get(index)
        .cloned()
        .ok_or_else(|| "自进化模型配置不存在".into())
}

#[tauri::command]
async fn get_evolution_overview() -> Result<session_manager::evolution::EvolutionOverview, String> {
    tauri::async_runtime::spawn_blocking(session_manager::evolution::overview)
        .await
        .map_err(|error| format!("读取本地记忆失败：{error}"))?
}

#[tauri::command]
async fn evolve_sessions(
    metas: Vec<session_manager::SessionMeta>,
    #[allow(non_snake_case)] onProgress: tauri::ipc::Channel<
        session_manager::evolution::EvolutionProgress,
    >,
) -> Result<Vec<session_manager::evolution::TagOutcomeLike>, String> {
    let config = require_evolution_model()?;
    tauri::async_runtime::spawn_blocking(move || {
        session_manager::evolution::evolve_sessions(&metas, &config, |status| {
            let _ = onProgress.send(status);
        })
    })
    .await
    .map_err(|error| format!("会话提炼失败：{error}"))?
}

#[tauri::command]
async fn ask_evolved_memory(
    question: String,
    capture: bool,
) -> Result<session_manager::evolution::AskOutcome, String> {
    let config = require_evolution_model()?;
    tauri::async_runtime::spawn_blocking(move || {
        session_manager::evolution::ask(&question, &config, capture)
    })
    .await
    .map_err(|error| format!("经验问答失败：{error}"))?
}

#[tauri::command]
async fn delete_evolution_asset(key: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || session_manager::evolution::delete_asset(&key))
        .await
        .map_err(|error| format!("删除本地记忆失败：{error}"))?
}

#[tauri::command]
async fn preview_memory_export() -> Result<session_manager::evolution::ExportPreview, String> {
    tauri::async_runtime::spawn_blocking(session_manager::evolution::export_preview)
        .await
        .map_err(|error| format!("生成记忆预览失败：{error}"))?
}

#[tauri::command]
async fn export_evolved_memory(
    target: String,
    project_dir: Option<String>,
) -> Result<session_manager::evolution::ExportOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let target = session_manager::evolution::ExportTarget::parse(&target)?;
        session_manager::evolution::export_memory(target, project_dir.as_deref())
    })
    .await
    .map_err(|error| format!("导出本地记忆失败：{error}"))?
}

#[tauri::command]
async fn list_prune_candidates() -> Result<Vec<session_manager::evolution::MemoryAsset>, String> {
    tauri::async_runtime::spawn_blocking(session_manager::evolution::prune_candidates)
        .await
        .map_err(|error| format!("读取待淘汰记忆失败：{error}"))?
}

/// 需求5：列出待确认的增量更新。
#[tauri::command]
async fn list_pending_updates() -> Result<Vec<session_manager::evolution::PendingUpdate>, String> {
    tauri::async_runtime::spawn_blocking(session_manager::evolution::list_pending_updates)
        .await
        .map_err(|error| format!("读取待确认更新失败：{error}"))?
}

/// 需求5：确认指定增量更新，写回资产并记录版本历史。
#[tauri::command]
async fn confirm_evolution_updates(
    ids: Vec<String>,
) -> Result<session_manager::evolution::ConfirmOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || session_manager::evolution::confirm_updates(&ids))
        .await
        .map_err(|error| format!("确认增量更新失败：{error}"))?
}

/// 需求5：拒绝指定增量更新，不动已落地资产。
#[tauri::command]
async fn reject_evolution_updates(
    ids: Vec<String>,
) -> Result<session_manager::evolution::ConfirmOutcome, String> {
    tauri::async_runtime::spawn_blocking(move || session_manager::evolution::reject_updates(&ids))
        .await
        .map_err(|error| format!("拒绝增量更新失败：{error}"))?
}

/// 需求5：查看某条资产的版本演进历史。
#[tauri::command]
async fn evolution_asset_history(
    key: String,
) -> Result<Vec<session_manager::evolution::PendingUpdate>, String> {
    tauri::async_runtime::spawn_blocking(move || session_manager::evolution::asset_history(&key))
        .await
        .map_err(|error| format!("读取版本历史失败：{error}"))?
}

#[tauri::command]
fn set_window_theme(window: tauri::Window, theme: String) -> Result<(), String> {
    let theme = match theme.as_str() {
        "light" => Some(Theme::Light),
        "dark" => Some(Theme::Dark),
        "system" => None,
        _ => return Err(format!("不支持的主题：{theme}")),
    };
    window
        .set_theme(theme)
        .map_err(|error| format!("切换窗口主题失败：{error}"))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut builder = tauri::Builder::default();

    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.iter().any(|arg| arg == "--quit") {
                app.exit(0);
            } else {
                tray::show_main_window(app);
            }
        }));
    }

    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(
            tauri_plugin_window_state::Builder::default()
                // 自绘标题栏（decorations: false）不允许被状态恢复覆盖：
                // ALL 包含 DECORATIONS，会把旧存档的"有边框"状态还原回来
                .with_state_flags(
                    tauri_plugin_window_state::StateFlags::all()
                        .difference(tauri_plugin_window_state::StateFlags::DECORATIONS),
                )
                .build(),
        )
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
                #[cfg(target_os = "windows")]
                let _ = window.set_skip_taskbar(true);
            }
        })
        .setup(|app| {
            if std::env::args().any(|arg| arg == "--quit") {
                app.handle().exit(0);
                return Ok(());
            }
            // 启动时加载探索功能保存的 descriptor；配置损坏不应阻止应用打开。
            if let Err(error) = session_manager::providers::custom::load_config() {
                eprintln!("加载自定义 Agent 配置失败：{error}");
            }
            let menu = tray::create_tray_menu(app.handle())?;
            let mut tray_builder = TrayIconBuilder::with_id(tray::TRAY_ID)
                .tooltip("Agent会话管理")
                .menu(&menu)
                .on_menu_event(|app, event| {
                    tray::handle_tray_menu_event(app, &event.id.0);
                })
                .show_menu_on_left_click(true);
            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            tray_builder.build(app)?;
            tray::show_main_window(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_sessions,
            get_session_messages,
            get_message_content,
            stream_session_messages,
            get_session_block_content,
            get_session_image,
            search_session_messages,
            delete_session,
            delete_sessions,
            get_pi_session_discovery,
            probe_agent_source,
            list_custom_sources,
            save_custom_source,
            remove_custom_source,
            sync_session_index,
            search_session_content,
            cancel_session_content_search,
            clear_session_index,
            open_external_url,
            reveal_session_path,
            save_markdown_export,
            save_zip_export,
            get_session_tags,
            list_model_settings,
            save_model_settings,
            ping_model,
            tag_session_with_model,
            tag_sessions_with_model,
            get_evolution_overview,
            evolve_sessions,
            ask_evolved_memory,
            delete_evolution_asset,
            preview_memory_export,
            export_evolved_memory,
            list_prune_candidates,
            list_pending_updates,
            confirm_evolution_updates,
            reject_evolution_updates,
            evolution_asset_history,
            set_window_theme,
        ])
        .run(tauri::generate_context!())
        .expect("Agent会话管理启动失败");
}

#[cfg(test)]
mod lib_tests {
    use super::*;

    #[test]
    fn validates_external_urls_strictly() {
        assert_eq!(
            validate_external_url("https://github.com/farion1231/cc-switch/pull/128").unwrap(),
            "https://github.com/farion1231/cc-switch/pull/128"
        );
        assert_eq!(
            validate_external_url("http://localhost:3000/docs").unwrap(),
            "http://localhost:3000/docs"
        );
        assert_eq!(
            validate_external_url("mailto:dev@example.com").unwrap(),
            "mailto:dev@example.com"
        );
        assert!(validate_external_url("javascript:alert(1)").is_err());
        assert!(validate_external_url("file:///C:/Windows/System32/cmd.exe").is_err());
        assert!(validate_external_url("https://").is_err());
        assert!(validate_external_url("https://example.com/bad path").is_err());
    }

    #[test]
    fn resolve_reveal_target_supports_tilde_line_suffix_and_deleted_nested_files() {
        let temp = tempfile::tempdir().expect("tempdir");
        let existing_file = temp.path().join("src").join("auth.ts");
        std::fs::create_dir_all(existing_file.parent().unwrap()).unwrap();
        std::fs::write(&existing_file, "export const ok = 1;").unwrap();

        let with_line = format!("{}:42:9", existing_file.display());
        assert_eq!(
            resolve_reveal_target(&with_line).unwrap(),
            resolve_reveal_target(&existing_file.to_string_lossy()).unwrap()
        );

        let deleted_deep = temp
            .path()
            .join("src")
            .join("removed_subdir")
            .join("gone_leaf")
            .join("old.ts");
        assert_eq!(
            resolve_reveal_target(&deleted_deep.to_string_lossy()).unwrap(),
            resolve_reveal_target(&temp.path().join("src").to_string_lossy()).unwrap()
        );

        if let Some(home) = dirs::home_dir().filter(|p| p.exists()) {
            let resolved_home = resolve_reveal_target("~/__nonexistent_asm_probe__.md").unwrap();
            assert_eq!(
                resolved_home,
                resolve_reveal_target(&home.to_string_lossy()).unwrap()
            );
        }
    }
}
