//! SVG 图标：首次使用时用 resvg 光栅化并缓存为非预乘 RGBA。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Debug)]
pub struct Icon {
    pub pixels: Vec<u8>,
}

fn cache() -> &'static Mutex<HashMap<String, Arc<Icon>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Icon>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn svg(name: &str, color: &str) -> Option<String> {
    let stroke = format!(
        "stroke=\"{color}\" stroke-width=\"1.7\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\""
    );
    let filled = format!("fill=\"{color}\"");
    let body = match name {
        "prev" => format!("<path d=\"M11 5 4 12l7 7V5Zm9 0-7 7 7 7V5Z\" {filled}/>"),
        "play" => format!("<path d=\"m8 5 11 7-11 7Z\" {filled}/>"),
        "pause" => format!("<path d=\"M8 5v14M16 5v14\" {stroke}/>"),
        "next" => format!("<path d=\"M4 5 11 12 4 19V5Zm9 0 7 7-7 7V5Z\" {filled}/>"),
        "earlier" => format!("<path d=\"M11 5 4 12l7 7M20 5l-7 7 7 7\" {stroke}/>"),
        "later" => format!("<path d=\"M4 5l7 7-7 7M13 5l7 7-7 7\" {stroke}/>"),
        "like" => format!("<path d=\"M20.8 8.8c0 5.1-8.8 11-8.8 11s-8.8-5.9-8.8-11A4.8 4.8 0 0 1 12 6.4a4.8 4.8 0 0 1 8.8 2.4Z\" {stroke}/>"),
        "liked" => format!("<path d=\"M20.8 8.8c0 5.1-8.8 11-8.8 11s-8.8-5.9-8.8-11A4.8 4.8 0 0 1 12 6.4a4.8 4.8 0 0 1 8.8 2.4Z\" {filled}/>"),
        "lock" => format!("<rect x=\"5\" y=\"10\" width=\"14\" height=\"11\" rx=\"2\" {stroke}/><path d=\"M8 10V7a4 4 0 1 1 8 0v3\" {stroke}/>"),
        "unlock" => format!("<rect x=\"5\" y=\"10\" width=\"14\" height=\"11\" rx=\"2\" {stroke}/><path d=\"M8 10V7a4 4 0 0 1 7.8-1.2\" {stroke}/>"),
        "through" => format!("<path d=\"m5 3 13 9-6 1-3 6z\" {stroke}/><path d=\"m14 16 5 5\" {stroke}/>"),
        "settings" => format!("<circle cx=\"12\" cy=\"12\" r=\"3\" {stroke}/><path d=\"m19.4 15 .1.1 1.4 1.1-1.4 2.4-1.7-.7a8 8 0 0 1-1.6.9l-.3 1.8h-2.8l-.3-1.8a8 8 0 0 1-1.6-.9l-1.7.7-1.4-2.4 1.4-1.1a7 7 0 0 1 0-1.9L6.1 12l1.4-2.4 1.7.7a8 8 0 0 1 1.6-.9l.3-1.8h2.8l.3 1.8a8 8 0 0 1 1.6.9l1.7-.7 1.4 2.4-1.4 1.1a7 7 0 0 1-.1 1.9Z\" {stroke}/>"),
        "hide" => format!("<path d=\"M5 12h14\" {stroke}/>"),
        "close" => format!("<path d=\"m6 6 12 12M18 6 6 18\" {stroke}/>"),
        "restore" => format!("<path d=\"M4 5h16v14H4zM8 12h8m-4-4 4 4-4 4\" {stroke}/>"),
        _ => return None,
    };
    Some(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\">{body}</svg>"
    ))
}

fn rasterize(svg: &str, size: u32) -> Option<Icon> {
    let options = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(svg, &options).ok()?;
    let box_size = tree.size().width().max(tree.size().height()).max(1.0);
    let scale = size as f32 / box_size;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(size, size)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for color in pixmap.pixels() {
        let a = color.alpha();
        if a == 0 {
            pixels.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            pixels.push(((color.red() as u32 * 255) / a as u32).min(255) as u8);
            pixels.push(((color.green() as u32 * 255) / a as u32).min(255) as u8);
            pixels.push(((color.blue() as u32 * 255) / a as u32).min(255) as u8);
            pixels.push(a);
        }
    }
    Some(Icon { pixels })
}

pub fn get(name: &str, color: &str, size: u32) -> Arc<Icon> {
    let key = format!("{name}|{color}|{size}");
    if let Some(icon) = cache().lock().ok().and_then(|map| map.get(&key).cloned()) {
        return icon;
    }
    let icon = Arc::new(
        svg(name, color)
            .and_then(|svg| rasterize(&svg, size))
            .unwrap_or_else(|| Icon {
                pixels: vec![0; (size * size * 4) as usize],
            }),
    );
    if let Ok(mut map) = cache().lock() {
        map.insert(key, icon.clone());
    }
    icon
}
