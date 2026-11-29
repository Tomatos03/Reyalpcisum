//! HTML 参考稿中的展示数据：曲目、专辑与封面色值。
//!
//! 只用于界面骨架的真实内容填充；实际播放仍由 core 的播放控制器负责。

use std::sync::LazyLock;

use gpui::{rgb, Hsla};
use reyalpcisum_core::player::model::TrackInfo;

use super::metrics;

pub struct UiTrack {
    pub title: &'static str,
    pub artist: &'static str,
    pub album: &'static str,
    pub date: &'static str,
    pub duration: u64,
    pub mark: &'static str,
    pub color: Hsla,
    pub liked: bool,
}

fn hsla(hex: u32) -> Hsla {
    Hsla::from(rgb(hex))
}

pub static TRACKS: LazyLock<Vec<UiTrack>> = LazyLock::new(|| {
    vec![
        UiTrack {
            title: "Moon River",
            artist: "Frank Ocean",
            album: "Blonde",
            date: "Today",
            duration: 75,
            mark: "M",
            color: hsla(0x303035),
            liked: true,
        },
        UiTrack {
            title: "Nights",
            artist: "Frank Ocean",
            album: "Blonde",
            date: "Yesterday",
            duration: 307,
            mark: "N",
            color: hsla(0x45454B),
            liked: true,
        },
        UiTrack {
            title: "Pink + White",
            artist: "Frank Ocean",
            album: "Blonde",
            date: "Yesterday",
            duration: 184,
            mark: "P",
            color: hsla(0x77777E),
            liked: true,
        },
        UiTrack {
            title: "Ivy",
            artist: "Frank Ocean",
            album: "Blonde",
            date: "Monday",
            duration: 249,
            mark: "I",
            color: hsla(0x526D86),
            liked: false,
        },
        UiTrack {
            title: "Intro",
            artist: "The xx",
            album: "xx",
            date: "Monday",
            duration: 127,
            mark: "X",
            color: hsla(0x34343A),
            liked: true,
        },
        UiTrack {
            title: "Angels",
            artist: "The xx",
            album: "xx",
            date: "Last week",
            duration: 171,
            mark: "A",
            color: hsla(0x696970),
            liked: false,
        },
        UiTrack {
            title: "Holocene",
            artist: "Bon Iver",
            album: "Bon Iver",
            date: "Last week",
            duration: 336,
            mark: "H",
            color: hsla(0x8A8A90),
            liked: true,
        },
        UiTrack {
            title: "Open Eye Signal",
            artist: "Jon Hopkins",
            album: "Immunity",
            date: "Last week",
            duration: 468,
            mark: "O",
            color: hsla(0x526D86),
            liked: false,
        },
        UiTrack {
            title: "A Walk",
            artist: "Tycho",
            album: "Dive",
            date: "Last month",
            duration: 316,
            mark: "T",
            color: hsla(0x77777E),
            liked: true,
        },
        UiTrack {
            title: "Retrograde",
            artist: "James Blake",
            album: "Overgrown",
            date: "Last month",
            duration: 223,
            mark: "R",
            color: hsla(0x4B4B52),
            liked: false,
        },
    ]
});

pub struct UiAlbum {
    pub title: &'static str,
    pub artist: &'static str,
    pub year: &'static str,
    pub mark: &'static str,
    pub color: Hsla,
    pub shape: CoverShape,
}

#[derive(Clone, Copy)]
pub enum CoverShape {
    Circle,
    Square,
    Lines,
}

pub static ALBUMS: LazyLock<Vec<UiAlbum>> = LazyLock::new(|| {
    vec![
        UiAlbum {
            title: "Blonde",
            artist: "Frank Ocean",
            year: "2016",
            mark: "BL.",
            color: hsla(0x303035),
            shape: CoverShape::Circle,
        },
        UiAlbum {
            title: "Channel ORANGE",
            artist: "Frank Ocean",
            year: "2012",
            mark: "OR.",
            color: hsla(0x426B91),
            shape: CoverShape::Square,
        },
        UiAlbum {
            title: "xx",
            artist: "The xx",
            year: "2009",
            mark: "xx",
            color: hsla(0x77777E),
            shape: CoverShape::Lines,
        },
        UiAlbum {
            title: "22, A Million",
            artist: "Bon Iver",
            year: "2016",
            mark: "22",
            color: hsla(0xB9B9C0),
            shape: CoverShape::Circle,
        },
        UiAlbum {
            title: "Singularity",
            artist: "Jon Hopkins",
            year: "2018",
            mark: "S.",
            color: hsla(0x4B4B52),
            shape: CoverShape::Square,
        },
        UiAlbum {
            title: "Dive",
            artist: "Tycho",
            year: "2011",
            mark: "D.",
            color: hsla(0x426B91),
            shape: CoverShape::Lines,
        },
        UiAlbum {
            title: "Overgrown",
            artist: "James Blake",
            year: "2013",
            mark: "O.",
            color: hsla(0x77777E),
            shape: CoverShape::Square,
        },
        UiAlbum {
            title: "Immunity",
            artist: "Jon Hopkins",
            year: "2013",
            mark: "I.",
            color: hsla(0x303035),
            shape: CoverShape::Lines,
        },
        UiAlbum {
            title: "In Colour",
            artist: "Jamie xx",
            year: "2015",
            mark: "IC",
            color: hsla(0xB9B9C0),
            shape: CoverShape::Square,
        },
        UiAlbum {
            title: "For Emma, Forever Ago",
            artist: "Bon Iver",
            year: "2007",
            mark: "FE",
            color: hsla(0x4B4B52),
            shape: CoverShape::Circle,
        },
    ]
});

pub fn format_duration(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// 当前曲目的专辑/封面色：演示曲目取静态数据，真实曲目用 ID 选一个稳定中性色。
fn track_color(track: &TrackInfo) -> Hsla {
    if let Some(ui) = TRACKS.iter().find(|item| item.title == track.title()) {
        return ui.color;
    }
    const COLORS: [u32; 4] = [0x303035, 0x45454B, 0x5A5A61, 0x77777E];
    Hsla::from(rgb(COLORS[(track.id() % COLORS.len() as u64) as usize]))
}

/// 沉浸页背景不能是固定值：用当前曲目色给基础暗色轻微染色。
pub(super) fn immersive_tint(track: Option<&TrackInfo>) -> Hsla {
    let base = metrics::immersive_background();
    metrics::mix(base, track.map(track_color).unwrap_or(base), 0.30)
}
