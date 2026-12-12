//! 主窗口的浏览历史栈：去重、截断与前进后退都在这里，不依赖 GPUI。

use crate::state::{CollectionKind, NavPage, View};

/// 历史栈上限（含栈底的 Home）；超出后淘汰最旧的普通页面。
const MAX_VIEW_HISTORY: usize = 50;

/// 浏览历史。`history[0]` 恒为 `View::Home`，`index` 始终指向当前页面。
pub(crate) struct Router {
    history: Vec<View>,
    index: usize,
}

impl Router {
    /// 历史从首页开始；Home 永久占据栈底，不参与淘汰。
    pub(crate) fn new() -> Self {
        Self {
            history: vec![View::Home],
            index: 0,
        }
    }

    /// 压入新页面；与当前相同则忽略。返回是否真的发生了跳转。
    pub(crate) fn push(&mut self, view: View) -> bool {
        if view == self.history[self.index] {
            return false;
        }
        self.history.truncate(self.index + 1);
        self.history.push(view);
        if self.history.len() > MAX_VIEW_HISTORY {
            let overflow = self.history.len() - MAX_VIEW_HISTORY;
            // 从下标 1 开始淘汰，栈底的 Home 永远保留。
            self.history.drain(1..1 + overflow);
        }
        self.index = self.history.len() - 1;
        true
    }

    pub(crate) fn current(&self) -> &View {
        &self.history[self.index]
    }

    pub(crate) fn current_mut(&mut self) -> &mut View {
        &mut self.history[self.index]
    }

    /// 当前页面标签，供渲染与滚动等按页分派的逻辑使用。
    pub(crate) fn page(&self) -> NavPage {
        self.current().page()
    }

    /// 修改当前页面的负载（例如详情接口返回后更新标题）。
    pub(crate) fn update_current(&mut self, update: impl FnOnce(&mut View)) {
        update(self.current_mut());
    }

    /// 丢弃全部历史，回到指定页面。
    pub(crate) fn reset(&mut self, view: View) {
        self.history = vec![view];
        self.index = 0;
    }

    pub(crate) fn back_available(&self) -> bool {
        self.index > 0
    }

    pub(crate) fn forward_available(&self) -> bool {
        self.index + 1 < self.history.len()
    }

    /// 相对移动历史指针；越界时不动。
    pub(crate) fn step(&mut self, delta: isize) -> Option<&View> {
        let target = self.index as isize + delta;
        if target < 0 || target >= self.history.len() as isize {
            return None;
        }
        self.index = target as usize;
        Some(self.current())
    }

    /// 删除某个普通歌单的所有历史条目，尽量保持当前页面不变。
    /// 返回删除后当前页是否为首页。
    pub(crate) fn remove_playlist(&mut self, id: u64) -> bool {
        let mut kept = Vec::with_capacity(self.history.len());
        let mut kept_before_current = 0usize;
        let mut current_removed = false;
        for (position, view) in self.history.iter().enumerate() {
            let deleted = matches!(
                view,
                View::Playlist(playlist)
                    if playlist.id == id && playlist.kind == CollectionKind::Playlist
            );
            if deleted {
                if position == self.index {
                    current_removed = true;
                }
                continue;
            }
            if position < self.index {
                kept_before_current += 1;
            }
            kept.push(view.clone());
        }
        if kept.is_empty() {
            self.history = vec![View::Home];
            self.index = 0;
            return true;
        }
        let last = kept.len() - 1;
        self.index = if current_removed {
            kept_before_current.saturating_sub(1).min(last)
        } else {
            kept_before_current.min(last)
        };
        self.history = kept;
        matches!(self.current(), View::Home)
    }

    /// 把歌单新名字同步到历史条目，回退时不会先闪一下旧名字。
    pub(crate) fn rename_playlist(&mut self, id: u64, name: &str) {
        for view in &mut self.history {
            if let View::Playlist(playlist) = view {
                if playlist.id == id && playlist.kind == CollectionKind::Playlist {
                    playlist.name = name.to_string();
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.history.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{CollectionRef, NavPage};

    fn collection(id: u64, kind: CollectionKind) -> View {
        View::Playlist(CollectionRef {
            id,
            name: format!("p{id}"),
            cover_url: String::new(),
            kind,
        })
    }

    #[test]
    fn duplicate_push_is_ignored() {
        let mut router = Router::new();
        assert!(!router.push(View::Home));
        assert_eq!(router.len(), 1);
    }

    #[test]
    fn push_truncates_forward_history() {
        let mut router = Router::new();
        router.push(collection(1, CollectionKind::Playlist));
        router.push(collection(2, CollectionKind::Playlist));
        assert!(router.step(-1).is_some());
        assert!(router.push(View::Queue));
        assert!(!router.forward_available());
        assert_eq!(router.current().page(), NavPage::Queue);
        assert_eq!(router.len(), 3);
    }

    #[test]
    fn history_is_capped_at_the_limit() {
        let mut router = Router::new();
        for id in 1..=(MAX_VIEW_HISTORY as u64 + 5) {
            router.push(collection(id, CollectionKind::Playlist));
        }
        assert_eq!(router.len(), MAX_VIEW_HISTORY);
        let mut steps = 0;
        while router.step(-1).is_some() {
            steps += 1;
        }
        assert_eq!(steps, MAX_VIEW_HISTORY - 1);
        // 栈底恒为 Home：淘汰的是最旧的普通页面，不是首页。
        assert!(matches!(router.current(), View::Home));
        assert!(!router.back_available());
    }

    #[test]
    fn step_stops_at_both_boundaries() {
        let mut router = Router::new();
        router.push(View::Queue);
        assert!(router.step(-1).is_some());
        assert!(!router.back_available());
        assert!(router.step(-1).is_none());
        assert!(router.step(1).is_some());
        assert!(!router.forward_available());
        assert!(router.step(1).is_none());
    }

    #[test]
    fn deleting_an_earlier_entry_keeps_the_current_page() {
        let mut router = Router::new();
        router.push(collection(1, CollectionKind::Playlist));
        router.push(View::Home);
        assert!(router.remove_playlist(1));
        assert_eq!(router.len(), 2);
        assert_eq!(router.current().page(), NavPage::Home);
        assert!(router.back_available());
    }

    #[test]
    fn deleting_the_current_entry_steps_back() {
        let mut router = Router::new();
        router.push(collection(1, CollectionKind::Playlist));
        assert!(router.remove_playlist(1));
        assert_eq!(router.current().page(), NavPage::Home);
    }

    #[test]
    fn removing_every_playlist_leaves_home() {
        let mut router = Router::new();
        router.push(collection(1, CollectionKind::Playlist));
        router.push(collection(2, CollectionKind::Playlist));
        router.remove_playlist(1);
        assert!(router.remove_playlist(2));
        assert_eq!(router.len(), 1);
        assert_eq!(router.current().page(), NavPage::Home);
    }

    #[test]
    fn album_with_the_same_id_is_never_removed() {
        let mut router = Router::new();
        router.push(collection(7, CollectionKind::Album));
        router.push(collection(7, CollectionKind::Playlist));
        router.remove_playlist(7);
        assert!(matches!(
            router.current(),
            View::Playlist(collection) if collection.kind == CollectionKind::Album
        ));
    }

    #[test]
    fn forward_entries_of_the_deleted_playlist_are_removed() {
        let mut router = Router::new();
        router.push(collection(1, CollectionKind::Playlist));
        router.push(View::Home);
        router.push(collection(1, CollectionKind::Playlist));
        router.remove_playlist(1);
        assert_eq!(router.current().page(), NavPage::Home);
        assert!(!router.forward_available());
    }
}
