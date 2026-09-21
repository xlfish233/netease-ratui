use super::error::NeteaseError;
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct NeteaseClientConfig {
    pub domain: String,
    pub api_domain: String,
    pub data_dir: PathBuf,
}

impl Default for NeteaseClientConfig {
    fn default() -> Self {
        let data_dir = ProjectDirs::from("dev", "netease", "netease-ratui")
            .map(|p| p.data_local_dir().to_path_buf())
            .unwrap_or_else(|| std::env::temp_dir().join("netease-ratui"));
        Self {
            domain: "https://music.163.com".to_owned(),
            api_domain: "https://interface.music.163.com".to_owned(),
            data_dir,
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ClientState {
    pub cookies: HashMap<String, String>,
    pub device_id: Option<String>,
}

pub fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("netease_state.json")
}

pub fn load_state(data_dir: &Path) -> Result<ClientState, NeteaseError> {
    let p = state_path(data_dir);
    if !p.exists() {
        return Ok(ClientState::default());
    }
    let bytes = fs::read(&p).map_err(NeteaseError::Io)?;
    match serde_json::from_slice(&bytes) {
        Ok(state) => Ok(state),
        Err(err) => {
            // state 文件损坏：best-effort 备份为 .bak 后重置为默认值，
            // 避免 NeteaseClient::new 失败导致 NeteaseActor 直接退出
            tracing::warn!(
                path = %p.display(),
                error = %err,
                "netease_state.json 解析失败，已备份并将状态重置为默认值"
            );
            let bak = p.with_extension("json.bak");
            let _ = fs::remove_file(&bak);
            if let Err(rename_err) = fs::rename(&p, &bak) {
                tracing::warn!(
                    path = %bak.display(),
                    error = %rename_err,
                    "备份损坏的 netease_state.json 失败，将直接重置状态"
                );
            }
            Ok(ClientState::default())
        }
    }
}

pub fn save_state(data_dir: &Path, state: &ClientState) -> Result<(), NeteaseError> {
    let p = state_path(data_dir);
    let bytes = serde_json::to_vec_pretty(state).map_err(NeteaseError::Serde)?;
    fs::write(p, bytes).map_err(NeteaseError::Io)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CORRUPTED: &str = r#"{"cookies": "不是合法 JSON"#;

    #[test]
    fn corrupted_state_backs_up_and_returns_default() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(state_path(dir.path()), CORRUPTED).unwrap();

        let state = load_state(dir.path()).unwrap();
        assert!(state.cookies.is_empty());
        assert!(state.device_id.is_none());

        let bak = dir.path().join("netease_state.json.bak");
        assert!(bak.exists(), "损坏的 state 应被备份为 .bak");
        assert_eq!(fs::read_to_string(&bak).unwrap(), CORRUPTED);
    }

    #[test]
    fn corrupted_state_overwrites_existing_bak() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(state_path(dir.path()), CORRUPTED).unwrap();
        let bak = dir.path().join("netease_state.json.bak");
        fs::write(&bak, "旧的备份内容").unwrap();

        let state = load_state(dir.path()).unwrap();
        assert!(state.cookies.is_empty());
        assert_eq!(fs::read_to_string(&bak).unwrap(), CORRUPTED);
    }

    #[test]
    fn valid_state_parses_normally() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            state_path(dir.path()),
            r#"{"cookies":{"MUSIC_U":"u1"},"device_id":"dev1"}"#,
        )
        .unwrap();

        let state = load_state(dir.path()).unwrap();
        assert_eq!(state.cookies.get("MUSIC_U").map(String::as_str), Some("u1"));
        assert_eq!(state.device_id.as_deref(), Some("dev1"));
        assert!(!dir.path().join("netease_state.json.bak").exists());
    }

    #[test]
    fn missing_state_returns_default_without_bak() {
        let dir = tempfile::tempdir().unwrap();

        let state = load_state(dir.path()).unwrap();
        assert!(state.cookies.is_empty());
        assert!(state.device_id.is_none());
        assert!(!dir.path().join("netease_state.json.bak").exists());
    }
}
