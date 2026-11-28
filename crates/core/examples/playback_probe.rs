//! 用真实网易云播放 URL 验证 GstreamerPlayer 的命令与事件。
//! 只运行几秒，随后主动 Stop，不会整首播完。

use std::time::Duration;

use reyalpcisum_core::player::engine::GstreamerPlayer;
use reyalpcisum_core::player::model::PlayerCommand;
use reyalpcisum_core::service::dto::{SearchRequest, SongUrlRequest};
use reyalpcisum_core::service::music::MusicService;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let service = MusicService::new(None);
    let songs = service.search(&SearchRequest::new("晴天")).await?;
    let song = songs.first().ok_or("搜索没有返回歌曲")?;
    let url = service.song_url(&SongUrlRequest::new(song.id())).await?;

    println!("播放：{} [id={}]", song.title(), song.id());

    let (player, events) = GstreamerPlayer::new()?;
    player.handle(&PlayerCommand::Load { url })?;

    tokio::time::sleep(Duration::from_secs(3)).await;
    println!(
        "播放位置：{:?}，总时长：{:?}",
        player.position(),
        player.duration()
    );
    print_events(&events);

    println!("发送 Pause");
    player.handle(&PlayerCommand::Pause)?;
    tokio::time::sleep(Duration::from_millis(800)).await;
    print_events(&events);

    println!("发送 Play（恢复）");
    player.handle(&PlayerCommand::Play)?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    print_events(&events);

    println!("发送 Stop");
    player.handle(&PlayerCommand::Stop)?;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    print_events(&events);

    Ok(())
}

fn print_events(events: &std::sync::mpsc::Receiver<reyalpcisum_core::player::model::PlayerEvent>) {
    for event in events.try_iter() {
        println!("事件：{event:?}");
    }
}
