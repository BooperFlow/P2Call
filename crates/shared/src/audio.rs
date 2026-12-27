use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Середины полос эквалайзера, Гц: по октаве на полосу.
pub const BANDS: [f32; 10] =
    [31.0, 62.0, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0];
/// Насколько полосу можно поднять или убрать, дБ.
pub const MAX_BAND: f32 = 12.0;
/// Каналов у звуковой карты бывает и больше, но сводим столько.
pub const MAX_CHANNELS: usize = 32;

/// Каналы открытого микрофона.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MicChannels {
    pub device: String,
    /// Своя смесь: громкость каждого канала. Пусто — все поровну.
    pub mix: Vec<f32>,
    /// Пик каждого канала с прошлого вопроса, 0..1.
    pub peaks: Vec<f32>,
    /// Подписи каналов. Пустая — у канала есть только номер.
    pub names: Vec<String>,
    /// Сколько первых каналов берём, пока своей смеси нет; остальные — соседние входы карты.
    pub own: usize,
    /// Открыт ли микрофон сейчас: у закрытого пиков нет.
    pub open: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AudioDevices {
    pub inputs: Vec<AudioDevice>,
    pub outputs: Vec<AudioDevice>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct MicLevel {
    /// Пик до обработки, 0..1.
    pub input: f32,
    /// Пик после обработки, 0..1.
    pub output: f32,
    /// Пропускает ли сейчас гейт голос.
    pub open: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoiseSuppression {
    Off,
    /// Классический спектральный подавитель WebRTC: ровный гул, вентиляторы.
    Standard,
    /// Нейросеть DeepFilterNet3 чистит голос, а всё, что не речь, не проходит вовсе.
    Neural,
    /// Две нейросети подряд — для совсем шумных мест, слегка меняет тембр.
    Maximum,
}

impl NoiseSuppression {
    pub const ALL: [Self; 4] = [Self::Off, Self::Standard, Self::Neural, Self::Maximum];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Выключен",
            Self::Standard => "Обычный",
            Self::Neural => "Нейросеть",
            Self::Maximum => "Максимум",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Off => "Собеседники слышат микрофон как есть.",
            Self::Standard => {
                "Убирает ровный гул: вентилятор, кондиционер. Почти не нагружает процессор."
            }
            Self::Neural => {
                "Оставляет только речь. Пока вы молчите, собеседники не слышат ничего: ни клавиатуры, ни стука, ни улицы."
            }
            Self::Maximum => {
                "То же самое для очень шумных мест. Голос может звучать немного глуше."
            }
        }
    }
}

/// Цепочка обработки микрофона.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceProcessing {
    pub input_gain_db: f32,
    pub echo_cancellation: bool,
    pub noise: NoiseSuppression,
    /// Срез низких частот, Гц; 0 — выключен.
    pub high_pass_hz: f32,
    pub gate: bool,
    /// Порог гейта подбирается сам по уровню фона.
    pub gate_auto: bool,
    pub gate_threshold_db: f32,
    /// До 0.17 настройка звалась `auto_gain` и была включена у всех. Теперь её включают сами, поэтому
    /// прежнее значение не читаем.
    pub even_volume: bool,
    pub compressor: bool,
    /// Тембр: низ, середина, верх, дБ.
    pub bass_db: f32,
    pub presence_db: f32,
    pub treble_db: f32,
    /// Полосы [`BANDS`], дБ.
    pub equalizer: [f32; BANDS.len()],
}

impl Default for VoiceProcessing {
    fn default() -> Self {
        Preset::Clear.processing()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    Clear,
    Noisy,
    Gaming,
    Speakers,
    Podcast,
    Music,
}

impl Preset {
    pub const ALL: [Self; 6] =
        [Self::Clear, Self::Noisy, Self::Gaming, Self::Speakers, Self::Podcast, Self::Music];

    pub fn label(self) -> &'static str {
        match self {
            Self::Clear => "Чистый голос",
            Self::Noisy => "Шумное место",
            Self::Gaming => "Игры",
            Self::Speakers => "Без наушников",
            Self::Podcast => "Подкаст",
            Self::Music => "Музыка",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Clear => "Подходит почти всем: убирает шум, а голос не трогает",
            Self::Noisy => "Кафе, улица, вентилятор: шумодав на максимум",
            Self::Gaming => "Глушит механическую клавиатуру и мышь между фразами",
            Self::Speakers => "Звук идёт из колонок: упор на подавление эха",
            Self::Podcast => "Плотный тембр для хорошего микрофона в тихой комнате",
            Self::Music => "Инструменты и вокал без обработки",
        }
    }

    pub fn processing(self) -> VoiceProcessing {
        let base = VoiceProcessing {
            input_gain_db: 0.0,
            echo_cancellation: true,
            noise: NoiseSuppression::Neural,
            high_pass_hz: 80.0,
            gate: false,
            gate_auto: true,
            gate_threshold_db: -45.0,
            even_volume: false,
            compressor: false,
            bass_db: 0.0,
            presence_db: 0.0,
            treble_db: 0.0,
            equalizer: [0.0; BANDS.len()],
        };
        match self {
            Self::Clear => base,
            Self::Noisy => VoiceProcessing {
                noise: NoiseSuppression::Maximum,
                high_pass_hz: 120.0,
                gate: true,
                presence_db: 2.0,
                ..base
            },
            Self::Gaming => VoiceProcessing { gate: true, high_pass_hz: 100.0, ..base },
            Self::Speakers => VoiceProcessing { gate: true, high_pass_hz: 100.0, ..base },
            Self::Podcast => VoiceProcessing {
                echo_cancellation: false,
                noise: NoiseSuppression::Standard,
                high_pass_hz: 60.0,
                compressor: true,
                bass_db: 2.0,
                presence_db: 3.0,
                treble_db: 1.0,
                ..base
            },
            Self::Music => VoiceProcessing {
                echo_cancellation: false,
                noise: NoiseSuppression::Off,
                high_pass_hz: 0.0,
                ..base
            },
        }
    }
}

/// Пресет, сохранённый пользователем.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomPreset {
    pub name: String,
    pub processing: VoiceProcessing,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    /// `None` — следовать за устройством по умолчанию.
    pub input: Option<String>,
    pub output: Option<String>,
    pub output_volume: f32,
    pub processing: VoiceProcessing,
    pub custom_presets: Vec<CustomPreset>,
    pub push_to_talk: bool,
    /// Как сводить каналы микрофона: устройство → громкость каждого канала.
    pub channels: BTreeMap<String, Vec<f32>>,
    /// Эквалайзер того, что слышно в наушниках.
    pub output_equalizer: [f32; BANDS.len()],
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            input: None,
            output: None,
            output_volume: 1.0,
            processing: VoiceProcessing::default(),
            custom_presets: Vec::new(),
            push_to_talk: false,
            channels: BTreeMap::new(),
            output_equalizer: [0.0; BANDS.len()],
        }
    }
}
