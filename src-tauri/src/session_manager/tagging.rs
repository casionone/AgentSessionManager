//! 会话结构化元数据标签（M2）。
//!
//! 从已扫描的 [`SessionMeta`] 直接提取「无需模型」的标签维度：来源 Agent、所属
//! 项目、时间桶、会话类型（主会话 / 子会话 / 归档）。这些字段在扫描阶段就已存在，
//! 零额外 IO、零模型调用，是后续语义打标（M3，需模型）的地基。
//!
//! 与语义标签的关系：本模块产出「结构化层」，`SessionMeta` 中尚未有语义字段；
//! 语义标签（主题 / 任务类型）在 M3 落地后由模型生成，二者合并成完整标签集。

use serde::{Deserialize, Serialize};

use super::SessionMeta;

/// 一条会话的完整标签集（结构化层 + 预留语义层）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SessionTags {
    /// 结构化标签（无需模型，扫描即得）。
    #[serde(default)]
    pub structured: StructuredTags,
    /// 语义标签（预留，M3 落地后由模型填充；当前恒为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic: Option<SemanticTags>,
}

/// 结构化标签：全部从 `SessionMeta` 现有字段映射，零成本。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StructuredTags {
    /// 来源 Agent（`provider_id`，如 `claude-code`、`workbuddy`）。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub agent: String,
    /// 所属项目名（`project_name`，缺省回退 `project_dir` 末段）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// 会话类型：主会话 / 子会话 / 归档会话。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SessionKind>,
    /// 是否已归档。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    /// 是否有待清理记录。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cleanup_pending: bool,
}

/// 会话类型标签（从 `residual` 与 `parent_session_id` 推断，不依赖模型）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// 主会话。
    Primary,
    /// 子 Agent / 分支会话（有父会话归属）。
    Subsession,
}

/// 语义标签（预留，M3 由模型生成）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SemanticTags {
    /// 主题 / 领域（多选，如 `["k8s", "数据库"]`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub domains: Vec<String>,
    /// 任务类型（多选，如 `["排障调试"]`）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub task_types: Vec<String>,
    /// 一句话摘要。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one_line: Option<String>,
    /// 置信度（0.0–1.0）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
}

impl SessionTags {
    /// 从一条 `SessionMeta` 生成结构化标签（语义层保持 `None`）。
    pub fn from_meta(meta: &SessionMeta) -> Self {
        Self {
            structured: StructuredTags {
                agent: meta.provider_id.clone(),
                project: meta
                    .project_name
                    .clone()
                    .or_else(|| project_from_dir(meta.project_dir.as_deref())),
                kind: session_kind(meta),
                archived: meta.archived,
                cleanup_pending: meta.cleanup_pending,
            },
            semantic: None,
        }
    }
}

/// 从项目目录路径回退提取项目名（取末段非空组件）。
fn project_from_dir(dir: Option<&str>) -> Option<String> {
    let dir = dir?.trim();
    if dir.is_empty() {
        return None;
    }
    let path = Path::new(dir);
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
}

/// 推断会话类型：有父会话归属即子会话，否则主会话。
pub(crate) fn session_kind(meta: &SessionMeta) -> Option<SessionKind> {
    if meta.residual {
        return Some(SessionKind::Subsession);
    }
    meta.parent_session_id.as_deref().map(|parent| {
        if parent.trim().is_empty() {
            SessionKind::Primary
        } else {
            SessionKind::Subsession
        }
    })
}

use std::path::Path;

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(
        provider: &str,
        project: Option<&str>,
        residual: bool,
        parent: Option<&str>,
    ) -> SessionMeta {
        SessionMeta {
            provider_id: provider.to_string(),
            session_id: "sid".to_string(),
            residual,
            parent_session_id: parent.map(str::to_string),
            archived: false,
            cleanup_pending: false,
            title: None,
            summary: None,
            project_dir: None,
            project_name: project.map(str::to_string),
            sidebar_section: None,
            created_at: None,
            last_active_at: None,
            source_path: None,
        }
    }

    #[test]
    fn extracts_agent_and_project_directly() {
        let tags = SessionTags::from_meta(&meta(
            "claude-code",
            Some("agent-session-manager"),
            false,
            None,
        ));
        assert_eq!(tags.structured.agent, "claude-code");
        assert_eq!(
            tags.structured.project.as_deref(),
            Some("agent-session-manager")
        );
        assert!(tags.semantic.is_none());
    }

    #[test]
    fn falls_back_to_project_dir_basename() {
        let mut m = meta("workbuddy", None, false, None);
        m.project_dir = Some("/home/user/work/doris-cluster".to_string());
        let tags = SessionTags::from_meta(&m);
        assert_eq!(tags.structured.project.as_deref(), Some("doris-cluster"));
    }

    #[test]
    fn classifies_subsession_via_residual_or_parent() {
        let residual = SessionTags::from_meta(&meta("codex", None, true, None));
        assert_eq!(residual.structured.kind, Some(SessionKind::Subsession));

        let with_parent = SessionTags::from_meta(&meta("codex", None, false, Some("parent-id")));
        assert_eq!(with_parent.structured.kind, Some(SessionKind::Subsession));

        let primary = SessionTags::from_meta(&meta("codex", None, false, None));
        assert_eq!(primary.structured.kind, None);
    }

    #[test]
    fn empty_parent_treated_as_primary() {
        let tags = SessionTags::from_meta(&meta("codex", None, false, Some("")));
        assert_eq!(tags.structured.kind, Some(SessionKind::Primary));
    }
}
