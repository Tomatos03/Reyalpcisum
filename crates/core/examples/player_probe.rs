//! 验证 GstreamerPlayer：创建 playbin、加载本地音频、接收 bus 事件。
//! 使用临时生成的静音 WAV，不依赖网络，也不验证 API 数据。

use std::fs;
use std::path::Path;
use std::time::Duration;

use reyalpcisum_core::player::engine::GstreamerPlayer;
use reyalpcisum_core::player::model::PlayerCommand;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!("reyalpcisum-player-probe-{}", std::process::id()));
    fs::create_dir_all(&dir)?;
    let wav = dir.join("silence.wav");
    write_silent_wav(&wav)?;

    let (player, events) = GstreamerPlayer::new()?;
    let uri = format!("file://{}", wav.display());
    player.handle(&PlayerCommand::Load { url: uri })?;
    println!("GstreamerPlayer 已加载本地 WAV：{}", wav.display());

    std::thread::sleep(Duration::from_millis(1200));
    for event in events.try_iter() {
        println!("事件：{event:?}");
    }

    player.handle(&PlayerCommand::Stop)?;
    let _ = fs::remove_dir_all(&dir);
    Ok(())
}

/// 写一个 8kHz、16-bit、单声道、100ms 的静音 WAV。
fn write_silent_wav(path: &Path) -> std::io::Result<()> {
    let sample_rate = 8_000u32;
    let sample_count = 800u32;
    let data_len = sample_count * 2;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);

    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    bytes.resize(bytes.len() + data_len as usize, 0);

    fs::write(path, bytes)
}
