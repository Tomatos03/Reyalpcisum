//! 歌单广场：按分类与标签浏览真实歌单。
//!
//! 一级 chip 为「全部」与 `playlist_catlist` 的分组，二级 chip 是该组的标签；
//! 「全部」和二级标签统一走 `top_playlist`。

use rust_i18n::t;

use gpui::base::{h_flex, StyledExt as _};
use gpui::{div, Context, ElementId, IntoElement, ParentElement as _, Styled as _, Window};

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::metrics as m;
use gpui::px;

use super::super::AppShell;
use super::discover::discover_request;
use crate::load::offload_request;
use crate::runtime;
use crate::state::HomeLoadState;
use reyalpcisum_core::service::music::ServiceError;

use crate::component::*;

/// 接口返回的分类与标签是中文原始值，展示时按当前语言本地化；未知值回退原文。
fn localized_square_name(raw: &str) -> String {
    let key = format!("square.names.{raw}");
    let locale = rust_i18n::locale();
    let locale: &str = &locale;
    crate::_rust_i18n_try_translate(locale, key.as_str())
        .map(|text| text.into_owned())
        .unwrap_or_else(|| raw.to_string())
}

impl AppShell {
    pub(super) fn render_square_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let eyebrow = t!("square.eyebrow").to_string();
        let title = t!("nav.playlist_square").to_string();
        let subtitle = t!("square.subtitle").to_string();
        let head = heading(
            cx,
            layout,
            Some(eyebrow.as_str()),
            &title,
            Some(subtitle.as_str()),
            None,
        );

        let categories = self.square.categories.clone();
        let selected_category = self.square.category.clone();
        let selected_tag = self.square.tag.clone();

        // 一级 chip：「全部」与所有分类组。
        let mut primary = h_flex()
            .w_full()
            .flex_wrap()
            .gap(px(8.0))
            .mb(px(20.0))
            .child(
                PillButton::new("square-all", t!("square.all").to_string())
                    .active(selected_category.is_none())
                    .padding_x(12.0)
                    .text_size(11.0)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.select_square_all(cx);
                        cx.notify();
                    })),
            );

        for category in &categories {
            let name = category.name.clone();
            let active = selected_category.as_deref() == Some(name.as_str());
            let id = ElementId::Name(format!("square-category-{name}").into());
            let click_name = name.clone();
            primary = primary.child(
                PillButton::new(id, localized_square_name(&name))
                    .active(active)
                    .padding_x(12.0)
                    .text_size(11.0)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_square_category(click_name.clone(), cx);
                        cx.notify();
                    })),
            );
        }

        // 二级 chip：仅在选中某个分类组时展示该组标签。
        let secondary = selected_category
            .as_ref()
            .and_then(|name| categories.iter().find(|category| &category.name == name))
            .map(|category| {
                let mut row = h_flex().w_full().flex_wrap().gap(px(8.0)).mb(px(20.0));
                for tag in &category.tags {
                    let active = selected_tag.as_deref() == Some(tag.as_str());
                    let id = ElementId::Name(format!("square-tag-{tag}").into());
                    let click_tag = tag.clone();
                    row = row.child(
                        PillButton::new(id, localized_square_name(tag))
                            .active(active)
                            .padding_x(10.0)
                            .text_size(10.0)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_square_tag(click_tag.clone(), cx);
                                cx.notify();
                            })),
                    );
                }
                row
            });

        let grid_metrics = layout.cover_grid(m::PAGE_MAX_WIDTH);
        let awaiting_tag = selected_category.is_some() && selected_tag.is_none();
        let content = if awaiting_tag {
            content_empty_state(
                cx,
                "♫",
                &t!("square.select_tag_title"),
                &t!("square.select_tag_hint"),
                None,
            )
        } else {
            let grid = virtual_square_playlist_grid(
                self,
                cx,
                &self.smooth_scroll,
                window,
                grid_metrics.columns,
                grid_metrics.card_width,
                self.scroll.square_playlist_scroll.clone(),
            );

            let has_playlists = !self.square.playlists.is_empty();
            let mut body = div().v_flex().w_full().child(grid);
            if let Some(notice) = &self.square.notice {
                body = body.child(div().mt(px(12.0)).child(note_text(cx, notice)));
            }
            if has_playlists && self.square.has_more {
                body = body.child(load_more_row(
                    load_more_button("square-load-more", self.square.loading_more).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.load_more_square(cx);
                            cx.notify();
                        }),
                    ),
                ));
            } else if !self.square.has_more && has_playlists {
                body = body.child(load_more_end_row(&t!("load_more.end")));
            }

            content_list_state(
                cx,
                &self.square.state,
                &t!("common.loading_recommendations"),
                ContentEmpty {
                    glyph: "♫",
                    title: &t!("square.no_playlists"),
                    detail: &t!("square.no_playlists_hint"),
                    action: None,
                },
                "square-retry",
                AppShell::load_square,
                !has_playlists,
                ContentSkeleton::Grid {
                    cards: 6,
                    columns: grid_metrics.columns,
                    card_width: grid_metrics.card_width,
                    text_layout: CoverTextLayout::playlist(),
                },
                body.into_any_element(),
            )
        };

        div()
            .v_flex()
            .w_full()
            .child(head)
            .child(primary)
            .children(secondary)
            .child(content)
    }
}

/// 歌单广场首屏/分页每页的歌单数。
const SQUARE_PLAYLIST_LIMIT: u32 = 24;

