//! Звук стрима: стерео 48 кГц, кусочками по 20 мс.

use anyhow::{Result, bail};
use unsafe_libopus::{
    OPUS_APPLICATION_AUDIO, OPUS_SET_BITRATE_REQUEST, OpusDecoder, OpusEncoder, opus_decode,
    opus_decoder_create, opus_decoder_destroy, opus_encode, opus_encoder_create, opus_encoder_ctl,
    opus_encoder_destroy,
};

/// Отсчётов в кусочке на один канал.
const FRAME: usize = 960;
pub const SAMPLES: usize = FRAME * 2;
const RATE: i32 = 48_000;
const BITRATE: i32 = 128_000;
const MOST: usize = 1000;

pub struct Encoder(*mut OpusEncoder);
pub struct Decoder(*mut OpusDecoder);

// SAFETY: состояние принадлежит только этой обёртке, а к потоку библиотека не привязана.
unsafe impl Send for Encoder {}
// SAFETY: то же самое.
unsafe impl Send for Decoder {}
// SAFETY: всё, что трогает состояние, требует `&mut self`.
unsafe impl Sync for Encoder {}
// SAFETY: то же самое.
unsafe impl Sync for Decoder {}

impl Encoder {
    pub fn new() -> Result<Self> {
        let mut error = 0;
        // SAFETY: `error` живёт до конца вызова, а созданное проверяется ниже.
        let state = unsafe { opus_encoder_create(RATE, 2, OPUS_APPLICATION_AUDIO, &mut error) };
        if error != 0 || state.is_null() {
            bail!("звук стрима не сжать: {error}");
        }
        // SAFETY: состояние только что создано, запрос берёт одно число.
        unsafe { opus_encoder_ctl!(state, OPUS_SET_BITRATE_REQUEST, BITRATE) };
        Ok(Self(state))
    }

    pub fn encode(&mut self, samples: &[i16; SAMPLES]) -> Option<Vec<u8>> {
        let mut out = vec![0; MOST];
        // SAFETY: длины обоих буферов совпадают с названными.
        let size = unsafe {
            opus_encode(self.0, samples.as_ptr(), FRAME as i32, out.as_mut_ptr(), MOST as i32)
        };
        out.truncate(usize::try_from(size).ok().filter(|size| *size > 0)?);
        Some(out)
    }
}

impl Decoder {
    pub fn new() -> Result<Self> {
        let mut error = 0;
        // SAFETY: `error` живёт до конца вызова, а созданное проверяется ниже.
        let state = unsafe { opus_decoder_create(RATE, 2, &mut error) };
        if error != 0 || state.is_null() {
            bail!("звук стрима не раскрыть: {error}");
        }
        Ok(Self(state))
    }

    /// `None` — кусочек потерялся: библиотека придумает, чем его заполнить.
    pub fn decode(&mut self, data: Option<&[u8]>) -> Option<[i16; SAMPLES]> {
        let mut out = [0; SAMPLES];
        let (place, size) = data.map_or((std::ptr::null(), 0), |data| (data.as_ptr(), data.len()));
        // SAFETY: состояние живо, а длины обоих буферов совпадают с названными.
        let got = unsafe {
            opus_decode(&mut *self.0, place, size as i32, out.as_mut_ptr(), FRAME as i32, 0)
        };
        (got == FRAME as i32).then_some(out)
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: состояние создано в `new` и больше никому не нужно.
        unsafe { opus_encoder_destroy(self.0) };
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: состояние создано в `new` и больше никому не нужно.
        unsafe { opus_decoder_destroy(self.0) };
    }
}
