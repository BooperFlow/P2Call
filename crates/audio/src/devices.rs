#[cfg(target_os = "linux")]
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait};
use p2c_shared::{AudioDevice, AudioDevices};
#[cfg(target_os = "linux")]
use parking_lot::Mutex;

/// Лучший доступный звуковой сервер: на Linux — PulseAudio/PipeWire (понятные имена
/// устройств и мониторы), иначе то, что cpal считает системным.
#[cfg(target_os = "linux")]
fn host() -> Arc<cpal::Host> {
    let mut kept = HOST.lock();
    if let Some(host) = &*kept {
        return host.clone();
    }
    match cpal::host_from_id(cpal::HostId::PulseAudio) {
        Ok(host) => kept.insert(Arc::new(host)).clone(),
        Err(_) => Arc::new(cpal::default_host()),
    }
}

/// Одно подключение на всё время работы. Библиотека не всегда закрывает брошенные
/// подключения, а сервер принимает их 64 на всю систему: опрос устройств раз в две секунды
/// за несколько минут оставлял без звука и нас, и все остальные программы.
#[cfg(target_os = "linux")]
static HOST: Mutex<Option<Arc<cpal::Host>>> = Mutex::new(None);

#[cfg(not(target_os = "linux"))]
fn host() -> cpal::Host {
    cpal::default_host()
}

/// Звуковой сервер перезапустили: в следующий раз подключаемся заново.
fn forget_host() {
    #[cfg(target_os = "linux")]
    HOST.lock().take();
}

/// Id псевдоустройства «весь звук компьютера, кроме самого P2Call».
pub(crate) const SYSTEM_EXCEPT_SELF: &str = "system-except-self";

/// Звуковые устройства. Можно звать из любого потока.
///
/// На Windows опрос переводит свой поток в однопоточный режим COM и так его и оставляет.
/// Достанься такой поток потом библиотеке звонков, она аварийно закрыла бы всю программу. Поэтому
/// поток здесь свой и дальше опроса не живёт.
pub fn list_devices() -> AudioDevices {
    #[cfg(windows)]
    return std::thread::Builder::new()
        .name("audio-devices".into())
        .spawn(|| {
            let _ = wasapi::initialize_mta();
            look()
        })
        .ok()
        .and_then(|asked| asked.join().ok())
        .unwrap_or_default();
    #[cfg(not(windows))]
    look()
}

/// То же самое для потока, который занимается только звуком.
pub(crate) fn look() -> AudioDevices {
    let host = host();
    let default_input = host.default_input_device().and_then(|d| id_of(&d));
    let default_output = host.default_output_device().and_then(|d| id_of(&d));

    let mut result = AudioDevices::default();
    match host.input_devices() {
        Ok(devices) => {
            for device in devices {
                if let Some(entry) = describe(&device, default_input.as_deref()) {
                    // Монитор колонок — это не микрофон. И для стрима он не годится: в нём
                    // слышны голоса из звонка.
                    if !is_monitor(&entry.id) {
                        result.inputs.push(entry);
                    }
                }
            }
        }
        Err(_) => forget_host(),
    }
    if let Ok(devices) = host.output_devices() {
        result.outputs = devices.filter_map(|d| describe(&d, default_output.as_deref())).collect();
    }

    result.loopbacks.extend(computer_sound());
    result
}

/// Звук компьютера без голосов из звонка, если система умеет его отдать. Устройства ради этого
/// не перебираем: на Windows это бывает долго.
pub fn computer_sound() -> Option<AudioDevice> {
    // В Linux звук отдельных программ отдаёт только PulseAudio или PipeWire.
    #[cfg(target_os = "linux")]
    let separable = host().id() == cpal::HostId::PulseAudio;
    #[cfg(not(target_os = "linux"))]
    let separable = cfg!(windows);
    separable.then(|| AudioDevice {
        id: SYSTEM_EXCEPT_SELF.into(),
        name: "Звук компьютера".into(),
        is_default: true,
    })
}

fn is_monitor(id: &str) -> bool {
    cfg!(target_os = "linux") && id.ends_with(".monitor")
}

pub(crate) fn id_of(device: &cpal::Device) -> Option<String> {
    device.id().ok().map(|id| id.to_string())
}

fn describe(device: &cpal::Device, default: Option<&str>) -> Option<AudioDevice> {
    let id = id_of(device)?;
    let name = device.description().map(|d| d.name().to_owned()).unwrap_or_else(|_| id.clone());
    Some(AudioDevice { is_default: default == Some(id.as_str()), id, name })
}

/// Ищет устройство; пропавшее подменяется устройством по умолчанию.
pub(crate) fn find(id: Option<&str>, input: bool) -> Option<cpal::Device> {
    let host = host();
    let chosen = id.and_then(|id| id.parse().ok()).and_then(|id| host.device_by_id(&id));
    chosen.or_else(
        || {
            if input { host.default_input_device() } else { host.default_output_device() }
        },
    )
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn devices_are_listed_through_one_connection() {
        if cpal::host_from_id(cpal::HostId::PulseAudio).is_err() {
            return;
        }
        let first = host();
        list_devices();
        assert!(Arc::ptr_eq(&first, &host()));
    }
}
