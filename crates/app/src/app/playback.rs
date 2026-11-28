//! 在 GPUI 前台任务中独占驱动播放控制器。
//!
//! GStreamer 命令要求同一线程调用，因此控制器不放在视图里，
//! 而是由单个任务持有；视图只通过通道发送命令、接收事件。

use std::sync::mpsc::Receiver;
use std::time::Duration;

use gpui::{AsyncApp, Context, Task, WeakEntity};
use tokio::sync::mpsc::UnboundedReceiver;

use reyalpcisum_core::player::controller::{
    PlayerController, PlayerControllerCommand, PlayerControllerEvent,
};
use reyalpcisum_core::player::model::PlaybackState;
use reyalpcisum_core::service::music::MusicService;

use super::runtime as tokio_scope;
use super::AppView;

struct PlaybackRuntime {
    view: WeakEntity<AppView>,
    commands: UnboundedReceiver<PlayerControllerCommand>,
    events: Receiver<PlayerControllerEvent>,
}

pub(super) fn start(
    service: MusicService,
    view: WeakEntity<AppView>,
    commands: UnboundedReceiver<PlayerControllerCommand>,
    cx: &mut Context<AppView>,
) -> Task<()> {
    cx.spawn(async move |_, cx| {
        let (mut controller, events) = match PlayerController::new(service) {
            Ok(pair) => pair,
            Err(error) => {
                publish(
                    &view,
                    PlayerControllerEvent::Failed {
                        message: error.to_string(),
                    },
                    cx,
                );
                return;
            }
        };

        let mut runtime = PlaybackRuntime {
            view,
            commands,
            events,
        };
        runtime.publish_snapshot(&controller, cx);

        loop {
            while let Ok(command) = runtime.commands.try_recv() {
                if let Err(error) = tokio_scope::scope(controller.handle(command)).await {
                    runtime.report_error(error.to_string(), cx);
                }
            }

            if let Err(error) = tokio_scope::scope(controller.poll_events()).await {
                runtime.report_error(error.to_string(), cx);
            }
            runtime.drain_events(cx);

            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
        }
    })
}

impl PlaybackRuntime {
    fn publish_snapshot(&self, controller: &PlayerController, cx: &mut AsyncApp) {
        publish(
            &self.view,
            PlayerControllerEvent::StateChanged {
                state: PlaybackState::Idle,
            },
            cx,
        );
        publish(
            &self.view,
            PlayerControllerEvent::CurrentSongChanged { song_id: None },
            cx,
        );
        publish(
            &self.view,
            PlayerControllerEvent::VolumeChanged {
                volume: controller.volume(),
            },
            cx,
        );
        publish(
            &self.view,
            PlayerControllerEvent::RepeatModeChanged {
                mode: controller.queue().repeat(),
            },
            cx,
        );
        publish(
            &self.view,
            PlayerControllerEvent::ShuffleChanged { enabled: false },
            cx,
        );
    }

    fn drain_events(&self, cx: &mut AsyncApp) {
        while let Ok(event) = self.events.try_recv() {
            publish(&self.view, event, cx);
        }
    }

    fn report_error(&self, message: String, cx: &mut AsyncApp) {
        publish(&self.view, PlayerControllerEvent::Failed { message }, cx);
    }
}

fn publish(view: &WeakEntity<AppView>, event: PlayerControllerEvent, cx: &mut AsyncApp) {
    let _ = view.update(cx, |view, cx| view.apply_playback_event(event, cx));
}
