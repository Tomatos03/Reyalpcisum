//! 页面加载的共享工具：后台请求桥接、分页阈值与追加后的可见范围。

use std::future::Future;
use std::time::Duration;

use reyalpcisum_core::service::music::ServiceError;

/// 页面滚动偏移是负值：`max + offset` 即离底部还剩多少像素。
pub(crate) fn near_bottom(max_offset: f32, offset: f32, threshold: f32) -> bool {
    max_offset.is_finite() && offset.is_finite() && max_offset + offset <= threshold
}

/// 自动加载的统一门槛：滚动模式、非多区块强制按钮页、接近底部、未加载中、未在节流期。
pub(crate) fn should_auto_load(
    load_more_on_scroll: bool,
    forced_button: bool,
    near_bottom: bool,
    loading: bool,
    throttled: bool,
) -> bool {
    load_more_on_scroll && !forced_button && near_bottom && !loading && !throttled
}

/// 追加数据后是否应立即把可见范围扩到新长度。
pub(crate) fn visible_after_append(immediate: bool, visible: usize, total: usize) -> usize {
    if immediate {
        visible.max(total)
    } else {
        visible
    }
}

/// 一次“加载更多”成功后的结束提示：新增 0 条或服务端明确没有下一页。
pub(crate) fn end_notice_for_result(added: usize, has_more: bool) -> bool {
    added == 0 || !has_more
}

/// 把页面数据请求（含 JSON 解析与 DTO 转换）交给 tokio worker。
///
/// 返回 `Result` 的加载器统一走这里：既避免在主线程解析大响应，也把 worker
/// 被取消 / panic 的极端情况折算成普通业务错误，调用方无需单独处理。
pub(crate) async fn offload_request<T, F>(future: F) -> Result<T, ServiceError>
where
    F: Future<Output = Result<T, ServiceError>> + Send + 'static,
    T: Send + 'static,
{
    crate::runtime::offload(future)
        .await
        .unwrap_or_else(|| Err(ServiceError::Request("后台请求异常终止".to_string())))
}

/// 距底部多少像素内视为“接近底部”，沿用参考稿的 160px 预加载距离。
pub(crate) const LOAD_MORE_THRESHOLD: f32 = 160.0;
/// 滚动加载的最小间隔，避免逐帧重复请求。
pub(crate) const LOAD_MORE_THROTTLE: Duration = Duration::from_millis(250);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_bottom_matches_threshold_boundary() {
        assert!(near_bottom(1000.0, -900.0, LOAD_MORE_THRESHOLD));
        assert!(near_bottom(1000.0, -840.0, LOAD_MORE_THRESHOLD));
        assert!(!near_bottom(1000.0, -839.0, LOAD_MORE_THRESHOLD));
        assert!(near_bottom(0.0, 0.0, LOAD_MORE_THRESHOLD));
        assert!(!near_bottom(f32::NAN, 0.0, LOAD_MORE_THRESHOLD));
    }

    #[test]
    fn should_auto_load_requires_scroll_mode_and_idle_state() {
        assert!(should_auto_load(true, false, true, false, false));
        assert!(!should_auto_load(false, false, true, false, false));
        assert!(!should_auto_load(true, true, true, false, false));
        assert!(!should_auto_load(true, false, false, false, false));
        assert!(!should_auto_load(true, false, true, true, false));
        assert!(!should_auto_load(true, false, true, false, true));
    }

    #[test]
    fn end_notice_triggers_on_empty_or_exhausted_page() {
        assert!(end_notice_for_result(0, true));
        assert!(end_notice_for_result(5, false));
        assert!(!end_notice_for_result(5, true));
    }

    #[test]
    fn button_mode_reveals_all_appended_rows() {
        // 按钮模式一次点击后新行必须同帧可见；滚动模式保持渐进。
        assert_eq!(visible_after_append(true, 40, 300), 300);
        assert_eq!(visible_after_append(false, 40, 300), 40);
        assert_eq!(visible_after_append(true, 120, 90), 120);
    }
}
