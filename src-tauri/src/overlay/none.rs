//! iPhone не разрешает показывать что-либо поверх других приложений.

use anyhow::Result;

use super::Scene;
use crate::app::App;

pub async fn allowed(_: bool) -> Result<bool> {
    Ok(false)
}

pub fn show(_: &App, _: Option<Scene>) {}
