//! 验证 EndOfStream 自动切歌。
//! 播放真实搜索结果中的两首歌，Seek 到第一首结尾附近，等待 EOS 后检查当前歌曲是否变成第二首。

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

    let (mut controller, events) = PlayerController::new(service)?;
    controller
        .handle(PlayerControllerCommand::SetVolume { volume: 0 })
        .await?;
    controller
        .handle(PlayerControllerCommand::PlayQueue {
            song_ids: song_ids.clone(),
        })
        .await?;
    println!("队列：{song_ids:?}");

    let mut observed_duration: Option<Duration> = None;
    let got_duration = wait_for(&mut controller, &events, Duration::from_secs(10), |event| {
        if let PlayerControllerEvent::DurationChanged { duration } = event {
            observed_duration = Some(*duration);
            true
        } else {
            false
        }
    })
    .await?;
    let duration = if got_duration {
        observed_duration.ok_or("收到时长事件但没有值")?
    } else {
        return Err("等待时长事件超时".into());
    };
    println!("第一首时长：{duration:?}");

    let target = song_ids[1];
    let seek_to = duration.saturating_sub(Duration::from_secs(1));
    println!("Seek 到 {seek_to:?}，期待自动切到 {target}");
    controller
        .handle(PlayerControllerCommand::Seek { position: seek_to })
        .await?;

    let switched = wait_for(&mut controller, &events, Duration::from_secs(15), |event| {
        matches!(
            event,
            PlayerControllerEvent::CurrentSongChanged {
                song_id: Some(id)
            } if *id == target
        )
    })
    .await?;

    controller.handle(PlayerControllerCommand::Stop).await?;
    wait_for(&mut controller, &events, Duration::from_millis(300), |_| {
        false
    })
    .await?;

    if switched {
        println!("验证成功：EOS 后自动切换到第二首");
        Ok(())
    } else {
        Err("等待 EOS 自动切歌超时".into())
    }
}

async fn wait_for(
    controller: &mut PlayerController,
    events: &Receiver<PlayerControllerEvent>,
    timeout: Duration,
    mut predicate: impl FnMut(&PlayerControllerEvent) -> bool,
) -> Result<bool, Box<dyn Error>> {
    let deadline = Instant::now() + timeout;

    loop {
        controller.poll_events().await?;
        for event in events.try_iter() {
            let matched = predicate(&event);
            print_event(&event);
            if matched {
                return Ok(true);
            }
        }

        if Instant::now() >= deadline {
            return Ok(false);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn print_event(event: &PlayerControllerEvent) {
    if matches!(event, PlayerControllerEvent::PositionChanged { .. }) {
        return;
    }
    println!("事件：{event:?}");
}
