//! 展示辅助：只保留由真实数据派生的视觉参数，不再存放任何演示内容。

use gpui::{rgb, Hsla};
use reyalpcisum_core::player::model::TrackInfo;

use super::metrics;

/// 沉浸页背景按真实曲目 ID 取稳定中性色，给基础暗色轻微染色。
pub(super) fn immersive_tint(track: Option<&TrackInfo>) -> Hsla {
    const COLORS: [u32; 4] = [0x303035, 0x45454B, 0x5A5A61, 0x77777E];
    let base = metrics::immersive_background();
    match track {
        Some(track) => {
            let tint = Hsla::from(rgb(COLORS[(track.id() % COLORS.len() as u64) as usize]));
            metrics::mix(base, tint, 0.30)
        }
        None => base,
    }
}
