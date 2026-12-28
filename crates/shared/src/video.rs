use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamQuality {
    P480F30,
    #[default]
    P720F30,
    P720F60,
    P1080F30,
    P1080F60,
}

impl StreamQuality {
    /// Ширина, высота, кадров в секунду.
    pub fn dimensions(self) -> (i16, i16, u8) {
        match self {
            Self::P480F30 => (854, 480, 30),
            Self::P720F30 => (1280, 720, 30),
            Self::P720F60 => (1280, 720, 60),
            Self::P1080F30 => (1920, 1080, 30),
            Self::P1080F60 => (1920, 1080, 60),
        }
    }
}

/// Видеокарта и умеет ли она сжимать видео на ходу.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoCard {
    pub id: String,
    pub name: String,
    pub compresses: bool,
    /// Умеет ли она H265: картинка та же, а канал нужен почти вдвое уже.
    #[serde(default)]
    pub h265: bool,
}

/// Экран, окно или камера, которые можно показать.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoSource {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct VideoSources {
    pub screens: Vec<VideoSource>,
    pub cameras: Vec<VideoSource>,
    /// Почему список камер может быть неполным.
    #[serde(default)]
    pub problem: Option<String>,
}

/// Кадр в ответе команды `video_frame`: заголовок и плоскости I420 подряд.
///
/// Заголовок — четыре `u32` little-endian: номер кадра, ширина, высота, поворот в градусах.
pub const FRAME_HEADER: usize = 16;

pub fn i420_len(width: usize, height: usize) -> usize {
    let chroma = width.div_ceil(2) * height.div_ceil(2);
    width * height + 2 * chroma
}
