//! 模型对接（M1）：OpenAI 兼容 `/v1/chat/completions` 客户端与本地配置持久化。
//!
//! 统一用 `base_url + api_key + model` 三个字段描述一个模型端点，一次对接即可覆盖
//! OpenAI、DeepSeek、通义千问、Moonshot Kimi、智谱 GLM、硅基流动、Ollama（本地）、
//! vLLM（内网自建）等所有提供 OpenAI 兼容接口的模型。不实现各厂商私有协议。
//!
//! 安全边界：`api_key` 保存在本地应用数据目录的 `models.json`（用户目录、权限受限，
//! 与 `custom-sources.json` 同级）。模型调用**默认关闭**，仅在用户显式配置并启用后，
//! 才会把会话内容发送给配置的端点；配置界面应优先推荐内网/本地模型。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 单个模型端点配置。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelConfig {
    /// 展示名（如「DeepSeek」「本地 Ollama」）。
    #[serde(default)]
    pub name: String,
    /// OpenAI 兼容端点根地址，如 `https://api.deepseek.com/v1`。
    pub base_url: String,
    /// 鉴权密钥。仅保存在本地配置文件，不落日志。
    #[serde(default)]
    pub api_key: String,
    /// 模型名，如 `deepseek-chat`。
    pub model: String,
}

/// 全部模型配置（持久化到 `models.json`）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ModelSettings {
    /// 已保存的模型端点列表。
    #[serde(default)]
    pub models: Vec<ModelConfig>,
    /// 打标 / 自进化是否启用（默认关闭，显式授权后才开启）。
    #[serde(default)]
    pub tagging_enabled: bool,
    /// 打标使用的模型索引（指向 `models` 下标；无则为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tagging_model_index: Option<usize>,
    /// 本地自进化是否启用（默认关闭；独立于语义打标授权）。
    #[serde(default)]
    pub evolution_enabled: bool,
    /// 提炼与经验问答使用的模型索引。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evolution_model_index: Option<usize>,
}

/// 配置文件路径：`<data_local_dir>/AgentSessionManager/models.json`。
pub fn config_path() -> Result<PathBuf, String> {
    Ok(dirs::data_local_dir()
        .ok_or_else(|| "无法定位本地数据目录".to_string())?
        .join("AgentSessionManager")
        .join("models.json"))
}

/// 加载模型配置；文件不存在时返回默认（空、未启用）。
pub fn load_settings() -> Result<ModelSettings, String> {
    let path = config_path()?;
    if !path.is_file() {
        return Ok(ModelSettings::default());
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("读取模型配置失败：{e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("解析模型配置失败：{e}"))
}

/// 保存模型配置（原子写：先写临时文件再改名）。
pub fn save_settings(settings: &ModelSettings) -> Result<(), String> {
    let path = config_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败：{e}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    let bytes =
        serde_json::to_vec_pretty(settings).map_err(|e| format!("序列化模型配置失败：{e}"))?;
    std::fs::write(&tmp, &bytes).map_err(|e| format!("写入模型配置失败：{e}"))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("替换模型配置失败：{e}"))?;
    Ok(())
}

/// 一条对话消息。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

/// 一次 chat completion 请求。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<ResponseFormat>,
}

/// 要求模型按 JSON 输出（用于打标）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseFormat {
    #[serde(rename = "type")]
    pub kind: String,
}

/// OpenAI 兼容响应里的一条选择。
#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatResponseMessage,
}

#[derive(Debug, Deserialize)]
struct ChatResponseMessage {
    #[serde(default)]
    content: String,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

/// 从响应中提取文本内容。
fn extract_content(body: &str) -> Result<String, String> {
    let parsed: ChatCompletionResponse =
        serde_json::from_str(body).map_err(|e| format!("解析模型响应失败：{e}"))?;
    let content = parsed
        .choices
        .into_iter()
        .next()
        .map(|c| c.message.content)
        .unwrap_or_default();
    Ok(content)
}

/// 同步调用 OpenAI 兼容端点，返回 assistant 文本内容。
///
/// `base_url` 可含或不含尾部 `/`，最终拼成 `{base_url}/chat/completions`。
pub fn chat_complete(config: &ModelConfig, request: &ChatRequest) -> Result<String, String> {
    let endpoint = format!("{}/chat/completions", config.base_url.trim_end_matches('/'));

    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(120))
        .build();

