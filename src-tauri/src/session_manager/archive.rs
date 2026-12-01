//! 全量导出压缩包（M4）。
//!
//! 提供「内存打包 zip + 写盘」的通用能力，接收一组 `(相对路径, 内容)` 条目。
//! Markdown 渲染由前端完成（复用 `transcriptToMarkdown`），本模块只负责
//! 「打包 + 落盘」的文件系统职责，延续「后端管 IO、前端管渲染」的分层。
//!
//! 目标路径由前端通过系统保存面板选定后传入（与单会话 `save_markdown_export`
//! 一致的模式：前端先取得用户选定的目标，后端只写文件）。这样本模块保持
//! 纯平台无关，三端行为一致，且可完整单元测试。
//!
//! 安全边界与单会话导出（[`super::export`]）一致：不触碰各 Agent 原始存储，
//! 仅在调用方指定的目标路径写入一个新 zip 文件。

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

/// 待打包条目：`path` 为 zip 内的相对路径（用 `/` 分隔），`content` 为 UTF-8 文本内容。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveEntry {
    pub path: String,
    pub content: String,
}

/// 弹系统原生「另存为」面板并写入 zip；用户取消时返回 `Ok(None)`。
pub fn save_zip_with_dialog(
    owner_hwnd: usize,
    default_filename: &str,
    default_dir: Option<&str>,
    entries: &[ArchiveEntry],
) -> Result<Option<String>, String> {
    let bytes = build_zip(entries)?;
    let safe_filename = sanitize_zip_filename(default_filename);
    let initial_dir = resolve_initial_dir(default_dir);
    let chosen =
        super::export::pick_save_zip_path(owner_hwnd, &safe_filename, initial_dir.as_deref())?;
    let Some(target) = chosen else {
        return Ok(None);
    };
    let final_path = ensure_zip_extension(target);
    let saved = write_zip_to_path(&final_path, &bytes)?;
    Ok(Some(saved))
}

fn resolve_initial_dir(default_dir: Option<&str>) -> Option<PathBuf> {
    let raw = default_dir?.trim();
    if raw.is_empty() {
        return None;
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return None;
    }
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    path.is_dir().then(|| path.to_path_buf())
}

fn ensure_zip_extension(path: PathBuf) -> PathBuf {
    if path.extension().is_some() {
        path
    } else {
        let mut os = path.into_os_string();
        os.push(".zip");
        PathBuf::from(os)
    }
}

/// 将条目打包为 zip 字节流（内存中完成，不落临时文件）。
pub fn build_zip(entries: &[ArchiveEntry]) -> Result<Vec<u8>, String> {
    let mut buffer = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buffer);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(0o644);
        // 同名会话或不同原始路径经 normalize 后可能撞名；zip 拒绝重复条目，
        // 这里做最后一道去重兜底，保证任何调用方都不会让整包导出失败。
        let mut used = std::collections::HashSet::new();

        for entry in entries {
            let normalized = normalize_entry_path(&entry.path);
            if normalized.is_empty() {
                return Err(format!("导出条目路径无效：{}", entry.path));
            }
            let unique = unique_zip_path(&normalized, &mut used);
            writer
                .start_file(&unique, options)
                .map_err(|e| format!("创建 zip 条目 {} 失败：{e}", unique))?;
            writer
                .write_all(entry.content.as_bytes())
                .map_err(|e| format!("写入 zip 条目 {} 失败：{e}", unique))?;
        }

        writer
            .finish()
            .map_err(|e| format!("完成 zip 写入失败：{e}"))?;
    }
    Ok(buffer.into_inner())
}

