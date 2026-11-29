//! 本地缓存最小用户资料与会话能力标记。
//!
//! 只缓存启动展示所需的 UID / 昵称 / 头像，凭据仍在 `cookie.txt`。
//! 资料失效或退出登录时必须与 cookie 一起清除，避免显示幽灵登录态。

use std::fs::{self, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::catalog::UserProfile;
use super::cookie::config_home;

/// 可持久化的最小会话信息。`refreshable` 表示 cookie 来自可刷新的账号登录。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedSession {
    pub profile: UserProfile,
    pub refreshable: bool,
}

impl CachedSession {
    pub fn new(profile: UserProfile, refreshable: bool) -> Self {
        Self {
            profile,
            refreshable,
        }
    }
}

/// 会话缓存位置；当前路径为 `<config_home>/<app_id>/session.json`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileStore {
    file: PathBuf,
}

impl ProfileStore {
    pub fn new(app_id: &str) -> io::Result<Self> {
        Ok(Self::from_config_dir(config_home()?, app_id))
    }

    pub fn from_config_dir(config_home: impl AsRef<Path>, app_id: &str) -> Self {
        Self {
            file: config_home.as_ref().join(app_id).join("session.json"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.file
    }

    /// 读取缓存；不存在或损坏都视为没有缓存。
    pub fn load(&self) -> io::Result<Option<CachedSession>> {
        let content = match fs::read_to_string(&self.file) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        match serde_json::from_str(&content) {
            Ok(session) => Ok(Some(session)),
            Err(_) => {
                let _ = self.clear();
                Ok(None)
            }
        }
    }

    /// 保存缓存并强制 `0600` 权限。
    pub fn save(&self, session: &CachedSession) -> io::Result<()> {
        let parent = self.file.parent().expect("缓存路径一定有父目录");
        fs::create_dir_all(parent)?;
        let json = serde_json::to_string(session)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&self.file)?;
        file.set_permissions(Permissions::from_mode(0o600))?;
        file.write_all(json.as_bytes())
    }

    /// 删除缓存；不存在时视为成功。
    pub fn clear(&self) -> io::Result<()> {
        match fs::remove_file(&self.file) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> UserProfile {
        UserProfile {
            uid: 42,
            nickname: "Tomato".into(),
            avatar_url: "https://avatar".into(),
        }
    }

    #[test]
    fn saves_loads_and_clears_session() {
        let dir = std::env::temp_dir().join(format!(
            "reyalpcisum-session-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let store = ProfileStore::from_config_dir(&dir, "reyalpcisum");
        assert_eq!(store.load().unwrap(), None);

        store
            .save(&CachedSession::new(profile(), true))
            .expect("save session");
        assert_eq!(
            store.load().unwrap(),
            Some(CachedSession::new(profile(), true))
        );

        #[cfg(unix)]
        {
            let mode = fs::metadata(store.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        store.clear().unwrap();
        assert_eq!(store.load().unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_cache_is_dropped() {
        let dir = std::env::temp_dir().join(format!(
            "reyalpcisum-session-bad-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let store = ProfileStore::from_config_dir(&dir, "reyalpcisum");
        fs::create_dir_all(dir.join("reyalpcisum")).unwrap();
        fs::write(store.path(), "not json").unwrap();
        assert_eq!(store.load().unwrap(), None);
        assert!(!store.path().exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
