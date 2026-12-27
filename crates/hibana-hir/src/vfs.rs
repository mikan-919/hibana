//! エディタ未保存バッファ（インメモリ Overlay）対応の仮想ファイル解決ヘルパ。

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// 正規化ファイルパス -> 未保存テキストのオーバーレイ表。
pub type FileOverlays = HashMap<PathBuf, String>;

/// 実在ファイルは `canonicalize` し、未保存新規ファイルは存在する親ディレクトリ基準で正規化する。
pub fn normalize_path(path: &Path) -> PathBuf {
    if let Ok(c) = fs::canonicalize(path) {
        return c;
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut clean = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            other => clean.push(other.as_os_str()),
        }
    }
    let mut tail = Vec::new();
    let mut probe = clean.as_path();
    while let Some(parent) = probe.parent() {
        if let Some(name) = probe.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(canon_parent) = fs::canonicalize(parent) {
            let mut out = canon_parent;
            for seg in tail.into_iter().rev() {
                out.push(seg);
            }
            return out;
        }
        probe = parent;
    }
    clean
}

pub(crate) fn vfs_is_file(path: &Path, overlays: &FileOverlays) -> bool {
    if !overlays.is_empty() {
        let norm = normalize_path(path);
        if overlays.contains_key(&norm) || overlays.contains_key(path) {
            return true;
        }
    }
    path.is_file()
}

pub(crate) fn vfs_resolve_file(path: &Path, overlays: &FileOverlays) -> Option<PathBuf> {
    if !overlays.is_empty() {
        let norm = normalize_path(path);
        if overlays.contains_key(&norm) || overlays.contains_key(path) {
            return Some(norm);
        }
    }
    fs::canonicalize(path).ok()
}

pub(crate) fn vfs_read_to_string(path: &Path, overlays: &FileOverlays) -> Result<String, String> {
    if !overlays.is_empty() {
        if let Some(t) = overlays.get(path) {
            return Ok(t.clone());
        }
        let norm = normalize_path(path);
        if let Some(t) = overlays.get(&norm) {
            return Ok(t.clone());
        }
    }
    fs::read_to_string(path).map_err(|e| e.to_string())
}