/// 为重复路径分配唯一名称：在扩展名前追加 `-2`、`-3`……，与前端导出逻辑一致。
fn unique_zip_path(path: &str, used: &mut std::collections::HashSet<String>) -> String {
    if used.insert(path.to_string()) {
        return path.to_string();
    }
    let dot = path.rfind('.').unwrap_or(0);
    let (base, ext) = if dot > 0 {
        (&path[..dot], &path[dot..])
    } else {
        (path, "")
    };
    let mut suffix = 2;
    loop {
        let candidate = format!("{base}-{suffix}{ext}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

/// 清洗 zip 条目路径：统一分隔符、拒绝绝对路径与越界 `..`，返回相对路径；非法返回空串。
fn normalize_entry_path(raw: &str) -> String {
    let normalized = raw.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for component in normalized.split('/') {
        match component {
            "" | "." => continue,
            ".." => return String::new(), // 越界，调用方据空串拒绝
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// 将 zip 字节流写到指定磁盘路径（覆盖写），返回最终写入的绝对路径字符串。
pub fn write_zip_to_path(target: &Path, bytes: &[u8]) -> Result<String, String> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            return Err(format!("目标目录不存在：{}", parent.display()));
        }
    }
    std::fs::write(target, bytes)
        .map_err(|e| format!("写入压缩包 {} 失败：{e}", target.display()))?;
    Ok(target.to_string_lossy().into_owned())
}

/// 清洗 zip 默认文件名（供前端展示/兜底）。
pub fn sanitize_zip_filename(raw: &str) -> String {
    let stem = raw.trim().trim_end_matches(".zip").trim_end_matches(".ZIP");
    let cleaned: String = stem
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "agent-sessions.zip".to_string()
    } else {
        format!("{trimmed}.zip")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_a_readable_zip_with_expected_entries() {
        let entries = vec![
            ArchiveEntry {
                path: "index.json".to_string(),
                content: "{\"sessions\":[]}".to_string(),
            },
            ArchiveEntry {
                path: "claude-code/proj/s1.md".to_string(),
                content: "# 会话一\n\n正文\n".to_string(),
            },
        ];
        let bytes = build_zip(&entries).expect("build zip");
        assert!(!bytes.is_empty());

        let cursor = std::io::Cursor::new(bytes);
        let archive = zip::ZipArchive::new(cursor).expect("open zip");
        assert_eq!(archive.len(), 2);
        let names: Vec<String> = archive.file_names().map(str::to_string).collect();
        assert!(names.contains(&"index.json".to_string()));
        assert!(names.contains(&"claude-code/proj/s1.md".to_string()));
    }

    #[test]
    fn duplicate_titles_get_suffixed_instead_of_failing_the_whole_archive() {
        // 两条同名会话 + 一条反斜杠写法（normalize 后同名）都必须各自保留。
        let entries = vec![
            ArchiveEntry {
                path: "workbuddy/default/开源项目雷达.md".to_string(),
                content: "第一份".to_string(),
            },
            ArchiveEntry {
                path: "workbuddy/default/开源项目雷达.md".to_string(),
                content: "第二份".to_string(),
            },
            ArchiveEntry {
                path: "workbuddy\\default\\开源项目雷达.md".to_string(),
                content: "第三份".to_string(),
            },
        ];
        let bytes = build_zip(&entries).expect("同名条目应后缀化而不是让整包失败");
        let archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("open zip");
        assert_eq!(archive.len(), 3);
        let names: Vec<String> = archive.file_names().map(str::to_string).collect();
        assert!(names.contains(&"workbuddy/default/开源项目雷达.md".to_string()));
        assert!(names.contains(&"workbuddy/default/开源项目雷达-2.md".to_string()));
        assert!(names.contains(&"workbuddy/default/开源项目雷达-3.md".to_string()));
    }

    #[test]
    fn rejects_path_traversal_entries() {
        let entries = vec![ArchiveEntry {
            path: "../escape.md".to_string(),
            content: "x".to_string(),
        }];
        assert!(build_zip(&entries).is_err());
    }

    #[test]
    fn normalizes_backslashes_and_dot_segments() {
        assert_eq!(normalize_entry_path("a\\b\\c.md"), "a/b/c.md");
        assert_eq!(normalize_entry_path("./a//b/"), "a/b");
        assert_eq!(normalize_entry_path("../x"), "");
    }

    #[test]
    fn sanitizes_zip_filename() {
        assert_eq!(
            sanitize_zip_filename("agent-sessions-2026.zip"),
            "agent-sessions-2026.zip"
        );
        assert_eq!(sanitize_zip_filename("   "), "agent-sessions.zip");
        assert_eq!(sanitize_zip_filename("a/b:c*d.zip"), "a b c d.zip");
    }

    #[test]
    fn writes_zip_to_disk_and_reads_back() {
        let temp = tempfile::tempdir().expect("tempdir");
        let target = temp.path().join("out.zip");
        let entries = vec![ArchiveEntry {
            path: "a.md".to_string(),
            content: "hi".to_string(),
        }];
        let bytes = build_zip(&entries).expect("build");
        let saved = write_zip_to_path(&target, &bytes).expect("write");
        assert_eq!(saved, target.to_string_lossy());
        assert!(target.exists());
    }
}
