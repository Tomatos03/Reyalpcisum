//! 参考 HTML 的交互过渡：统一的缓动曲线与时长。
//!
//! 组件自身不存储动画状态；每个控件在渲染时用唯一的 id 调用
//! `gpui::base::transition`，由 GPUI 在帧间插值。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::time::Duration;

use gpui::base::{Easing, Transition};
use gpui::{App, EntityId, SharedString};

thread_local! {
    /// 渲染期可直接读取的悬停快照：渲染 `AppShell` 时不能再 `read` 它自身。
    static HOVERED_PAGE: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
    /// 卡片等重复元素的复合 key 缓存，避免逐帧 `format!`。
    static COMPOSITE_KEYS: RefCell<HashMap<(&'static str, &'static str, u64), SharedString>> =
        RefCell::new(HashMap::new());
    /// 页面切换动画 id 缓存；键由页面标签与合集名哈希定位并比对原文。
    static PAGE_ANIMATION_KEYS:
        RefCell<HashMap<(u64, usize), Vec<(&'static str, SharedString, SharedString)>>> =
        RefCell::new(HashMap::new());
}

const COMPOSITE_KEY_LIMIT: usize = 1024;
const PAGE_ANIMATION_KEY_LIMIT: usize = 32;

/// 生成并缓存 `prefix + middle + id` 的 `SharedString`，用于列表/卡片 key 与悬停标识。
pub(crate) fn composite_key(prefix: &'static str, middle: &'static str, id: u64) -> SharedString {
    COMPOSITE_KEYS.with(|cache| {
        let mut cache = cache.borrow_mut();
        let key = (prefix, middle, id);
        if let Some(value) = cache.get(&key) {
            return value.clone();
        }
        let value: SharedString = format!("{prefix}{middle}{id}").into();
        if cache.len() >= COMPOSITE_KEY_LIMIT {
            cache.clear();
        }
        cache.insert(key, value.clone());
        value
    })
}

/// 页面淡入动画的 `ElementId` 名称缓存；同一页面/合集名在持续重绘时复用。
pub(crate) fn page_animation_key(page: &'static str, playlist_name: &str) -> SharedString {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    page.hash(&mut hasher);
    playlist_name.hash(&mut hasher);
    let key = (hasher.finish(), playlist_name.len());
    PAGE_ANIMATION_KEYS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(entries) = cache.get(&key) {
            if let Some((_, _, value)) = entries.iter().find(|(stored_page, stored_name, _)| {
                *stored_page == page && stored_name.as_ref() == playlist_name
            }) {
                return value.clone();
            }
        }
        let value: SharedString = format!("page-{page}-{playlist_name}").into();
        if cache.len() >= PAGE_ANIMATION_KEY_LIMIT {
            cache.clear();
        }
        cache.entry(key).or_default().push((
            page,
            SharedString::from(playlist_name),
            value.clone(),
        ));
        value
    })
}

/// 渲染期查询当前悬停的控件。
pub fn hovered_page(key: &str) -> bool {
    HOVERED_PAGE.with(|set| set.borrow().contains(key))
}

/// 对应参考稿的 `cubic-bezier(.25,.1,.25,1)`。
pub fn ease() -> Easing {
    Easing::CubicBezier {
        x1: 0.25,
        y1: 0.1,
        x2: 0.25,
        y2: 1.0,
    }
}

/// 按毫秒构造一条参考稿动效。
pub fn motion(milliseconds: u64) -> Transition {
    Transition::new(Duration::from_millis(milliseconds)).easing(ease())
}

/// 悬停状态只写局部快照，不再 `AppShell::notify()` 触发整棵树重建。
/// GPUI 自身的 hover 命中会请求重绘，过渡由 keyed state 自行插值。
pub fn set_hovered(_cx: &mut App, key: &str, hovered: bool) {
    HOVERED_PAGE.with(|set| {
        let mut set = set.borrow_mut();
        if hovered {
            set.insert(key.to_string());
        } else {
            set.remove(key);
        }
    });
}

/// 更新悬停快照并只通知发起该控件的视图实体，避免整窗刷新。
pub(crate) fn set_hovered_and_notify(cx: &mut App, target: EntityId, key: &str, hovered: bool) {
    set_hovered(cx, key, hovered);
    cx.notify(target);
}
