//! 端到端验证播放控制器：搜索 → 队列 → 播放 → Next → Stop。
//! 不接 UI；只打印控制器事件与当前歌曲 ID。

use std::error::Error;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use reyalpcisum_core::player::controller::{
    PlayerController, PlayerControllerCommand, PlayerControllerEvent,
};
use reyalpcisum_core::service::dto::SearchRequest;
use reyalpcisum_core::service::music::MusicService;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let service = MusicService::new(None);
    let songs = service.search(&SearchRequest::new("晴天")).await?;
    let song_ids: Vec<u64> = songs.into_iter().take(2).map(|song| song.id()).collect();
    if song_ids.len() < 2 {
        return Err("搜索结果不足两首歌".into());
    }
    println!("队列：{song_ids:?}");

    let (mut controller, events) = PlayerController::new(service)?;

    controller
        .handle(PlayerControllerCommand::PlayQueue {
            song_ids: song_ids.clone(),
        })
        .await?;
    wait_and_print(&mut controller, &events, Duration::from_secs(3)).await?;
    println!("当前歌曲：{:?}", controller.current_song());

    println!("发送 Next");
    controller.handle(PlayerControllerCommand::Next).await?;
    wait_and_print(&mut controller, &events, Duration::from_secs(2)).await?;
    println!("当前歌曲：{:?}", controller.current_song());

    println!("发送 Stop");
    controller.handle(PlayerControllerCommand::Stop).await?;
    wait_and_print(&mut controller, &events, Duration::from_millis(500)).await?;

    Ok(())
}

async fn wait_and_print(
    controller: &mut PlayerController,
    events: &Receiver<PlayerControllerEvent>,
    duration: Duration,
) -> Result<(), Box<dyn Error>> {
    let deadline = Instant::now() + duration;
    loop {
        controller.poll_events().await?;
        for event in events.try_iter() {
            println!("事件：{event:?}");
        }
        if Instant::now() >= deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}
