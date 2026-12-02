//! 手动 smoke：真实调用网易云 API，验证搜索与播放地址。
//!
//! 运行：`cargo run -p reyalpcisum-core --example smoke`
//! 不启动 GPUI 窗口；接口失败时打印可读错误，不 panic。

use std::time::Duration;

use reyalpcisum_core::service::dto::{
    LyricRequest, PlaylistDetailRequest, QrCheckRequest, QrCreateRequest, QrKeyRequest,
    SearchRequest, SongUrlRequest,
};
use reyalpcisum_core::service::music::MusicService;

#[tokio::main]
async fn main() {
    let service = MusicService::new(None);

    let request = SearchRequest::new("晴天");
    let songs = match service.search(&request).await.map(|result| result.songs) {
        Ok(songs) => songs,
        Err(error) => {
            eprintln!("搜索失败：{error}");
            return;
        }
    };

    if songs.is_empty() {
        println!("搜索成功，但没有匹配歌曲");
        return;
    }

    println!("搜索到 {} 首歌，前 3 首：", songs.len());
    for song in songs.iter().take(3) {
        println!("  {} - {} [id={}]", song.title(), song.artist(), song.id());
    }

    let song = &songs[0];
    match service.song_url(&SongUrlRequest::new(song.id())).await {
        Ok(source) => println!(
            "《{}》播放地址：{}{}",
            song.title(),
            source.url,
            if source.trial { "（试听）" } else { "" }
        ),
        Err(error) => eprintln!("获取播放地址失败：{error}"),
    }

    match service.lyric(&LyricRequest::new(song.id())).await {
        Ok(lyric) => {
            println!("歌词共 {} 行", lyric.lines().len());
            if let Some(first) = lyric.line_at(Duration::ZERO) {
                println!("首行：{}", first.text());
            }
        }
        Err(error) => eprintln!("获取歌词失败：{error}"),
    }

    let request = PlaylistDetailRequest::new(24381616);
    match service.playlist_detail(&request).await {
        Ok(playlist) => println!(
            "歌单《{}》共 {} 首歌",
            playlist.name(),
            playlist.song_ids().len()
        ),
        Err(error) => eprintln!("获取歌单失败：{error}"),
    }

    match service.qr_key(&QrKeyRequest).await {
        Ok(key) => {
            println!("二维码 key：{key}");
            match service.qr_create(&QrCreateRequest::new(&key)).await {
                Ok(qr) => println!("二维码链接：{}", qr.qrurl),
                Err(error) => eprintln!("生成二维码失败：{error}"),
            }
            match service.qr_check(&QrCheckRequest::new(&key)).await {
                Ok(status) => println!("扫码状态：{status:?}"),
                Err(error) => eprintln!("查询扫码状态失败：{error}"),
            }
        }
        Err(error) => eprintln!("获取二维码 key 失败：{error}"),
    }
}
