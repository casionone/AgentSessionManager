//! 会话语义打标流水线（M3）。
//!
//! 依赖 M1 的模型配置：读取会话正文 → 调用配置的模型 → 生成语义标签
//! （主题 / 任务类型 / 一句话摘要），合并进 [`super::tagging::SessionTags`]。
//!
//! 关键约束：
//! - **默认关闭**：仅当 [`super::llm::ModelSettings::tagging_enabled`] 为真、且配置了
//!   模型时才会把会话内容发送给模型端点；
//! - 正文按 token 预算截断，避免超长思维链塞爆上下文；
//! - 模型输出要求严格 JSON，解析失败则该会话跳过并计数，不阻塞整体。

use serde::Serialize;

use super::llm::{self, ChatMessage, ChatRequest, ModelConfig, ResponseFormat};
use super::tagging::{SemanticTags, SessionTags};
use super::SessionMeta;

/// 单条会话正文抽取的最大字符数（粗略 token 预算，约 6–8k token）。
const MAX_CONTENT_CHARS: usize = 24_000;

/// 打标用的 system prompt：约束输出为严格 JSON。
const TAGGING_SYSTEM_PROMPT: &str = r#"你是会话分类助手。根据给定的 AI 编码会话正文，判断其主题领域、任务类型，并给出一句话摘要。

请严格输出如下 JSON（不要输出任何 JSON 以外的文字）：
{
  "domains": ["主题领域，如 k8s/数据库/前端/安全/网络/性能/部署/其他，可多选"],
  "taskTypes": ["任务类型，如 排障调试/功能开发/方案设计/代码重构/知识问答/配置部署/其他，可多选"],
  "oneLine": "一句话中文摘要，不超过 40 字"
}

领域与任务类型从给定集合中选择；无法判断时用「其他」。"#;

/// 从会话正文构造打标消息（正文截断到预算内）。
fn build_tagging_messages(title: &str, content: &str) -> Vec<ChatMessage> {
    let mut trimmed: String = content.chars().take(MAX_CONTENT_CHARS).collect();
    if content.chars().count() > MAX_CONTENT_CHARS {
        trimmed.push_str("\n\n[正文过长已截断]");
    }
    vec![
        ChatMessage {
            role: "system".to_string(),
            content: TAGGING_SYSTEM_PROMPT.to_string(),
        },
        ChatMessage {
            role: "user".to_string(),
            content: format!("会话标题：{}\n\n会话正文：\n{}", title, trimmed),
        },
    ]
}

/// 解析模型返回的 JSON 为 `SemanticTags`。
fn parse_semantic_tags(text: &str) -> Option<SemanticTags> {
    // 容错：模型可能包在 ```json ... ``` 里，或前后有杂文。
    let candidate = text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    let value: serde_json::Value = serde_json::from_str(candidate).ok()?;
    Some(SemanticTags {
        domains: string_array(&value, "domains"),
        task_types: string_array(&value, "taskTypes"),
        one_line: value
            .get("oneLine")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .filter(|s| !s.is_empty()),
        confidence: None,
    })
}