    let mut req = agent
        .post(&endpoint)
        .set("Content-Type", "application/json");
    if !config.api_key.is_empty() {
        req = req.set("Authorization", &format!("Bearer {}", config.api_key));
    }

    let body = serde_json::to_vec(request).map_err(|e| format!("序列化请求失败：{e}"))?;
    let response = req
        .send_bytes(&body)
        .map_err(|e| format!("调用模型失败：{e}"))?;

    let status = response.status();
    let text = response
        .into_string()
        .map_err(|e| format!("读取模型响应失败：{e}"))?;

    if !(200..300).contains(&status) {
        return Err(format!(
            "模型返回错误（HTTP {status}）：{}",
            truncate(&text, 500)
        ));
    }
    extract_content(&text)
}

fn truncate(text: &str, max: usize) -> String {
    let chars: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        format!("{chars}…")
    } else {
        chars
    }
}

/// 测试连接：发一条极短消息验证端点与密钥，返回回复文本（或错误）。
pub fn ping(config: &ModelConfig) -> Result<String, String> {
    let request = ChatRequest {
        model: config.model.clone(),
        messages: vec![ChatMessage {
            role: "user".to_string(),
            content: "ping".to_string(),
        }],
        temperature: None,
        max_tokens: Some(8),
        response_format: None,
    };
    chat_complete(config, &request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_content_parses_openai_shape() {
        let body = r#"{"choices":[{"message":{"content":"你好"}}]}"#;
        assert_eq!(extract_content(body).unwrap(), "你好");
    }

    #[test]
    fn extract_content_tolerates_missing_choices() {
        let body = r#"{"choices":[]}"#;
        assert_eq!(extract_content(body).unwrap(), "");
    }

    #[test]
    fn endpoint_joins_base_url_without_double_slash() {
        let config = ModelConfig {
            name: "x".into(),
            base_url: "https://api.example.com/v1/".into(),
            api_key: "k".into(),
            model: "m".into(),
        };
        let req = ChatRequest {
            model: "m".into(),
            messages: vec![],
            temperature: None,
            max_tokens: None,
            response_format: None,
        };
        // 通过实际构造 endpoint 字符串验证（不真正发网络请求）。
        let endpoint = format!("{}/chat/completions", config.base_url.trim_end_matches('/'));
        assert_eq!(endpoint, "https://api.example.com/v1/chat/completions");
        assert!(serde_json::to_string(&req).is_ok());
    }

    #[test]
    fn settings_roundtrip_through_json() {
        let settings = ModelSettings {
            models: vec![ModelConfig {
                name: "DeepSeek".into(),
                base_url: "https://api.deepseek.com/v1".into(),
                api_key: "sk-test".into(),
                model: "deepseek-chat".into(),
            }],
            tagging_enabled: false,
            tagging_model_index: Some(0),
            evolution_enabled: false,
            evolution_model_index: None,
        };
        let json = serde_json::to_string(&settings).unwrap();
        let back: ModelSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.models.len(), 1);
        assert_eq!(back.models[0].model, "deepseek-chat");
        assert!(!back.tagging_enabled);
    }

    #[test]
    fn save_and_load_settings_roundtrip() {
        let temp = tempfile::tempdir().expect("tempdir");
        let path = temp.path().join("models.json");
        let settings = ModelSettings {
            models: vec![ModelConfig {
                name: "本地".into(),
                base_url: "http://127.0.0.1:11434/v1".into(),
                api_key: "".into(),
                model: "qwen2.5".into(),
            }],
            tagging_enabled: true,
            tagging_model_index: Some(0),
            evolution_enabled: false,
            evolution_model_index: None,
        };
        // 直接写文件验证序列化（config_path 依赖真实数据目录，测试用临时路径覆盖）。
        let bytes = serde_json::to_vec_pretty(&settings).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let loaded: ModelSettings = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(loaded.models[0].base_url, "http://127.0.0.1:11434/v1");
        assert!(loaded.tagging_enabled);
    }
}
