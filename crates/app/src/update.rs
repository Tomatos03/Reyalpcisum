//! GitHub Releases 更新检查。
//!
//! 只能在 service 进程调用 [`check`]；UI 进程只消费经 IPC 回传的
//! [`UpdateStatus`]。这里只做“检查 + 提示 + 打开 Release 页”，不下载或替换
//! 二进制。

use std::time::Duration;

use semver::Version;
use serde::{Deserialize, Serialize};

/// 当前版本来自 Cargo，不在界面里硬编码。
pub(crate) const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 稳定版发布页；`html_url` 缺失时作为跳转回退。
pub(crate) const RELEASES_LATEST_URL: &str =
    "https://github.com/Tomatos03/Reyalpcisum/releases/latest";
const RELEASE_API_URL: &str = "https://api.github.com/repos/Tomatos03/Reyalpcisum/releases/latest";
const USER_AGENT_SUFFIX: &str = "(+https://github.com/Tomatos03/Reyalpcisum)";

/// 连接超时：GitHub 在部分网络下握手很慢，但不应拖住 service。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// 总超时：给 DNS、TLS、响应体解析留出余量。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);

/// 一次更新检查的结果；通过 IPC 回传 UI，因此需要序列化。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum UpdateStatus {
    /// 远端稳定版高于当前版本。
    Available {
        current: String,
        latest: String,
        url: String,
    },
    /// 远端稳定版不高于当前版本。
    UpToDate { current: String, latest: String },
    /// 仓库还没有任何 Release（GitHub 返回 404）。
    NoRelease { current: String },
    /// 网络、HTTP、JSON 或版本号解析失败。
    Failed { current: String, message: String },
}

/// GitHub Releases API 的最小响应字段。
#[derive(Deserialize)]
struct ReleaseResponse {
    tag_name: String,
    #[serde(default)]
    html_url: Option<String>,
}

/// 请求 GitHub 的 `releases/latest`；任何错误都折叠为 [`UpdateStatus`]，
/// 不向调用方 panic，也不阻塞 service 的其他任务。
pub(crate) async fn check() -> UpdateStatus {
    let current = CURRENT_VERSION;
    let client = match reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent(format!("reyalpcisum/{current} {USER_AGENT_SUFFIX}"))
        .build()
    {
        Ok(client) => client,
        Err(error) => return failed(current, error),
    };

    let response = match client
        .get(RELEASE_API_URL)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => return failed(current, error),
    };

    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return UpdateStatus::NoRelease {
            current: current.to_string(),
        };
    }
    if !response.status().is_success() {
        return failed(current, format!("HTTP {}", response.status().as_u16()));
    }

    let release = match response.json::<ReleaseResponse>().await {
        Ok(release) => release,
        Err(error) => return failed(current, error),
    };

    evaluate_release(current, &release.tag_name, release.html_url.as_deref())
}

/// 纯比较逻辑：把 `tag_name` 去掉可选的 `v` 前缀后与当前版本比较。
/// 解析失败返回 `Failed`，绝不 panic。
pub(crate) fn evaluate_release(
    current: &str,
    tag_name: &str,
    html_url: Option<&str>,
) -> UpdateStatus {
    let current_version = match Version::parse(current) {
        Ok(version) => version,
        Err(error) => return failed(current, format!("invalid current version: {error}")),
    };
    let tag = tag_name.strip_prefix('v').unwrap_or(tag_name);
    let latest_version = match Version::parse(tag) {
        Ok(version) => version,
        Err(error) => return failed(current, format!("invalid release version: {error}")),
    };

    if latest_version > current_version {
        let url = html_url
            .filter(|url| !url.is_empty())
            .unwrap_or(RELEASES_LATEST_URL)
            .to_string();
        UpdateStatus::Available {
            current: current.to_string(),
            latest: latest_version.to_string(),
            url,
        }
    } else {
        UpdateStatus::UpToDate {
            current: current.to_string(),
            latest: latest_version.to_string(),
        }
    }
}

fn failed(current: &str, error: impl std::fmt::Display) -> UpdateStatus {
    UpdateStatus::Failed {
        current: current.to_string(),
        message: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newer_release_with_v_prefix_is_available() {
        assert_eq!(
            evaluate_release("0.1.0", "v0.2.0", Some("https://example.com/release")),
            UpdateStatus::Available {
                current: "0.1.0".into(),
                latest: "0.2.0".into(),
                url: "https://example.com/release".into(),
            }
        );
    }

    #[test]
    fn tag_without_v_prefix_is_accepted() {
        assert_eq!(
            evaluate_release("0.1.0", "0.2.0", None),
            UpdateStatus::Available {
                current: "0.1.0".into(),
                latest: "0.2.0".into(),
                url: RELEASES_LATEST_URL.into(),
            }
        );
    }

    #[test]
    fn equal_versions_are_up_to_date() {
        assert_eq!(
            evaluate_release("0.2.0", "v0.2.0", None),
            UpdateStatus::UpToDate {
                current: "0.2.0".into(),
                latest: "0.2.0".into(),
            }
        );
    }

    #[test]
    fn older_release_is_up_to_date() {
        assert_eq!(
            evaluate_release("0.3.0", "v0.2.0", None),
            UpdateStatus::UpToDate {
                current: "0.3.0".into(),
                latest: "0.2.0".into(),
            }
        );
    }

    #[test]
    fn prerelease_is_compared_with_semver_rules() {
        assert_eq!(
            evaluate_release("0.1.0", "v0.2.0-beta.1", None),
            UpdateStatus::Available {
                current: "0.1.0".into(),
                latest: "0.2.0-beta.1".into(),
                url: RELEASES_LATEST_URL.into(),
            }
        );
    }

    #[test]
    fn invalid_release_tag_fails_without_panicking() {
        match evaluate_release("0.1.0", "latest", None) {
            UpdateStatus::Failed { current, message } => {
                assert_eq!(current, "0.1.0");
                assert!(message.contains("invalid release version"));
            }
            other => panic!("unexpected status: {other:?}"),
        }
    }

    #[test]
    fn empty_html_url_falls_back_to_latest_release_page() {
        assert_eq!(
            evaluate_release("0.1.0", "v0.2.0", Some("")),
            UpdateStatus::Available {
                current: "0.1.0".into(),
                latest: "0.2.0".into(),
                url: RELEASES_LATEST_URL.into(),
            }
        );
    }
}