fn string_array(value: &serde_json::Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 从一条会话正文提取语义标签（失败返回 `Err`，由调用方决定跳过）。
fn infer_semantic(
    config: &ModelConfig,
    title: &str,
    content: &str,
) -> Result<SemanticTags, String> {
    if content.trim().is_empty() {
        return Err("会话正文为空".into());
    }
    let request = ChatRequest {
        model: config.model.clone(),
        messages: build_tagging_messages(title, content),
        temperature: config.temperature,
        max_tokens: Some(300),
        response_format: Some(ResponseFormat {
            kind: "json_object".to_string(),
        }),
    };
    let text = llm::chat_complete(config, &request)?;
    parse_semantic_tags(&text).ok_or_else(|| "模型输出不是有效 JSON".to_string())
}

/// 读取会话正文（复用在读缓存的解析路径，抽取纯对话文本）。
fn read_session_content(meta: &SessionMeta) -> Result<String, String> {
    let provider_id = meta.provider_id.as_str();
    let source_path = meta
        .source_path
        .as_deref()
        .ok_or_else(|| "会话缺少来源路径".to_string())?;
    let transcript = super::load_transcript(provider_id, source_path)?;
    let mut parts = Vec::new();
    for message in &transcript.messages {
        let text = super::model::searchable_text(message);
        if !text.trim().is_empty() {
            parts.push(text);
        }
    }
    Ok(parts.join("\n\n"))
}

/// 单条会话打标结果。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagOutcome {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<SessionTags>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 对一条 `SessionMeta` 打标，返回带语义标签的完整 `SessionTags`。
/// 读取或推理失败返回 `Err`（语义层保持 `None`）。
pub fn tag_session(meta: &SessionMeta, config: &ModelConfig) -> TagOutcome {
    let mut tags = SessionTags::from_meta(meta);
    let title = meta.title.clone().unwrap_or_default();
    match read_session_content(meta).and_then(|content| infer_semantic(config, &title, &content)) {
        Ok(semantic) => {
            tags.semantic = Some(semantic);
            TagOutcome {
                session_id: meta.session_id.clone(),
                tags: Some(tags),
                error: None,
            }
        }
        Err(e) => TagOutcome {
            session_id: meta.session_id.clone(),
            tags: Some(tags),
            error: Some(e),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_semantic_tags_handles_plain_json() {
        let text = r#"{"domains":["k8s","数据库"],"taskTypes":["排障调试"],"oneLine":"排查 Doris 集群 OOM"}"#;
        let tags = parse_semantic_tags(text).unwrap();
        assert_eq!(tags.domains, vec!["k8s", "数据库"]);
        assert_eq!(tags.task_types, vec!["排障调试"]);
        assert_eq!(tags.one_line.as_deref(), Some("排查 Doris 集群 OOM"));
    }

    #[test]
    fn parse_semantic_tags_strips_code_fence() {
        let text =
            "```json\n{\"domains\":[\"前端\"],\"taskTypes\":[\"功能开发\"],\"oneLine\":\"x\"}\n```";
        let tags = parse_semantic_tags(text).unwrap();
        assert_eq!(tags.domains, vec!["前端"]);
    }

    #[test]
    fn parse_semantic_tags_returns_none_on_garbage() {
        assert!(parse_semantic_tags("这不是 JSON").is_none());
    }

    #[test]
    fn tagging_messages_truncate_content_to_budget() {
        let long = "字".repeat(MAX_CONTENT_CHARS + 500);
        let messages = build_tagging_messages("t", &long);
        let user = messages.last().unwrap();
        assert!(user.content.chars().count() < MAX_CONTENT_CHARS + 100);
        assert!(user.content.contains("已截断"));
    }

    /// 诊断用：扫描本机真实会话并走完整打标路径，验证端到端可用。
    /// `cargo test --lib diagnostic_real_session -- --ignored --nocapture`
    #[test]
    #[ignore = "需要真实模型配置与会话文件，仅用于本地诊断"]
    fn diagnostic_real_session_tag_end_to_end() {
        let settings = llm::load_settings().expect("应能读取 models.json");
        let config = settings
            .models
            .get(settings.tagging_model_index.unwrap_or(0))
            .expect("应存在模型配置")
            .clone();

        let metas = crate::session_manager::scan_sessions();
        let meta = metas
            .iter()
            .find(|m| {
                m.source_path
                    .as_deref()
                    .map(|p| p.ends_with(".jsonl"))
                    .unwrap_or(false)
            })
            .expect("应能找到真实会话");
        println!("[diag] session = {:?}", meta.session_id);
        println!("[diag] source  = {:?}", meta.source_path);
        println!("[diag] provider = {}", meta.provider_id);

        let outcome = tag_session(meta, &config);
        match outcome.error {
            Some(e) => println!("[diag] ERR -> {e}"),
            None => println!("[diag] OK  -> {:?}", outcome.tags.and_then(|t| t.semantic)),
        }
    }

    #[test]
    fn infer_semantic_rejects_empty_content() {
        let config = ModelConfig {
            name: "x".into(),
            base_url: "http://x".into(),
            api_key: "".into(),
            model: "m".into(),
            temperature: None,
        };
        assert!(infer_semantic(&config, "t", "").is_err());
    }
}
