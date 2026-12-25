//! Журнал в logcat: обычный вывод программы Android выбрасывает.

use std::ffi::{CString, c_char, c_int};
use std::io::{Result, Write};

#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(level: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

const INFO: c_int = 4;

pub struct Line;

impl Write for Line {
    fn write(&mut self, line: &[u8]) -> Result<usize> {
        let text: Vec<u8> = line.iter().copied().filter(|byte| *byte != 0).collect();
        if let Ok(text) = CString::new(text) {
            // SAFETY: обе строки живы до конца вызова и заканчиваются нулём.
            unsafe { __android_log_write(INFO, c"P2Call".as_ptr(), text.as_ptr()) };
        }
        Ok(line.len())
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}
