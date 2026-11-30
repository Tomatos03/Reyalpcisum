//! 纯歌词投影：把时间轴 + 当前位置换算成桌面歌词的两行。
//!
//! 主程序与 OSD 线程共用这份计算，避免沉浸页和桌面歌词出现分歧。

use std::time::Duration;

use crate::{OsdFrame, OsdLine};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineLine {
    pub time: Duration,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Projection {
    pub first: OsdLine,
    pub second: Option<OsdLine>,
}

/// 两行一组：先点亮第一行，再点亮第二行；结束后进入下一组。
pub fn project(lines: &[TimelineLine], position: Duration) -> Projection {
    let Some(active) = lines.iter().rposition(|line| line.time <= position) else {
        return Projection::default();
    };
    let pair_start = (active / 2) * 2;
    Projection {
        first: project_line(lines, position, pair_start),
        second: lines
            .get(pair_start + 1)
            .map(|_| project_line(lines, position, pair_start + 1)),
    }
}

fn project_line(lines: &[TimelineLine], position: Duration, index: usize) -> OsdLine {
    let line = &lines[index];
    let chars: Vec<char> = line.text.chars().collect();
    let end = lines
        .get(index + 1)
        .map(|next| next.time)
        .unwrap_or_else(|| line.time + Duration::from_secs(2));
    let span = end.saturating_sub(line.time);
    let filled = if span.is_zero() {
        chars.len()
    } else {
        let elapsed = position.saturating_sub(line.time);
        ((elapsed.as_secs_f64() / span.as_secs_f64()) * chars.len() as f64) as usize
    }
    .min(chars.len());
    OsdLine {
        current: chars[..filled].iter().collect(),
        pending: chars[filled..].iter().collect(),
    }
}

impl From<Projection> for OsdFrame {
    fn from(projection: Projection) -> Self {
        Self {
            first: projection.first,
            second: projection.second,
            playing: false,
        }
    }
}
