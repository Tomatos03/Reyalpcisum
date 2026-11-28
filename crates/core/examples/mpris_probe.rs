//! 完整验证 MPRIS 双向桥：命令、状态、Metadata、进度、音量、循环、随机。
//! 运行时可用 gdbus wait / dbus-send 查询属性或调用方法。

use std::error::Error;
use std::time::Duration;

use reyalpcisum_core::player::controller::{PlayerController, PlayerControllerCommand};
use reyalpcisum_core::player::mpris::MprisBridge;
use reyalpcisum_core::service::dto::SearchRequest;
use reyalpcisum_core::service::music::MusicService;

#[tokio::main(flavor = "local")]
async fn main() -> Result<(), Box<dyn Error>> {
    let service = MusicService::new(None);
    let songs = service.search(&SearchRequest::new("晴天")).await?;
    let ids: Vec<u64> = songs.into_iter().take(2).map(|song| song.id()).collect();
    if ids.len() < 2 {
        return Err("搜索结果不足两首歌".into());
    }

    let (mut controller, events) = PlayerController::new(service)?;
    let (bridge, mut commands) = MprisBridge::new("Reyalpcisum", "reyalpcisum").await?;
    let server = bridge.run();
    tokio::pin!(server);

    println!("MPRIS bus name: org.mpris.MediaPlayer2.reyalpcisum");
    controller
        .handle(PlayerControllerCommand::PlayQueue {
            song_ids: ids.clone(),
        })
        .await?;
    bridge
        .publish_snapshot(
            controller.state(),
            controller.current_track(),
            Duration::ZERO,
            controller.volume(),
            controller.queue().repeat(),
            controller.is_shuffled(),
        )
        .await?;

    loop {
        tokio::select! {
            _ = &mut server => break,
            command = commands.recv() => {
                match command {
                    Some(command) => {
                        println!("MPRIS 命令：{command:?}");
                        controller.handle(command).await?;
                    }
                    None => break,
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(50)) => {
                controller.poll_events().await?;
                for event in events.try_iter() {
                    bridge.apply_event(&event).await?;
                }
            }
            _ = tokio::time::sleep(Duration::from_secs(30)) => break,
        }
    }

    controller.handle(PlayerControllerCommand::Stop).await?;
    Ok(())
}
