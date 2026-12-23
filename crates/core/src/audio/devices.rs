//! Список хостов и устройств вывода. Пустые host/device — прежний путь по умолчанию.

use cpal::traits::{DeviceTrait, HostTrait};
use std::str::FromStr;

/// Хост cpal: `alsa`, `pipewire`, `wasapi`, …
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputHost {
    pub id: String,
    pub name: String,
}

/// Устройство внутри выбранного хоста.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputDevice {
    pub id: String,
    pub name: String,
}

/// Хосты, у которых есть хотя бы одно устройство для списка.
pub fn hosts() -> Vec<OutputHost> {
    cpal::available_hosts()
        .into_iter()
        .filter_map(|id| {
            let host = OutputHost { id: id.to_string(), name: id.name().to_string() };
            (!devices(&host.id).is_empty()).then_some(host)
        })
        .collect()
}

/// Устройства вывода хоста. Имена `unknown` в список не попадают.
pub fn devices(host: &str) -> Vec<OutputDevice> {
    let Ok(host_id) = cpal::HostId::from_str(host) else { return Vec::new() };
    let Ok(host) = cpal::host_from_id(host_id) else { return Vec::new() };
    let Ok(list) = host.output_devices() else { return Vec::new() };
    list.filter_map(|dev| {
        let id = dev.id().ok()?.to_string();
        let name = device_name(&dev);
        listed_name(&name).then_some(OutputDevice { id, name })
    }).collect()
}

/// Хост и устройство, которые сейчас откроет пустой выбор.
pub fn default_route() -> Option<(String, String)> {
    let host = default_host().ok()?;
    let dev = host.default_output_device()?;
    Some((host.id().to_string(), dev.id().ok()?.to_string()))
}

/// Имя устройства, которое откроет пустой выбор.
pub fn default_device_name() -> Option<String> {
    let host = default_host().ok()?;
    let dev = host.default_output_device()?;
    Some(device_name(&dev))
}

pub(crate) fn default_host() -> Result<cpal::Host, cpal::Error> {
    // На Linux cpal 0.18 по умолчанию берёт PipeWire. Пока пользователь ничего не выбрал,
    // оставляем прежний путь: ALSA `default`, для PipeWire нужен pipewire-alsa.
    #[cfg(target_os = "linux")]
    {
        cpal::host_from_id(cpal::HostId::Alsa)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(cpal::default_host())
    }
}

pub(crate) fn find_device(host: &str, device: &str) -> Option<cpal::Device> {
    let host_id = cpal::HostId::from_str(host).ok()?;
    let host = cpal::host_from_id(host_id).ok()?;
    if let Ok(id) = cpal::DeviceId::from_str(device) {
        if let Some(dev) = host.device_by_id(&id) {
            return Some(dev);
        }
    }
    host.output_devices().ok()?.find(|dev| {
        dev.id().ok().is_some_and(|id| id.to_string() == device || id.id() == device)
    })
}

fn device_name(dev: &cpal::Device) -> String {
    dev.description().map(|d| d.name().to_string()).unwrap_or_else(|_| dev.to_string())
}

fn listed_name(name: &str) -> bool {
    !name.trim().eq_ignore_ascii_case("unknown")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_names_are_hidden() {
        assert!(!listed_name("unknown"));
        assert!(!listed_name(" Unknown "));
        assert!(listed_name("default_sink"));
    }

    #[test]
    fn hosts_have_devices_and_skip_unknown_names() {
        for host in hosts() {
            let list = devices(&host.id);
            assert!(!list.is_empty(), "{} без устройств", host.id);
            assert!(list.iter().all(|d| listed_name(&d.name)), "{} показал unknown", host.id);
        }
    }
}
