//! Картинки, которые человек поставил фоном. Лежат запечатанными и устройство не покидают.

use std::collections::BTreeSet;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use uuid::Uuid;

use crate::core::Core;
use crate::files;
use crate::shelf::picture;
use crate::store::Design;

/// Интерфейс заранее уменьшает картинку до размера экрана.
const MAX_WALL: usize = 6_000_000;
const MAX_SIDE: u32 = 4096;
/// Больше тем и отдельных фонов человек не заведёт, а лишнее осталось бы навсегда.
const MOST: usize = 500;

impl Design {
    fn pictures(&self) -> BTreeSet<Uuid> {
        self.paper.iter().chain(self.papers.values()).filter_map(|paper| paper.picture).collect()
    }
}

impl Core {
    fn walls(&self) -> PathBuf {
        self.options.dir.join("walls")
    }

    fn wall_path(&self, id: Uuid) -> PathBuf {
        self.walls().join(format!("{}.bin", id.simple()))
    }

    /// Запоминает картинку для фона. Фоном она станет, когда её назовут в оформлении.
    pub fn add_wall(&self, data: &[u8]) -> Result<Uuid> {
        let size = picture(data).context("Это не картинка")?;
        if data.len() > MAX_WALL || size.iter().any(|side| *side > MAX_SIDE) {
            bail!("Картинка слишком большая");
        }
        let id = Uuid::new_v4();
        let sealed = self.vault()?.store.sealer().seal(&format!("wall/{id}"), data)?;
        files::folder(&self.walls())?;
        self.sweep_walls();
        files::write(&self.wall_path(id), &sealed)?;
        Ok(id)
    }

    /// Картинка фона, байт в байт.
    pub fn wall(&self, id: Uuid) -> Result<Vec<u8>> {
        let sealed = files::read(&self.wall_path(id))?.context("картинка потерялась")?;
        self.vault()?.store.sealer().open(&format!("wall/{id}"), &sealed)
    }

    pub fn set_design(&self, mut design: Design) -> Result<()> {
        design.own.truncate(MOST);
        while design.papers.len() > MOST {
            design.papers.pop_first();
        }
        let now = design.pictures();
        let before = self
            .vault()?
            .store
            .change(|saved| std::mem::replace(&mut saved.settings.design, design).pictures());
        for id in before.difference(&now) {
            let _ = std::fs::remove_file(self.wall_path(*id));
        }
        Ok(())
    }

    /// Убирает картинки, которые выбрали, но фоном так и не сделали.
    fn sweep_walls(&self) {
        let used: BTreeSet<_> =
            self.settings().design.pictures().into_iter().map(|id| self.wall_path(id)).collect();
        for file in std::fs::read_dir(self.walls()).into_iter().flatten().flatten() {
            if !used.contains(&file.path()) {
                let _ = std::fs::remove_file(file.path());
            }
        }
    }
}
