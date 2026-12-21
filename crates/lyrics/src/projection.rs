//! 纯歌词投影：把时间轴 + 当前位置换算成桌面歌词的槽位内容。
//!
//! 主程序与 OSD 线程共用这份计算，避免沉浸页和桌面歌词出现分歧。

use std::time::Duration;

use crate::{OsdFrame, OsdLine, OsdSlot};

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct TimelineChar {
    pub start: Duration,
    pub duration: Duration,
    pub len: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct TimelineLine {
    pub time: Duration,
    pub text: String,
    pub chars: Vec<TimelineChar>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Projection {
    /// 左上槽位；单行模式下就是活跃行。
    pub first: OsdLine,
    /// 右下槽位；单行或没有下一行时为 `None`。
    pub second: Option<OsdLine>,
    /// 活跃行所在的槽位，渲染器据此选择强调色。
    pub active_slot: OsdSlot,
    /// 滚动双行的完整视图；交错 / 单行模式恒为 `None`。
    pub scroll_two_line: Option<ScrollTwoLineView>,
}

/// 滚动双行的纯投影结果：当前行与下一行。
///
/// 下一行只保留整行文本，不参与逐字填充；当前行携带逐字进度。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScrollTwoLineView {
    pub active: OsdLine,
    pub next: Option<String>,
    pub active_index: usize,
    /// 活跃行起始时间，仅用于 OSD 换行检测。
    pub active_time: Duration,
}

impl Projection {
    /// 当前活跃行（用于判断投影是否为空）。
    pub fn active_line(&self) -> &OsdLine {
        match self.active_slot {
            OsdSlot::Second => self.second.as_ref().unwrap_or(&self.first),
            OsdSlot::First => &self.first,
        }
    }

    /// 时间轴为空或尚未开始播放时没有可显示的行。
    pub fn is_empty(&self) -> bool {
        let line = self.active_line();
        line.current.is_empty() && line.pending.is_empty()
    }
}

/// 按当前配置投影：0 = 双行（交错 / 滚动由样式决定），1 = 单行。
///
/// 主程序与 OSD 线程都走这里，保证两边对活跃槽位的判断一致。
pub fn project(lines: &[TimelineLine], position: Duration) -> Projection {
    project_with_mode(
        lines,
        position,
        crate::config::display_mode(),
        crate::config::two_line_style(),
    )
}

/// 双行交错：设活跃行索引为 `i`。
///
/// - `i` 为偶数：左上 = `lines[i]`（活跃），右下 = `lines[i + 1]`（下一行）；
/// - `i` 为奇数：左上 = `lines[i + 1]`（下一行），右下 = `lines[i]`（活跃）。
///
/// 没有下一行时对应槽位留空，不会 panic。单行模式只返回活跃行；
/// 双行 + 滚动样式填充 `scroll_two_line`。
fn project_with_mode(
    lines: &[TimelineLine],
    position: Duration,
    mode: u8,
    two_line_style: u8,
) -> Projection {
    let Some(first_line) = lines.first() else {
        return Projection::default();
    };
    // 前奏阶段：位置早于第一句时间时，把第一句作为当前行展示，进度固定为 0。
    if position < first_line.time {
        return prelude_projection(lines, mode, two_line_style);
    }

    let Some(fallback_active) = lines.iter().rposition(|line| line.time <= position) else {
        return Projection::default();
    };

    if mode == 1 {
        return Projection {
            first: project_line(lines, position, fallback_active),
            second: None,
            active_slot: OsdSlot::First,
            scroll_two_line: None,
        };
    }

    if mode == 0 && two_line_style == crate::config::TWO_LINE_STYLE_SCROLL {
        let active_line = project_line(lines, position, fallback_active);
        let view = ScrollTwoLineView {
            active: active_line.clone(),
            next: lines.get(fallback_active + 1).map(|line| line.text.clone()),
            active_index: fallback_active,
            active_time: lines[fallback_active].time,
        };
        return Projection {
            first: active_line,
            second: None,
            active_slot: OsdSlot::First,
            scroll_two_line: Some(view),
        };
    }

    // 交错双行：当前行必须完成填充后才让下一行接管活跃状态，
    // 即使下一行开始时间与当前行最后一个字符的时间段重叠。
    let active = alternate_active_index(lines, position).unwrap_or(fallback_active);

    if active % 2 == 0 {
        Projection {
            first: project_line(lines, position, active),
            second: lines
                .get(active + 1)
                .map(|_| project_line(lines, position, active + 1)),
            active_slot: OsdSlot::First,
            scroll_two_line: None,
        }
    } else {
        Projection {
            first: lines
                .get(active + 1)
                .map(|_| project_line(lines, position, active + 1))
                .unwrap_or_default(),
            second: Some(project_line(lines, position, active)),
            active_slot: OsdSlot::Second,
            scroll_two_line: None,
        }
    }
}

/// 前奏阶段的投影：活跃行固定为第 0 行，且所有槽位进度均为 0。
///
/// 不能直接复用 `project_line`：带逐字时间的首句可能存在早于行时间戳的字符
/// 起点，按绝对位置计算会提前点亮。
fn prelude_projection(lines: &[TimelineLine], mode: u8, two_line_style: u8) -> Projection {
    let first = prelude_line(&lines[0]);

    if mode == 1 {
        return Projection {
            first,
            second: None,
            active_slot: OsdSlot::First,
            scroll_two_line: None,
        };
    }

    if mode == 0 && two_line_style == crate::config::TWO_LINE_STYLE_SCROLL {
        let view = ScrollTwoLineView {
            active: first.clone(),
            next: lines.get(1).map(|line| line.text.clone()),
            active_index: 0,
            active_time: lines[0].time,
        };
        return Projection {
            first,
            second: None,
            active_slot: OsdSlot::First,
            scroll_two_line: Some(view),
        };
    }

    // 交错双行：活跃下标为 0（偶数），左上为第一句，右下为第二句。
    Projection {
        first,
        second: lines.get(1).map(prelude_line),
        active_slot: OsdSlot::First,
        scroll_two_line: None,
    }
}

/// 前奏阶段的一行：整行文本保持待唱，进度恒为 0。
fn prelude_line(line: &TimelineLine) -> OsdLine {
    OsdLine {
        current: String::new(),
        pending: line.text.clone(),
        partial: 0.0,
    }
}

/// 交错双行的活跃行下标：按时间顺序逐行推进，但当前行在自己的填充完成之前
/// 不得被下一行替换。
///
/// 普通行（没有逐字时间）在下一行开始时间恰好填满；带逐字时间的行以最后一个
/// 字符时间段结束时刻为准。切换时刻取 `max(下一行开始时间, 当前行完成时间)`，
/// 因此提前开始的下一行会等待当前行填充完成，而间隔中的当前行保持活跃。
fn alternate_active_index(lines: &[TimelineLine], position: Duration) -> Option<usize> {
    let mut active = None;
    for (index, line) in lines.iter().enumerate() {
        if line.time > position {
            break;
        }
        active = Some(index);
        let Some(next) = lines.get(index + 1) else {
            break;
        };
        let switch_at = next.time.max(line_complete_at(lines, index));
        if position < switch_at {
            break;
        }
    }
    active
}

/// 一行歌词完成填充的时刻。
///
/// 有逐字时间时取所有字符时间段的最晚结束时间；没有逐字时间时沿用行级线性
/// 推进规则，在下一行开始时间填满（末行没有下一行，不再发生切换）。
fn line_complete_at(lines: &[TimelineLine], index: usize) -> Duration {
    let line = &lines[index];
    if let Some(end) = line
        .chars
        .iter()
        .map(|ch| ch.start.saturating_add(ch.duration))
        .max()
    {
        return end;
    }
    lines
        .get(index + 1)
        .map(|next| next.time)
        .unwrap_or_else(|| line.time.saturating_add(Duration::from_secs(2)))
}

/// 按真实字符时间计算填充进度，语义与核心库的 `LyricLine::progress_at` 一致。
///
/// 返回 `(filled_bytes, partial)`：`filled_bytes` 是当前字符之前的 UTF-8 字节
/// 数，`partial` 是当前字符内的比例；空隙、首字符前与末字符后均为 0。
pub fn char_progress(chars: &[TimelineChar], text_len: usize, position: Duration) -> (usize, f32) {
    if chars.is_empty() {
        return (0, 0.0);
    }

    let mut filled = 0usize;
    for ch in chars {
        if position < ch.start {
            return (filled.min(text_len), 0.0);
        }
        let end = ch.start.saturating_add(ch.duration);
        if position >= end {
            filled += ch.len;
            continue;
        }
        let elapsed = position.saturating_sub(ch.start).as_secs_f64();
        let partial = (elapsed / ch.duration.as_secs_f64()) as f32;
        return (filled.min(text_len), partial.clamp(0.0, 1.0));
    }

    (text_len, 0.0)
}

fn project_line(lines: &[TimelineLine], position: Duration, index: usize) -> OsdLine {
    let line = &lines[index];
    if !line.chars.is_empty() {
        let (filled_bytes, partial) = char_progress(&line.chars, line.text.len(), position);
        let filled_bytes = floor_char_boundary(&line.text, filled_bytes);
        return OsdLine {
            current: line.text[..filled_bytes].to_string(),
            pending: line.text[filled_bytes..].to_string(),
            partial,
        };
    }

    let chars: Vec<char> = line.text.chars().collect();
    let end = lines
        .get(index + 1)
        .map(|next| next.time)
        .unwrap_or_else(|| line.time + Duration::from_secs(2));
    let span = end.saturating_sub(line.time);
    // `partial` 是 `pending` 第一个字符内已经点亮的比例：整字边界由
    // `filled` 推进，字内进度由 `partial` 交给渲染层做水平分割。
    let (filled, partial) = if span.is_zero() {
        (chars.len(), 0.0)
    } else {
        let elapsed = position.saturating_sub(line.time);
        let ratio = (elapsed.as_secs_f64() / span.as_secs_f64()).clamp(0.0, 1.0);
        let total = ratio * chars.len() as f64;
        let filled = total.floor() as usize;
        if filled < chars.len() {
            (filled, (total - filled as f64) as f32)
        } else {
            (chars.len(), 0.0)
        }
    };
    let filled = filled.min(chars.len());
    OsdLine {
        current: chars[..filled].iter().collect(),
        pending: chars[filled..].iter().collect(),
        partial: partial.clamp(0.0, 1.0),
    }
}

/// 把可能落在多字节字符中间的字节下标回退到最近的字符边界。
fn floor_char_boundary(text: &str, bytes: usize) -> usize {
    let mut bytes = bytes.min(text.len());
    while bytes > 0 && !text.is_char_boundary(bytes) {
        bytes -= 1;
    }
    bytes
}

impl From<Projection> for OsdFrame {
    fn from(projection: Projection) -> Self {
        Self {
            first: projection.first,
            second: projection.second,
            active_slot: projection.active_slot,
            playing: false,
            // 普通投影结果永远是真实歌词，不按占位居中处理。
            centered_hint: false,
            scroll_two_line: projection.scroll_two_line,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timeline(texts: &[&str]) -> Vec<TimelineLine> {
        texts
            .iter()
            .enumerate()
            .map(|(index, text)| TimelineLine {
                time: Duration::from_secs(index as u64),
                text: (*text).to_string(),
                chars: Vec::new(),
            })
            .collect()
    }

    fn text_of(line: &OsdLine) -> String {
        format!("{}{}", line.current, line.pending)
    }

    #[test]
    fn projected_frame_is_not_a_centered_hint() {
        let lines = timeline(&["第一行", "第二行"]);
        let frame: OsdFrame = project_with_mode(&lines, Duration::from_millis(500), 0, 0).into();
        assert!(!frame.centered_hint, "普通歌词投影不得标记为占位帧");
    }

    #[test]
    fn even_active_sits_top_left_with_next_bottom_right() {
        let lines = timeline(&["第一行", "第二行", "第三行"]);
        let projection = project_with_mode(&lines, Duration::from_millis(500), 0, 0);

        assert_eq!(projection.active_slot, OsdSlot::First);
        assert_eq!(text_of(&projection.first), "第一行");
        assert_eq!(
            projection.second.as_ref().map(text_of).as_deref(),
            Some("第二行")
        );
    }

    #[test]
    fn odd_active_sits_bottom_right_and_shows_next_top_left() {
        let lines = timeline(&["第一行", "第二行", "第三行"]);
        let projection = project_with_mode(&lines, Duration::from_millis(1_500), 0, 0);

        assert_eq!(projection.active_slot, OsdSlot::Second);
        assert_eq!(text_of(&projection.first), "第三行");
        assert_eq!(
            projection.second.as_ref().map(text_of).as_deref(),
            Some("第二行")
        );
    }

    #[test]
    fn second_active_returns_to_top_left() {
        let lines = timeline(&["第一行", "第二行", "第三行", "第四行"]);
        let projection = project_with_mode(&lines, Duration::from_millis(2_500), 0, 0);

        assert_eq!(projection.active_slot, OsdSlot::First);
        assert_eq!(text_of(&projection.first), "第三行");
        assert_eq!(
            projection.second.as_ref().map(text_of).as_deref(),
            Some("第四行")
        );
    }

    #[test]
    fn last_line_without_next_leaves_empty_slot() {
        // 偶数尾行：右下槽位为空，活跃行仍在左上。
        let even = timeline(&["第一行", "第二行", "第三行"]);
        let projection = project_with_mode(&even, Duration::from_millis(2_500), 0, 0);
        assert_eq!(projection.active_slot, OsdSlot::First);
        assert!(projection.second.is_none());
        assert_eq!(text_of(projection.active_line()), "第三行");

        // 奇数尾行：左上槽位为空，活跃行在右下。
        let odd = timeline(&["第一行", "第二行", "第三行", "第四行"]);
        let projection = project_with_mode(&odd, Duration::from_millis(3_500), 0, 0);
        assert_eq!(projection.active_slot, OsdSlot::Second);
        assert!(projection.first.current.is_empty() && projection.first.pending.is_empty());
        assert_eq!(text_of(projection.active_line()), "第四行");
    }

    #[test]
    fn single_mode_only_returns_active_line() {
        let lines = timeline(&["第一行", "第二行", "第三行"]);
        let projection = project_with_mode(&lines, Duration::from_millis(1_500), 1, 0);

        assert_eq!(projection.active_slot, OsdSlot::First);
        assert!(projection.second.is_none());
        assert_eq!(text_of(&projection.first), "第二行");
    }

    /// 4 个字 / 4 秒：字内进度按字符数量等比推进。
    fn four_chars() -> Vec<TimelineLine> {
        vec![
            TimelineLine {
                time: Duration::ZERO,
                text: "国国国国".to_string(),
                chars: Vec::new(),
            },
            // 下一行决定本行的 span，但不影响直接投影第 0 行的结果。
            TimelineLine {
                time: Duration::from_secs(4),
                text: "下一行".to_string(),
                chars: Vec::new(),
            },
        ]
    }

    #[test]
    fn partial_splits_the_transitioning_char() {
        let lines = four_chars();

        let half = project_line(&lines, Duration::from_millis(500), 0);
        assert_eq!(half.current, "");
        assert_eq!(half.pending, "国国国国");
        assert!((half.partial - 0.5).abs() < 1e-3, "{half:?}");

        let one_and_half = project_line(&lines, Duration::from_millis(1_500), 0);
        assert_eq!(one_and_half.current, "国");
        assert_eq!(one_and_half.pending, "国国国");
        assert!(
            (one_and_half.partial - 0.5).abs() < 1e-3,
            "{one_and_half:?}"
        );
    }

    #[test]
    fn partial_is_zero_once_the_line_completes() {
        let lines = four_chars();
        for ms in [4_000, 5_000, 60_000] {
            let line = project_line(&lines, Duration::from_millis(ms), 0);
            assert!(line.pending.is_empty(), "{ms}ms: {line:?}");
            assert_eq!(line.partial, 0.0, "{ms}ms: {line:?}");
            assert_eq!(line.current, "国国国国");
        }
    }

    #[test]
    fn partial_stays_in_range_when_position_runs_backwards() {
        let lines = vec![TimelineLine {
            time: Duration::from_secs(10),
            text: "测试".to_string(),
            chars: Vec::new(),
        }];
        // 位置早于行起点：按 0 处理，不出现负进度。
        let line = project_line(&lines, Duration::ZERO, 0);
        assert_eq!(line.current, "");
        assert_eq!(line.pending, "测试");
        assert_eq!(line.partial, 0.0);

        // 非单调时间轴：span 归零视为整行完成，不出现 > 1 的进度。
        let inverted = vec![
            TimelineLine {
                time: Duration::from_secs(5),
                text: "前一".to_string(),
                chars: Vec::new(),
            },
            TimelineLine {
                time: Duration::from_secs(1),
                text: "后一".to_string(),
                chars: Vec::new(),
            },
        ];
        let line = project_line(&inverted, Duration::from_secs(5), 0);
        assert_eq!(line.current, "前一");
        assert!(line.pending.is_empty());
        assert_eq!(line.partial, 0.0);
    }

    #[test]
    fn current_plus_pending_always_equals_the_original_text() {
        let text = "国Ag，。";
        let lines = vec![TimelineLine {
            time: Duration::ZERO,
            text: text.to_string(),
            chars: Vec::new(),
        }];
        for ms in 0..5_000 {
            let line = project_line(&lines, Duration::from_millis(ms * 2), 0);
            assert_eq!(format!("{}{}", line.current, line.pending), text);
            assert!((0.0..=1.0).contains(&line.partial));
        }
    }

    #[test]
    fn scroll_two_line_has_active_and_next() {
        let lines = timeline(&["第一行", "第二行", "第三行"]);
        let projection = project_with_mode(&lines, Duration::from_millis(1_500), 0, 1);
        let view = projection
            .scroll_two_line
            .as_ref()
            .expect("滚动双行应填充视图");

        assert_eq!(text_of(&view.active), "第二行");
        assert_eq!(view.next.as_deref(), Some("第三行"));
        assert_eq!(view.active_index, 1);
        assert_eq!(view.active_time, Duration::from_secs(1));
        // 空判断：first 放活跃行，second 为空。
        assert_eq!(text_of(&projection.first), "第二行");
        assert!(projection.second.is_none());
        assert_eq!(projection.active_slot, OsdSlot::First);
    }

    #[test]
    fn scroll_two_line_first_and_last_leave_missing_side_empty() {
        let lines = timeline(&["第一行", "第二行", "第三行"]);

        let first = project_with_mode(&lines, Duration::from_millis(0), 0, 1);
        let first = first.scroll_two_line.expect("首行应有滚动视图");
        assert_eq!(text_of(&first.active), "第一行");
        assert_eq!(first.next.as_deref(), Some("第二行"));
        assert_eq!(first.active_index, 0);

        let last = project_with_mode(&lines, Duration::from_millis(2_500), 0, 1);
        let last = last.scroll_two_line.expect("末行应有滚动视图");
        assert_eq!(text_of(&last.active), "第三行");
        assert!(last.next.is_none());
        assert_eq!(last.active_index, 2);
    }

    #[test]
    fn scroll_two_line_single_lyric_has_no_next() {
        let lines = timeline(&["只有一行"]);
        let projection = project_with_mode(&lines, Duration::ZERO, 0, 1);
        let view = projection.scroll_two_line.expect("单行歌词也应有滚动视图");
        assert_eq!(text_of(&view.active), "只有一行");
        assert!(view.next.is_none());
    }

    #[test]
    fn scroll_two_line_keeps_partial_progress_on_active_line() {
        let lines = four_chars();
        let projection = project_with_mode(&lines, Duration::from_millis(500), 0, 1);
        let view = projection.scroll_two_line.expect("滚动视图");
        assert_eq!(view.active.current, "");
        assert_eq!(view.active.pending, "国国国国");
        assert!((view.active.partial - 0.5).abs() < 1e-3, "{view:?}");
    }

    /// 基准：逐帧投影（每帧都会被 OSD 主循环调用）。
    ///
    /// `cargo test -p reyalpcisum-desktop-lyrics --release -- \
    ///   --ignored --nocapture --test-threads=1 bench_`
    #[test]
    #[ignore = "performance benchmark"]
    fn bench_project_frames() {
        let lines: Vec<TimelineLine> = (0..120)
            .map(|index| TimelineLine {
                time: Duration::from_millis(index * 5_000),
                text: format!("第 {index} 行歌词内容测试文本"),
                chars: Vec::new(),
            })
            .collect();
        const FRAMES: u32 = 2_000;
        let start = std::time::Instant::now();
        let mut sum = 0usize;
        for index in 0..FRAMES {
            let position = Duration::from_millis((index as u64 * 997) % 600_000);
            let projection = project_with_mode(&lines, position, 0, 0);
            sum += projection.first.current.len();
        }
        println!(
            "project frame: {:?}/frame ({FRAMES} frames, checksum {sum})",
            start.elapsed() / FRAMES
        );
    }

    #[test]
    fn alternate_and_single_modes_leave_scroll_view_empty() {
        let lines = timeline(&["第一行", "第二行"]);
        for (mode, style) in [(0, 0), (1, 0), (1, 1)] {
            let projection = project_with_mode(&lines, Duration::from_millis(500), mode, style);
            assert!(
                projection.scroll_two_line.is_none(),
                "mode {mode} style {style}"
            );
        }
    }

    /// 四字非均匀逐字时间：0-100、100-1000、1000-1100、1100-2000ms。
    fn yrc_four_chars() -> Vec<TimelineLine> {
        vec![
            TimelineLine {
                time: Duration::ZERO,
                text: "甲乙丙丁".to_string(),
                chars: vec![
                    TimelineChar {
                        start: Duration::ZERO,
                        duration: Duration::from_millis(100),
                        len: 3,
                    },
                    TimelineChar {
                        start: Duration::from_millis(100),
                        duration: Duration::from_millis(900),
                        len: 3,
                    },
                    TimelineChar {
                        start: Duration::from_millis(1_000),
                        duration: Duration::from_millis(100),
                        len: 3,
                    },
                    TimelineChar {
                        start: Duration::from_millis(1_100),
                        duration: Duration::from_millis(900),
                        len: 3,
                    },
                ],
            },
            TimelineLine {
                time: Duration::from_millis(2_000),
                text: "下一行".to_string(),
                chars: Vec::new(),
            },
        ]
    }

    #[test]
    fn char_progress_uses_real_char_times_instead_of_line_linear_interpolation() {
        let lines = yrc_four_chars();
        let position = Duration::from_millis(500);

        // 真实字符时间：第一字 100ms 已唱完，第二字走了一半（400/900）。
        let (filled, partial) = char_progress(&lines[0].chars, lines[0].text.len(), position);
        assert_eq!(filled, 3);
        assert!((partial - 400.0 / 900.0).abs() < 1e-3, "{partial}");

        // 旧的线性逻辑按「本行到下一行」分配：500/2000 = 25%，只点亮一个字。
        let linear_lines = vec![
            TimelineLine {
                time: Duration::ZERO,
                text: "甲乙丙丁".to_string(),
                chars: Vec::new(),
            },
            TimelineLine {
                time: Duration::from_millis(2_000),
                text: "下一行".to_string(),
                chars: Vec::new(),
            },
        ];
        let linear = project_line(&linear_lines, position, 0);
        assert_eq!(linear.current, "甲");
        assert_eq!(linear.pending, "乙丙丁");
        assert_eq!(linear.partial, 0.0);

        // 逐字时间下同一时刻第二个字已经进入字内半程。
        let yrc_lines = std::slice::from_ref(&lines[0]);
        let line = project_line(yrc_lines, position, 0);
        assert_eq!(line.current, "甲");
        assert_eq!(line.pending, "乙丙丁");
        assert!((line.partial - 400.0 / 900.0).abs() < 1e-3, "{line:?}");
    }

    #[test]
    fn yrc_current_plus_pending_always_equals_the_line_text() {
        let lines = yrc_four_chars();
        let text = &lines[0].text;
        for ms in 0..2_200 {
            let line = project_line(&lines, Duration::from_millis(ms), 0);
            assert_eq!(
                format!("{}{}", line.current, line.pending),
                *text,
                "{ms}ms: {line:?}"
            );
            assert!((0.0..=1.0).contains(&line.partial));
        }
    }

    #[test]
    fn yrc_partial_increases_inside_a_char_and_resets_at_the_next() {
        let line = TimelineLine {
            time: Duration::ZERO,
            text: "甲乙".to_string(),
            chars: vec![
                TimelineChar {
                    start: Duration::ZERO,
                    duration: Duration::from_millis(1_000),
                    len: 3,
                },
                TimelineChar {
                    start: Duration::from_millis(1_000),
                    duration: Duration::from_millis(1_000),
                    len: 3,
                },
            ],
        };

        let early = project_line(std::slice::from_ref(&line), Duration::from_millis(250), 0);
        let late = project_line(std::slice::from_ref(&line), Duration::from_millis(750), 0);
        assert!((early.partial - 0.25).abs() < 1e-3, "{early:?}");
        assert!((late.partial - 0.75).abs() < 1e-3, "{late:?}");
        assert!(early.partial < late.partial);

        // 跨过字符边界后 partial 归零，整字推进。
        let boundary = project_line(std::slice::from_ref(&line), Duration::from_millis(1_000), 0);
        assert_eq!(boundary.current, "甲");
        assert_eq!(boundary.pending, "乙");
        assert_eq!(boundary.partial, 0.0);

        let second = project_line(std::slice::from_ref(&line), Duration::from_millis(1_500), 0);
        assert!((second.partial - 0.5).abs() < 1e-3, "{second:?}");
    }

    #[test]
    fn empty_chars_keep_the_existing_linear_projection() {
        let lines = four_chars();
        let line = project_line(&lines, Duration::from_millis(1_500), 0);
        assert_eq!(line.current, "国");
        assert_eq!(line.pending, "国国国");
        assert!((line.partial - 0.5).abs() < 1e-3, "{line:?}");
        assert_eq!(
            char_progress(&[], lines[0].text.len(), Duration::ZERO),
            (0, 0.0)
        );
    }

    /// 按「每字一个时间段」构造带逐字时间的歌词行。
    fn yrc_line(time_ms: u64, text: &str, timings: &[(u64, u64)]) -> TimelineLine {
        let chars: Vec<TimelineChar> = text
            .chars()
            .zip(timings.iter())
            .map(|(ch, (start_ms, duration_ms))| TimelineChar {
                start: Duration::from_millis(*start_ms),
                duration: Duration::from_millis(*duration_ms),
                len: ch.len_utf8(),
            })
            .collect();
        assert_eq!(chars.len(), text.chars().count());
        TimelineLine {
            time: Duration::from_millis(time_ms),
            text: text.to_string(),
            chars,
        }
    }

    #[test]
    fn alternate_holds_current_line_until_last_char_finishes_overlapping_next() {
        // 第 0 行：0-2000ms 唱完；第 1 行在 500ms 就提前开始；第 2 行在 3000ms。
        let lines = vec![
            yrc_line(0, "甲乙", &[(0, 1_000), (1_000, 1_000)]),
            yrc_line(500, "丙丁", &[(500, 500), (1_000, 500)]),
            yrc_line(3_000, "戊己", &[(3_000, 500), (3_500, 500)]),
        ];

        for ms in [0, 500, 1_000, 1_500, 1_999] {
            let projection = project_with_mode(&lines, Duration::from_millis(ms), 0, 0);
            assert_eq!(projection.active_slot, OsdSlot::First, "{ms}ms");
            assert_eq!(text_of(projection.active_line()), "甲乙", "{ms}ms");
            assert_eq!(
                projection.second.as_ref().map(text_of).as_deref(),
                Some("丙丁"),
                "{ms}ms"
            );
        }

        // 第 0 行在 2000ms 完整填充后，才切换为第 1 行右下活跃、第 2 行左上待唱。
        let switched = project_with_mode(&lines, Duration::from_millis(2_000), 0, 0);
        assert_eq!(switched.active_slot, OsdSlot::Second);
        assert_eq!(text_of(switched.active_line()), "丙丁");
        assert_eq!(text_of(&switched.first), "戊己");
        // 第 1 行在 500-1500ms 已经唱完，切换时保持完成态。
        assert!(switched.second.as_ref().unwrap().pending.is_empty());

        // 第 2 行在 3000ms 成为左上活跃行；第 1 行不被提前提升到左上。
        let third = project_with_mode(&lines, Duration::from_millis(3_000), 0, 0);
        assert_eq!(third.active_slot, OsdSlot::First);
        assert_eq!(text_of(&third.first), "戊己");
        assert!(third.second.is_none());
    }

    #[test]
    fn alternate_slots_strictly_alternate_across_six_lines() {
        let lines: Vec<TimelineLine> = (0..6)
            .map(|index| TimelineLine {
                time: Duration::from_secs(index),
                text: format!("第{index}行"),
                chars: Vec::new(),
            })
            .collect();

        let mut slots = Vec::new();
        for index in 0..6usize {
            let projection = project_with_mode(
                &lines,
                Duration::from_millis(index as u64 * 1_000 + 500),
                0,
                0,
            );
            let expected_slot = if index % 2 == 0 {
                OsdSlot::First
            } else {
                OsdSlot::Second
            };
            assert_eq!(projection.active_slot, expected_slot, "line {index}");
            assert_eq!(text_of(projection.active_line()), format!("第{index}行"));
            if lines.get(index + 1).is_some() {
                let next_text = format!("第{}行", index + 1);
                match expected_slot {
                    OsdSlot::First => {
                        assert_eq!(
                            projection.second.as_ref().map(text_of).as_deref(),
                            Some(next_text.as_str())
                        );
                    }
                    OsdSlot::Second => {
                        assert_eq!(text_of(&projection.first), next_text);
                    }
                }
            }
            slots.push(projection.active_slot);
        }
        assert_eq!(
            slots,
            [
                OsdSlot::First,
                OsdSlot::Second,
                OsdSlot::First,
                OsdSlot::Second,
                OsdSlot::First,
                OsdSlot::Second,
            ]
        );
    }

    #[test]
    fn alternate_seek_reprojects_line_progress_and_slot() {
        let lines = vec![
            yrc_line(0, "甲乙", &[(0, 1_000), (1_000, 500)]),
            yrc_line(100, "丙", &[(100, 500)]),
            yrc_line(2_000, "丁戊", &[(2_000, 1_000), (3_000, 1_000)]),
        ];

        // 向后 seek 到第 0 行内部：仍停在第 0 行左上，进度随位置变化。
        let back = project_with_mode(&lines, Duration::from_millis(500), 0, 0);
        assert_eq!(back.active_slot, OsdSlot::First);
        assert_eq!(text_of(back.active_line()), "甲乙");
        assert_eq!(back.active_line().current, "");
        assert!((back.active_line().partial - 0.5).abs() < 1e-3);

        // 向前 seek 到第 0 行完成、第 1 行也已完成且第 2 行尚未开始：
        // 保持第 1 行为活跃，不提前切到第 2 行。
        let held = project_with_mode(&lines, Duration::from_millis(1_800), 0, 0);
        assert_eq!(held.active_slot, OsdSlot::Second);
        assert_eq!(text_of(held.active_line()), "丙");
        assert_eq!(text_of(&held.first), "丁戊");

        // 再向前 seek 到第 2 行开始后：立即定位到第 2 行左上。
        let forward = project_with_mode(&lines, Duration::from_millis(2_500), 0, 0);
        assert_eq!(forward.active_slot, OsdSlot::First);
        assert_eq!(text_of(&forward.first), "丁戊");
        assert!(forward.first.current.is_empty());
        assert!(forward.second.is_none());
    }

    #[test]
    fn alternate_handles_same_time_lines_without_double_active() {
        // 两行同时开始且都带逐字时间：按顺序逐行激活，任一时刻只有一个活跃槽位。
        let lines = vec![
            yrc_line(1_000, "第一", &[(1_000, 500), (1_500, 500)]),
            yrc_line(1_000, "第二", &[(1_000, 500), (1_500, 500)]),
        ];
        let first = project_with_mode(&lines, Duration::from_millis(1_200), 0, 0);
        assert_eq!(first.active_slot, OsdSlot::First);
        assert_eq!(text_of(first.active_line()), "第一");
        assert_eq!(first.second.as_ref().map(text_of).as_deref(), Some("第二"));

        let second = project_with_mode(&lines, Duration::from_millis(2_000), 0, 0);
        assert_eq!(second.active_slot, OsdSlot::Second);
        assert_eq!(text_of(second.active_line()), "第二");
        assert!(second.first.current.is_empty() && second.first.pending.is_empty());
    }

    #[test]
    fn alternate_single_line_and_last_line_do_not_panic() {
        let single = vec![TimelineLine {
            time: Duration::ZERO,
            text: "只有一行".to_string(),
            chars: Vec::new(),
        }];
        let projection = project_with_mode(&single, Duration::from_secs(10), 0, 0);
        assert_eq!(projection.active_slot, OsdSlot::First);
        assert_eq!(text_of(&projection.first), "只有一行");
        assert!(projection.second.is_none());

        // 奇数行作为末行：右下活跃，左上留空。
        let odd_last = timeline(&["第一行", "第二行"]);
        let projection = project_with_mode(&odd_last, Duration::from_millis(1_500), 0, 0);
        assert_eq!(projection.active_slot, OsdSlot::Second);
        assert_eq!(text_of(projection.active_line()), "第二行");
        assert!(projection.first.current.is_empty() && projection.first.pending.is_empty());
    }

    #[test]
    fn alternate_without_yrc_keeps_linear_progress_until_next_line_time() {
        let lines = four_chars();
        let before = project_with_mode(&lines, Duration::from_millis(3_999), 0, 0);
        assert_eq!(before.active_slot, OsdSlot::First);
        assert_eq!(text_of(&before.first), "国国国国");
        assert_eq!(before.first.current, "国国国");
        assert_eq!(before.first.pending, "国");
        assert!((before.first.partial - 0.999).abs() < 1e-3);

        let after = project_with_mode(&lines, Duration::from_millis(4_000), 0, 0);
        assert_eq!(after.active_slot, OsdSlot::Second);
        assert_eq!(text_of(after.active_line()), "下一行");
        assert!(after.first.current.is_empty() && after.first.pending.is_empty());
    }

    #[test]
    fn single_and_scroll_modes_keep_their_existing_active_selection() {
        // 单行 / 滚动模式仍按「不晚于当前位置的最后一行」选择活跃行，
        // 不被交错模式的完成保持规则改变。
        let lines = vec![
            yrc_line(0, "甲乙", &[(0, 1_000), (1_000, 1_000)]),
            yrc_line(500, "丙丁", &[(500, 500), (1_000, 500)]),
        ];

        let single = project_with_mode(&lines, Duration::from_millis(600), 1, 0);
        assert_eq!(text_of(&single.first), "丙丁");

        let scroll = project_with_mode(&lines, Duration::from_millis(600), 0, 1);
        let view = scroll.scroll_two_line.expect("滚动视图");
        assert_eq!(text_of(&view.active), "丙丁");
        assert_eq!(view.active_index, 1);
    }

    #[test]
    fn alternate_continuous_frames_never_switch_before_completion() {
        let lines = vec![
            yrc_line(0, "甲乙", &[(0, 800), (800, 1_200)]),
            yrc_line(300, "丙丁", &[(300, 1_000), (1_300, 1_000)]),
            yrc_line(2_000, "戊己", &[(2_000, 700), (2_700, 700)]),
            yrc_line(3_200, "庚辛", &[(3_200, 500), (3_700, 500)]),
        ];

        let mut last_active: Option<usize> = None;
        let mut transitions = Vec::new();
        for ms in (0..4_200).step_by(10) {
            let projection = project_with_mode(&lines, Duration::from_millis(ms), 0, 0);
            let active = text_of(projection.active_line());
            let slot = projection.active_slot;
            let active_index = lines
                .iter()
                .position(|line| line.text == active)
                .expect("活跃行来自时间轴");
            // 槽位与行下标奇偶严格一致。
            assert_eq!(
                slot,
                if active_index % 2 == 0 {
                    OsdSlot::First
                } else {
                    OsdSlot::Second
                },
                "{ms}ms active={active}"
            );
            if last_active != Some(active_index) {
                if let Some(previous) = last_active {
                    assert_eq!(active_index, previous + 1, "{ms}ms 不得跨行跳转");
                }
                transitions.push((ms, active_index, slot));
                last_active = Some(active_index);
            }
            // 当前行尚未结束前，不能提前提升到下一行。
            if let Some(index) = lines.iter().position(|line| line.text == active) {
                let complete = lines[index]
                    .chars
                    .iter()
                    .map(|ch| ch.start + ch.duration)
                    .max()
                    .unwrap();
                let next_time = lines.get(index + 1).map(|line| line.time);
                if let Some(next_time) = next_time {
                    let switch_at = next_time.max(complete);
                    if Duration::from_millis(ms) < switch_at {
                        let next_active = lines.get(index + 1).map(|line| line.text.as_str());
                        assert_ne!(Some(active.as_str()), next_active, "{ms}ms 提前切换");
                    }
                }
            }
        }

        let sequence: Vec<(u64, usize, OsdSlot)> = transitions;
        assert_eq!(
            sequence,
            vec![
                (0, 0, OsdSlot::First),
                (2_000, 1, OsdSlot::Second),
                (2_300, 2, OsdSlot::First),
                (3_400, 3, OsdSlot::Second),
            ],
            "应恰好按 0→1→2→3 依次切换且槽位交替"
        );
    }

    /// 第一句在 2s 开始的前奏时间轴。
    fn prelude_timeline() -> Vec<TimelineLine> {
        vec![
            TimelineLine {
                time: Duration::from_secs(2),
                text: "第一句".to_string(),
                chars: Vec::new(),
            },
            TimelineLine {
                time: Duration::from_secs(4),
                text: "第二句".to_string(),
                chars: Vec::new(),
            },
        ]
    }

    fn assert_zero_progress(line: &OsdLine, text: &str) {
        assert_eq!(line.current, "", "{line:?}");
        assert_eq!(line.pending, text, "{line:?}");
        assert_eq!(line.partial, 0.0, "{line:?}");
    }

    #[test]
    fn prelude_shows_first_line_at_zero_progress_for_every_mode() {
        let lines = prelude_timeline();

        let single = project_with_mode(&lines, Duration::ZERO, 1, 0);
        assert_eq!(single.active_slot, OsdSlot::First);
        assert!(single.second.is_none());
        assert!(single.scroll_two_line.is_none());
        assert_zero_progress(&single.first, "第一句");
        assert!(!single.is_empty(), "前奏不得被判为空投影");

        let alternate = project_with_mode(&lines, Duration::ZERO, 0, 0);
        assert_eq!(alternate.active_slot, OsdSlot::First);
        assert_zero_progress(&alternate.first, "第一句");
        let second = alternate.second.as_ref().expect("交错双行应展示第二句");
        assert_zero_progress(second, "第二句");
        assert!(alternate.scroll_two_line.is_none());
        assert!(!alternate.is_empty(), "前奏不得被判为空投影");

        let scroll = project_with_mode(&lines, Duration::ZERO, 0, 1);
        assert_eq!(scroll.active_slot, OsdSlot::First);
        assert_zero_progress(&scroll.first, "第一句");
        assert!(scroll.second.is_none());
        let view = scroll.scroll_two_line.as_ref().expect("滚动双行应填充视图");
        assert_zero_progress(&view.active, "第一句");
        assert_eq!(view.next.as_deref(), Some("第二句"));
        assert_eq!(view.active_index, 0);
        assert_eq!(view.active_time, Duration::from_secs(2));
        assert!(!scroll.is_empty(), "前奏不得被判为空投影");

        // 只有第一句时，第二槽与滚动下一行都留空。
        let only_first = vec![lines[0].clone()];
        let alternate = project_with_mode(&only_first, Duration::ZERO, 0, 0);
        assert!(alternate.second.is_none());
        let scroll = project_with_mode(&only_first, Duration::ZERO, 0, 1);
        let view = scroll.scroll_two_line.expect("滚动视图");
        assert!(view.next.is_none());
    }

    #[test]
    fn prelude_ignores_char_timestamps_before_the_line_time() {
        let lines = vec![
            TimelineLine {
                time: Duration::from_secs(5),
                text: "甲乙".to_string(),
                chars: vec![
                    TimelineChar {
                        start: Duration::from_secs(1),
                        duration: Duration::from_secs(1),
                        len: 3,
                    },
                    TimelineChar {
                        start: Duration::from_secs(3),
                        duration: Duration::from_secs(1),
                        len: 3,
                    },
                ],
            },
            TimelineLine {
                time: Duration::from_secs(6),
                text: "丙丁".to_string(),
                chars: vec![TimelineChar {
                    start: Duration::from_secs(2),
                    duration: Duration::from_secs(1),
                    len: 3,
                }],
            },
        ];

        // 位置 4s 早于首句 5s，但逐字时间已经早于当前位置：仍不得提前点亮。
        for (mode, style) in [(1, 0), (0, 0), (0, 1)] {
            let projection = project_with_mode(&lines, Duration::from_secs(4), mode, style);
            assert_zero_progress(&projection.first, "甲乙");
            match (mode, style) {
                (0, 0) => {
                    let second = projection.second.as_ref().expect("交错双行应展示第二句");
                    assert_zero_progress(second, "丙丁");
                }
                (0, 1) => {
                    let view = projection.scroll_two_line.expect("滚动视图");
                    assert_zero_progress(&view.active, "甲乙");
                    assert_eq!(view.next.as_deref(), Some("丙丁"));
                    assert_eq!(view.active_index, 0);
                    assert_eq!(view.active_time, Duration::from_secs(5));
                }
                _ => {}
            }
        }
    }

    #[test]
    fn empty_timeline_remains_an_empty_projection() {
        for (mode, style) in [(1, 0), (0, 0), (0, 1)] {
            for position in [Duration::ZERO, Duration::from_secs(30)] {
                let projection = project_with_mode(&[], position, mode, style);
                assert_eq!(projection, Projection::default());
                assert!(projection.is_empty());
            }
        }
    }

    #[test]
    fn prelude_leaves_at_or_after_first_line_time_unchanged() {
        // 第一句 time == 0 时仍走原有路径。
        let at_zero = timeline(&["第一行", "第二行"]);
        let projection = project_with_mode(&at_zero, Duration::ZERO, 0, 0);
        assert_eq!(projection.active_slot, OsdSlot::First);
        assert_zero_progress(&projection.first, "第一行");

        // position == first.time 时按原有线性进度投影。
        let delayed = prelude_timeline();
        let boundary = project_with_mode(&delayed, Duration::from_secs(2), 0, 0);
        assert_zero_progress(&boundary.first, "第一句");
        let after = project_with_mode(&delayed, Duration::from_secs(3), 0, 0);
        assert_eq!(after.first.current, "第");
        assert_eq!(after.first.pending, "一句");
    }
}
