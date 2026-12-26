//! Файлы, которые не портятся на полуслове и не видны другим пользователям компьютера.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(data) => Ok(Some(data)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("не прочитать {}", name(path))),
    }
}

/// Пишет рядом и подменяет разом: сбой посреди записи оставит прежний файл целым.
pub fn write(path: &Path, data: &[u8]) -> Result<()> {
    let fresh = path.with_extension("new");
    let save = || {
        let mut file = private(OpenOptions::new().write(true).create(true).truncate(true), &fresh)?;
        file.write_all(data)?;
        file.sync_all()?;
        fs::rename(&fresh, path)
    };
    save().with_context(|| format!("не записать {}", name(path)))
}

/// Открывает файл так, что прочесть его может только владелец.
pub fn private(options: &mut OpenOptions, path: &Path) -> std::io::Result<File> {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(options, 0o600);
    options.open(path)
}

pub fn folder(path: &Path) -> Result<()> {
    fs::create_dir_all(path).with_context(|| format!("не создать папку {}", name(path)))?;
    #[cfg(unix)]
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    Ok(())
}

/// Файлы папки с таким окончанием: имя без него и путь. Папки может ещё не быть.
pub fn list(dir: &Path, ending: &str) -> Result<Vec<(String, PathBuf)>> {
    let entries = match fs::read_dir(dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.with_context(|| format!("не прочитать папку {}", name(dir)))?,
    };
    let paths = entries.filter_map(|entry| Some(entry.ok()?.path()));
    let ours = paths.filter(|path| path.extension().is_some_and(|known| known == ending));
    Ok(ours.filter_map(|p| Some((p.file_stem()?.to_str()?.to_owned(), p))).collect())
}

fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn folder() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("p2call-test-{}", uuid::Uuid::new_v4()));
        super::folder(&dir).unwrap();
        dir
    }

    #[test]
    fn write_replaces_the_whole_file() {
        let dir = folder();
        let path = dir.join("a.bin");
        assert_eq!(read(&path).unwrap(), None);
        write(&path, b"long text").unwrap();
        write(&path, b"hi").unwrap();
        assert_eq!(read(&path).unwrap().unwrap(), b"hi");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&path), mode(&dir)), (0o600, 0o700));
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