impl AppShell {
    /// 歌单广场完整刷新：分类树按需加载一次，首屏歌单按当前标签重载。
    pub(crate) fn load_square(&mut self, cx: &mut Context<Self>) {
        self.square.revision = self.square.revision.wrapping_add(1);
        let revision = self.square.revision;
        let cat = self
            .square
            .tag
            .clone()
            .unwrap_or_else(|| "全部".to_string());
        // 分类树与网格互不阻塞：分类失败只影响 chip 行。
        let load_categories = self.square.categories.is_empty()
            && !matches!(self.square.categories_state, HomeLoadState::Loading);

        self.square.playlists.clear();
        self.square.state = HomeLoadState::Loading;
        self.square.cursor = 0;
        self.square.has_more = false;
        self.square.loading_more = false;
        self.square.notice = None;
        if load_categories {
            self.square.categories_state = HomeLoadState::Loading;
        }

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.square_task = cx.spawn(async move |_, cx| {
            let (categories, page) = match runtime::offload(async move {
                let categories = async {
                    if load_categories {
                        Some(discover_request(service.playlist_categories()).await)
                    } else {
                        None
                    }
                };
                let page = async {
                    discover_request(service.top_playlists(&cat, "hot", SQUARE_PLAYLIST_LIMIT, 0))
                        .await
                };
                futures::join!(categories, page)
            })
            .await
            {
                Some(results) => results,
                None => {
                    let error = || ServiceError::Request("后台请求异常终止".to_string());
                    (load_categories.then(|| Err(error())), Err(error()))
                }
            };

            let _ = view.update(cx, |this, cx| {
                if this.square.revision != revision {
                    return;
                }
                if let Some(result) = categories {
                    match result {
                        Ok(categories) => {
                            this.square.categories = categories;
                            this.square.categories_state = HomeLoadState::Ready;
                        }
                        Err(error) => {
                            // 分类只是辅助筛选：失败后网格仍可继续使用「全部」。
                            eprintln!("Playlist categories failed: {error}");
                            this.square.categories_state = HomeLoadState::Failed(error.to_string());
                        }
                    }
                }
                match page {
                    Ok(page) => {
                        this.square.playlists = page.items;
                        this.square.cursor = page.next_cursor;
                        this.square.has_more = page.has_more;
                        this.square.state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("Playlist square load failed: {error}");
                        this.square.state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 选中「全部」：清空分类与标签并重载首屏。
    pub(crate) fn select_square_all(&mut self, cx: &mut Context<Self>) {
        self.square.reset_filter();
        self.load_square(cx);
    }

    /// 选中一级分类：默认激活该组第一个二级标签并重载首屏。
    pub(crate) fn select_square_category(&mut self, name: String, cx: &mut Context<Self>) {
        let first_tag = self
            .square
            .categories
            .iter()
            .find(|category| category.name == name)
            .and_then(|category| category.tags.first().cloned());
        self.square.select_category(name);
        if let Some(tag) = first_tag {
            self.square.select_tag(tag);
            self.load_square(cx);
        }
    }

    /// 选中二级标签：只重载网格的首屏。
    pub(crate) fn select_square_tag(&mut self, tag: String, cx: &mut Context<Self>) {
        self.square.select_tag(tag);
        self.load_square(cx);
    }

    /// 歌单广场追加一页；按 ID 去重，返回空页时终止分页。
    pub(crate) fn load_more_square(&mut self, cx: &mut Context<Self>) {
        if self.square.loading_more || !self.square.has_more {
            return;
        }
        let revision = self.square.revision;
        let cat = self
            .square
            .tag
            .clone()
            .unwrap_or_else(|| "全部".to_string());
        let cursor = self.square.cursor;
        self.square.loading_more = true;
        self.square.notice = None;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.square_more_task = cx.spawn(async move |_, cx| {
            let result = offload_request(async move {
                discover_request(service.top_playlists(
                    &cat,
                    "hot",
                    SQUARE_PLAYLIST_LIMIT,
                    cursor as u32,
                ))
                .await
            })
            .await;

            let _ = view.update(cx, |this, cx| {
                if this.square.revision != revision {
                    return;
                }
                this.square.loading_more = false;
                match result {
                    Ok(page) => {
                        let incoming = page.items.len();
                        for playlist in page.items {
                            if !this
                                .square
                                .playlists
                                .iter()
                                .any(|existing| existing.id == playlist.id)
                            {
                                this.square.playlists.push(playlist);
                            }
                        }
                        this.square.cursor = page.next_cursor;
                        this.square.has_more = page.has_more;
                        if incoming == 0 {
                            this.square.has_more = false;
                            this.square.notice = Some(t!("load_more.end_hint").to_string());
                        }
                    }
                    Err(error) => {
                        eprintln!("Playlist square more failed: {error}");
                        this.square.notice = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::localized_square_name;

    #[test]
    fn square_names_follow_locale_and_fall_back_to_raw() {
        let _guard = crate::i18n::locale_test_lock();
        let previous = rust_i18n::locale().to_string();

        rust_i18n::set_locale("en");
        assert_eq!(localized_square_name("语种"), "Language");
        assert_eq!(localized_square_name("华语"), "Chinese");
        assert_eq!(localized_square_name("R&B/Soul"), "R&B/Soul");
        assert_eq!(localized_square_name("未知标签"), "未知标签");

        rust_i18n::set_locale("zh-CN");
        assert_eq!(localized_square_name("华语"), "华语");

        rust_i18n::set_locale(&previous);
    }
}
