//! Оверлей в Android рисует `Overlay.kt`; разрешение на него человек даёт в настройках телефона.

use std::collections::HashSet;
use std::sync::OnceLock;

use anyhow::Result;
use tokio::sync::watch;

use super::Scene;
use crate::app::App;
use crate::notify::{overlay, overlay_allowed, overlay_face};

/// Рисуют по очереди: иначе «говорит» и «замолчал» могли бы поменяться местами.
pub fn show(_: &App, scene: Option<Scene>) {
    static WISH: OnceLock<watch::Sender<Option<Scene>>> = OnceLock::new();
    let wish = WISH.get_or_init(|| {
        let (sender, mut wish) = watch::channel(None);
        tauri::async_runtime::spawn(async move {
            // Какие аватарки уже отданы: они тяжелее всего остального.
            let mut faces = HashSet::new();
            while wish.changed().await.is_ok() {
                let scene = wish.borrow_and_update().clone();
                if let Err(error) = draw(scene, &mut faces).await {
                    tracing::warn!("оверлей: {error:#}");
                }
            }
        });
        sender
    });
    wish.send_replace(scene);
}

async fn draw(scene: Option<Scene>, faces: &mut HashSet<String>) -> Result<()> {
    let Some(scene) = scene else {
        faces.clear();
        return overlay(None).await;
    };
    for row in &scene.rows {
        let Some(at) = row.face else { continue };
        let key = format!("{}/{}/{at}", row.base, row.id);
        if !faces.contains(&key)
            && let Some(data) = App::get().and_then(|app| app.core.face(&row.base, &row.id).ok())
        {
            overlay_face(key.clone(), data).await?;
            faces.insert(key);
        }
    }
    overlay(Some(serde_json::to_string(&scene)?)).await
}

/// Разрешено ли рисовать поверх других программ; `ask` — открыть страницу, где это разрешают.
pub async fn allowed(ask: bool) -> Result<bool> {
    overlay_allowed(ask).await
}
