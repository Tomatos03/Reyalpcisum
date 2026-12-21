//! 音频输出设备枚举与 sink 构建。
//!
//! 音乐 `playbin` 与 MV `playbin` 共用这里的设备发现逻辑；调用方只负责把
//! 返回的 sink 设置到自己的 `audio-sink` 属性上。

use gst::prelude::*;
use gstreamer as gst;

use super::model::{AudioDevice, PlayerError};
use super::trace_enabled;

/// 同时返回 GStreamer 设备对象，供 `create_element()` 使用。
pub(crate) fn monitored_audio_devices() -> Vec<(AudioDevice, gst::Device)> {
    if gst::init().is_err() {
        return Vec::new();
    }
    let monitor = gst::DeviceMonitor::new();
    // 这只是粗筛：Audio/Sink 祖先类。真正的 provider 校验在下面。
    monitor.add_filter(Some("Audio/Sink"), None);
    let mut devices: Vec<(AudioDevice, gst::Device)> = monitor
        .devices()
        .into_iter()
        .filter_map(|device| {
            let properties = device.properties()?;
            match properties.name().as_str() {
                "pulse-proplist" | "pipewire-proplist" => {}
                _ => return None,
            }
            let id = properties.get::<String>("node.name").ok()?;
            if id.is_empty() {
                return None;
            }
            // 优先用 PulseAudio / PipeWire 的短别名，避免下拉框显示不下；
            // 没有别名时才回退到完整描述。
            let display_name = [
                "node.nick",
                "device.nick",
                "node.description",
                "device.description",
            ]
            .iter()
            .find_map(|key| properties.get::<String>(*key).ok())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| device.display_name().to_string());
            let description = ["node.description", "device.description"]
                .iter()
                .find_map(|key| properties.get::<String>(*key).ok())
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| display_name.clone());
            Some((
                AudioDevice {
                    id,
                    display_name,
                    description,
                },
                device,
            ))
        })
        .collect();
    devices.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    devices.dedup_by(|a, b| a.0.id == b.0.id);
    devices.sort_by(|a, b| a.0.display_name.cmp(&b.0.display_name));
    devices
}

/// 兼容旧配置里保存的显示名；新配置直接存稳定的 `node.name`。
pub(crate) fn device_matches(device: &AudioDevice, wanted: &str) -> bool {
    device.id == wanted || device.display_name == wanted
}

/// 音频流属性中的应用名与可执行名（与桌面入口保持一致）。
/// core 不能依赖 app crate，因此在声明处单独定义。
const APP_STREAM_NAME: &str = "reyalpcisum";

/// PipeWire / PulseAudio 流的应用属性。
///
/// 水杉语音输入依赖 `application.process.id` 读取 `/proc/<pid>/stat` 生成
/// 静音记录指纹；缺少这些属性会让它跳过对本应用流的静音。
/// `state.restore-props = "false"` 让 WirePlumber 不保存/恢复本应用的
/// volume 与 mute，避免语音输入的临时静音被持久化到之后的新流。
fn stream_properties() -> gst::Structure {
    gst::Structure::builder("props")
        .field("application.name", APP_STREAM_NAME)
        .field("application.process.id", std::process::id().to_string())
        .field("application.process.binary", APP_STREAM_NAME)
        .field("state.restore-props", "false")
        .build()
}

/// 仅当 sink 支持 `stream-properties` 时配置，兼容 `pipewiresink` 与 `pulsesink`。
fn apply_stream_properties(sink: &gst::Element) {
    if sink.has_property("stream-properties") {
        sink.set_property("stream-properties", stream_properties());
    }
}

/// 让设备提供者自己创建 sink 元素，避免假设
/// `pulsesink device=<id>` 在所有平台上都成立。
pub(crate) fn create_audio_sink(id: Option<&str>) -> Result<Option<gst::Element>, PlayerError> {
    let Some(id) = id else {
        return Ok(None);
    };
    let (_, device) = monitored_audio_devices()
        .into_iter()
        .find(|(device, _)| device_matches(device, id))
        .ok_or_else(|| PlayerError::Create(format!("音频设备已不可用：{id}")))?;
    let sink = device
        .create_element(None)
        .map_err(|error| PlayerError::Create(format!("创建音频输出元素失败：{error}")))?;
    apply_stream_properties(&sink);
    Ok(Some(sink))
}

/// 把指定设备设置到 `playbin.audio-sink`；`fallback` 为真时设备不可用就退回系统默认。
pub(crate) fn apply_audio_sink(
    pipeline: &gst::Element,
    id: Option<&str>,
    fallback: bool,
) -> Result<(), PlayerError> {
    match create_audio_sink(id) {
        Ok(sink) => {
            pipeline.set_property("audio-sink", sink);
            Ok(())
        }
        Err(error) if fallback => {
            pipeline.set_property("audio-sink", None::<gst::Element>);
            if trace_enabled() {
                eprintln!("[player-trace] audio device unavailable, using default: {error}");
            }
            Ok(())
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> AudioDevice {
        AudioDevice {
            id: "alsa_output.usb-headphones".to_string(),
            display_name: "USB Headphones".to_string(),
            description: "USB Headphones Analog Stereo".to_string(),
        }
    }

    #[test]
    fn stream_properties_carry_application_identity() {
        let _ = gst::init();
        let props = stream_properties();
        assert_eq!(
            props.get::<String>("application.name").unwrap(),
            APP_STREAM_NAME
        );
        assert_eq!(
            props.get::<String>("application.process.id").unwrap(),
            std::process::id().to_string()
        );
        assert_eq!(
            props.get::<String>("application.process.binary").unwrap(),
            APP_STREAM_NAME
        );
        assert_eq!(props.get::<String>("state.restore-props").unwrap(), "false");
    }

    #[test]
    fn device_matches_stable_id_or_legacy_display_name() {
        let device = device();
        assert!(device_matches(&device, "alsa_output.usb-headphones"));
        assert!(device_matches(&device, "USB Headphones"));
        assert!(!device_matches(&device, "Speakers"));
    }
}
