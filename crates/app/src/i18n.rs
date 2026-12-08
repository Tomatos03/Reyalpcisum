//! 应用层的语言偏好与切换入口。
//!
//! 组件层的文案由 `gpui-component` 自带的 rust-i18n 词库处理；这里只负责
//! 应用自己的文案与全局 locale。两者共享同一个 rust-i18n 全局变量，
//! 因此一次 `set_locale` 即可同时影响组件与应用文案。

use gpui::component::searchable_list::SearchableListItem;
use gpui::SharedString;
use reyalpcisum_desktop_lyrics::OsdHints;
use rust_i18n::t;

/// 下拉框选项：内部值是稳定的标识，显示文案在 `title()` 时按当前 locale 查词库。
///
/// 这样语言切换后已有下拉框无需重建，且内部逻辑不再依赖翻译后的文本。
#[derive(Clone)]
pub(crate) struct ChoiceItem<V: Clone> {
    value: V,
    label: ChoiceLabel,
}

#[derive(Clone)]
enum ChoiceLabel {
    Key(&'static str),
    Text(SharedString),
}

impl<V: Clone> ChoiceItem<V> {
    pub(crate) fn key(value: V, label_key: &'static str) -> Self {
        Self {
            value,
            label: ChoiceLabel::Key(label_key),
        }
    }

    pub(crate) fn text(value: V, text: impl Into<SharedString>) -> Self {
        Self {
            value,
            label: ChoiceLabel::Text(text.into()),
        }
    }
}

impl<V: Clone + PartialEq + 'static> SearchableListItem for ChoiceItem<V> {
    type Value = V;

    fn title(&self) -> SharedString {
        match self.label {
            ChoiceLabel::Key(key) => SharedString::from(t!(key)),
            ChoiceLabel::Text(ref text) => text.clone(),
        }
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

/// 设置页提供的两种语言；选项标签保留各自语言的书写形式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocaleChoice {
    En,
    ZhCn,
}

impl LocaleChoice {
    pub(crate) fn from_code(code: &str) -> Self {
        if code.starts_with("zh") {
            Self::ZhCn
        } else {
            Self::En
        }
    }

    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhCn => "zh-CN",
        }
    }

    pub(crate) fn index(self) -> usize {
        match self {
            Self::En => 0,
            Self::ZhCn => 1,
        }
    }
}

/// 启动时应用已保存的语言；必须在创建组件与窗口之前调用。
pub(crate) fn apply(choice: LocaleChoice) {
    gpui::component::set_locale(choice.code());
}

/// 设置页切换语言：更新全局 locale 后立即重绘所有窗口。
pub(crate) fn switch(choice: LocaleChoice, cx: &mut gpui::App) {
    apply(choice);
    cx.refresh_windows();
    // 已开启的桌面歌词也要换成当前语言的占位文案。
    if reyalpcisum_desktop_lyrics::enabled() {
        reyalpcisum_desktop_lyrics::publish_hints(osd_hints());
    }
}

/// 桌面歌词占位文案的本地化快照。
pub(crate) fn osd_hints() -> OsdHints {
    OsdHints {
        song_loading: t!("lyrics.song_loading").to_string(),
        lyrics_loading: t!("lyrics.lyrics_loading").to_string(),
        idle: t!("lyrics.idle").to_string(),
        no_lyrics: t!("lyrics.no_lyrics").to_string(),
        playback_failed: t!("lyrics.playback_failed").to_string(),
    }
}

#[cfg(test)]
/// 全局 locale 是进程级状态；所有会修改/断言具体语言的测试都要串行。
pub(crate) fn locale_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choice_title_follows_global_locale() {
        let _guard = locale_test_lock();
        let item = ChoiceItem::key(0u8, "theme.light");
        apply(LocaleChoice::En);
        assert_eq!(item.title(), "Light");
        apply(LocaleChoice::ZhCn);
        assert_eq!(item.title(), "浅色");
        apply(LocaleChoice::En);
    }

    #[test]
    fn stored_locale_round_trips() {
        for choice in [LocaleChoice::En, LocaleChoice::ZhCn] {
            assert_eq!(LocaleChoice::from_code(choice.code()), choice);
        }
    }
}
