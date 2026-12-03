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
    fn device_matches_stable_id_or_legacy_display_name() {
        let device = device();
        assert!(device_matches(&device, "alsa_output.usb-headphones"));
        assert!(device_matches(&device, "USB Headphones"));
        assert!(!device_matches(&device, "Speakers"));
    }
}
