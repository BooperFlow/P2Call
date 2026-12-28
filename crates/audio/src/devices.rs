use cpal::traits::{DeviceTrait, HostTrait};
use p2c_shared::{AudioDevice, AudioDevices};

#[cfg(target_os = "linux")]
use crate::pulse;

/// Id псевдоустройства «весь звук компьютера, кроме самого P2Call».
pub(crate) const SYSTEM_EXCEPT_SELF: &str = "system-except-self";
/// Так начинается звук одной программы, дальше её название.
const PROGRAM: &str = "app:";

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
    #[cfg(target_os = "linux")]
    if let Some(client) = pulse::client() {
        let found = pulse::list(&client).unwrap_or_else(|error| {
            tracing::debug!("звуковой сервер: {error:#}");
            pulse::forget();
            AudioDevices::default()
        });
        return found;
    }
    let host = cpal::default_host();
    let default_input = host.default_input_device().and_then(|d| id_of(&d));
    let default_output = host.default_output_device().and_then(|d| id_of(&d));

    let mut result = AudioDevices::default();
    if let Ok(devices) = host.input_devices() {
        result.inputs = devices.filter_map(|d| describe(&d, default_input.as_deref())).collect();
    }
    if let Ok(devices) = host.output_devices() {
        result.outputs = devices.filter_map(|d| describe(&d, default_output.as_deref())).collect();
    }
    #[cfg(windows)]
    {
        let cards = crate::asio::devices();
        result.inputs.extend(cards.iter().cloned());
        result.outputs.extend(cards);
    }
    result
}

/// Звук компьютера без голосов из звонка, если система умеет его отдать. Устройства ради этого
/// не перебираем: на Windows это бывает долго.
fn computer_sound() -> Option<AudioDevice> {
    // В Linux звук отдельных программ отдаёт только PulseAudio или PipeWire.
    #[cfg(target_os = "linux")]
    let separable = pulse::client().is_some();
    #[cfg(not(target_os = "linux"))]
    let separable = cfg!(any(windows, target_os = "macos"));
    separable.then(|| AudioDevice {
        id: SYSTEM_EXCEPT_SELF.into(),
        name: "Звук компьютера".into(),
        is_default: true,
    })
}

/// Весь звук компьютера и отдельно каждая звучащая программа.
pub fn sounds() -> Vec<AudioDevice> {
    let Some(whole) = computer_sound() else { return Vec::new() };
    #[cfg(target_os = "linux")]
    let programs = crate::app_sound::programs();
    #[cfg(windows)]
    let programs = crate::process_loopback::programs();
    #[cfg(target_os = "macos")]
    let programs = crate::mac_sound::programs();
    #[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
    let programs = anyhow::Ok(Vec::new());
    let programs = programs.unwrap_or_else(|error| {
        tracing::warn!("список звучащих программ: {error:#}");
        Vec::new()
    });
    let programs = programs.into_iter().map(|name: String| AudioDevice {
        id: format!("{PROGRAM}{name}"),
        name,
        is_default: false,
    });
    std::iter::once(whole).chain(programs).collect()
}

/// `Some(None)` — весь звук, `Some(Some(…))` — одна программа, `None` — это не звук компьютера.
#[cfg_attr(target_os = "ios", allow(dead_code))]
pub(crate) fn sound_of(id: &str) -> Option<Option<String>> {
    if id == SYSTEM_EXCEPT_SELF {
        Some(None)
    } else {
        id.strip_prefix(PROGRAM).map(|n| Some(n.into()))
    }
}

pub(crate) fn id_of(device: &cpal::Device) -> Option<String> {
    device.id().ok().map(|id| id.to_string())
}

fn describe(device: &cpal::Device, default: Option<&str>) -> Option<AudioDevice> {
    let id = id_of(device)?;
    let name = device.description().map(|d| d.name().to_owned()).unwrap_or_else(|_| id.clone());
    Some(AudioDevice { is_default: default == Some(id.as_str()), id, name })
}

/// Остальные входы той же карты: Windows показывает каждую пару входов SSL, Focusrite и других
/// отдельным микрофоном, а драйвер у них один.
#[cfg(windows)]
pub(crate) fn neighbours(main: &cpal::Device) -> Vec<cpal::Device> {
    let card = |one: &cpal::Device| one.description().ok()?.driver().map(str::to_owned);
    let (Some(wanted), id) = (card(main), id_of(main)) else { return Vec::new() };
    let Ok(all) = cpal::default_host().input_devices() else { return Vec::new() };
    let mut found: Vec<_> = all
        .filter(|one| card(one).as_ref() == Some(&wanted) && id_of(one) != id)
        .map(|one| (short(&one), one))
        .collect();
    found.sort_by(|one, two| one.0.cmp(&two.0));
    found.into_iter().map(|(_, one)| one).collect()
}

/// Название входа без названия карты: «Input 3-4 (SSL 12)» — это «Input 3-4».
#[cfg(windows)]
pub(crate) fn short(device: &cpal::Device) -> String {
    let Ok(about) = device.description() else { return String::new() };
    let card = about.driver().map(|card| format!("({card})"));
    let name = card.and_then(|card| about.name().strip_suffix(card.as_str()));
    name.map(str::trim).filter(|name| !name.is_empty()).unwrap_or(about.name()).to_owned()
}

/// Ищет устройство; пропавшее подменяется устройством по умолчанию.
pub(crate) fn find(id: Option<&str>, input: bool) -> Option<cpal::Device> {
    let host = cpal::default_host();
    let chosen = id.and_then(|id| id.parse().ok()).and_then(|id| host.device_by_id(&id));
    chosen.or_else(
        || {
            if input { host.default_input_device() } else { host.default_output_device() }
        },
    )
}
