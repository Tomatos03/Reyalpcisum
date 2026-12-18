//! 把登录 cookie 保存到 XDG 配置目录。
//!
//! 只支持 Linux：优先 `XDG_CONFIG_HOME`，否则回退到 `$HOME/.config`。
//! cookie 是凭据，文件权限固定为 `0600`。

use std::fs::{self, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// 按 XDG 约定解析配置根目录。`XDG_CONFIG_HOME` 必须是绝对路径。
pub(crate) fn config_home() -> io::Result<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| Path::new(value).is_absolute())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_CONFIG_HOME 和 HOME 均未设置"))
}

/// 某个应用的 cookie 存储位置；当前路径为 `<config_home>/<app_id>/cookie.txt`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CookieStore {
    file: PathBuf,
}

impl CookieStore {
    /// 按 XDG 约定解析配置目录。`XDG_CONFIG_HOME` 必须是绝对路径。
    pub fn new(app_id: &str) -> io::Result<Self> {
        Ok(Self::from_config_dir(config_home()?, app_id))
    }

    /// 显式指定配置目录，便于不依赖进程环境使用。
    pub fn from_config_dir(config_home: impl AsRef<Path>, app_id: &str) -> Self {
        Self {
            file: config_home.as_ref().join(app_id).join("cookie.txt"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.file
    }

    /// 当前歌曲歌词缓存文件：与 cookie 同目录的 `lyric-cache.json`。
    pub fn lyric_cache_path(&self) -> PathBuf {
        self.file.with_file_name("lyric-cache.json")
    }

    /// 读取 cookie；文件不存在返回 `None`，空文件也视为 `None`。
    pub fn load(&self) -> io::Result<Option<String>> {
        let content = match fs::read_to_string(&self.file) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let cookie = content.trim().to_string();
        Ok((!cookie.is_empty()).then_some(cookie))
    }

    /// 保存 cookie，必要时创建目录，并强制 `0600` 权限。
    pub fn save(&self, cookie: &str) -> io::Result<()> {
        let parent = self.file.parent().expect("cookie 路径一定有父目录");
        fs::create_dir_all(parent)?;

        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&self.file)?;
        file.set_permissions(Permissions::from_mode(0o600))?;
        file.write_all(cookie.as_bytes())
    }

    /// 删除 cookie；不存在时视为成功。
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

    #[test]
    fn saves_loads_and_clears_cookie() {
        let dir = std::env::temp_dir().join(format!(
            "reyalpcisum-cookie-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let store = CookieStore::from_config_dir(&dir, "reyalpcisum");

        assert_eq!(store.load().unwrap(), None);
        store.save("MUSIC_U=test; __csrf=test").unwrap();
        assert_eq!(
            store.load().unwrap(),
            Some("MUSIC_U=test; __csrf=test".to_string())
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
}
