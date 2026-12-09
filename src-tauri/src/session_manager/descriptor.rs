//! 第三方 Agent 会话源的声明式描述（descriptor）。
//!
//! descriptor 由「探索/探测」功能自动生成，描述某个目录下会话数据的
//! 布局与字段映射，供通用解析器 `providers/custom.rs` 使用。
//! 默认只读，仅记录「如何读取」；用户显式开启 `writable` 后，才允许在管理器中删除该来源的会话。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 会话数据的物理布局。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceLayout {
    /// 一个目录里多个 `.json` 文件，每个文件是一段完整会话（含 messages 数组）。
    JsonFiles,
    /// 一个目录里多个 `.jsonl` 文件，每行是一条消息或事件。
    JsonlFiles,
    /// 单个 SQLite 数据库，会话与消息存于表中。
    Sqlite,
}

/// 字段映射：把源数据的键名映射到统一模型。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FieldMap {
    /// 消息角色字段。
    pub role: Option<String>,
    /// 消息正文字段。
    pub content: Option<String>,
    /// 消息时间字段。
    pub timestamp: Option<String>,
    /// 消息 ID 字段。
    pub message_id: Option<String>,
    /// 会话标题字段。
    pub title: Option<String>,
    /// 会话创建时间字段。
    pub created_at: Option<String>,
    /// 会话更新时间字段。
    pub updated_at: Option<String>,
    /// 消息数组所在的键（JSON 会话文件用）。
    pub messages_key: Option<String>,
}

/// SQLite 布局专用：会话表与消息表。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SqliteMap {
    /// 会话表名。
    pub conversation_table: Option<String>,
    /// 会话 ID 列。
    pub conversation_id_column: Option<String>,
    /// 会话标题列。
    pub title_column: Option<String>,
    /// 会话更新时间列。
    pub updated_column: Option<String>,
    /// 消息表名。
    pub message_table: Option<String>,
    /// 消息所属会话的外键列。
    pub message_ref_column: Option<String>,
    /// 消息表的时间列（若无则用会话表时间）。
    pub message_time_column: Option<String>,
}

/// 一个已配置第三方会话源的完整描述。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomSource {
    /// 稳定标识，由组件名规范化而来，作为 provider_id。
    pub id: String,
    /// 显示名称。
    pub name: String,
    /// 会话数据根目录（绝对路径）。
    pub root: String,
    /// 物理布局。
    pub layout: SourceLayout,
    /// 字段映射。
    pub fields: FieldMap,
    /// SQLite 专用映射。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sqlite: Option<SqliteMap>,
    /// 探测置信度（0-100），供 UI 提示用户核对。
    pub confidence: u8,
    /// 是否启用（用户可在 UI 关闭而不删除）。
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 是否为可写来源：开启后允许在本管理器中删除该来源的会话。
    /// 默认 false，旧配置自动按只读处理。
    #[serde(default)]
    pub writable: bool,
}

fn default_true() -> bool {
    true
}

impl CustomSource {
    pub fn root_path(&self) -> PathBuf {
        PathBuf::from(&self.root)
    }
}

/// 探测结果（尚未保存为 CustomSource）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeReport {
    /// 探测到的路径。
    pub path: String,
    /// 基于路径与内容推断的名称。
    pub suggested_name: String,
    /// 建议的 provider_id。
    pub suggested_id: String,
    /// 布局。
    pub layout: SourceLayout,
    /// 字段映射。
    pub fields: FieldMap,
    /// SQLite 专用映射。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sqlite: Option<SqliteMap>,
    /// 置信度（0-100）。
    pub confidence: u8,
    /// 找到的会话/消息文件数量。
    pub sample_count: usize,
    /// 消息样本数量（用于判断解析是否真的可行）。
    pub message_count: usize,
    /// 探测理由与提示（中文，直接展示给用户）。
    pub notes: Vec<String>,
    /// 是否可用（置信度足够且能解析出消息）。
    pub viable: bool,
}

/// 配置文件：所有已保存的第三方源。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomSourceConfig {
    pub sources: Vec<CustomSource>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_custom_source() {
        let source = CustomSource {
            id: "my-agent".to_string(),
            name: "My Agent".to_string(),
            root: "/tmp/data".to_string(),
            layout: SourceLayout::JsonlFiles,
            fields: FieldMap {
                role: Some("role".to_string()),
                content: Some("content".to_string()),
                ..Default::default()
            },
            sqlite: None,
            confidence: 80,
            enabled: true,
            writable: false,
        };
        let json = serde_json::to_string(&source).unwrap();
        let back: CustomSource = serde_json::from_str(&json).unwrap();
        assert_eq!(source, back);
    }

    #[test]
    fn config_default_has_no_sources() {
        let config: CustomSourceConfig = serde_json::from_str("{}").unwrap();
        assert!(config.sources.is_empty());
    }
}
