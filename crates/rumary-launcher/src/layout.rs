//! Папка лаунчера и перенос файлов из прежней раскладки.
//!
//! ```text
//! versions/<версия>/client.jar
//! libraries/<путь Maven>               общие для всех версий и загрузчиков
//! assets/indexes/<id>.json
//! assets/objects/ab/<sha1>             общие для всех версий
//! loaders/<версия>/<загрузчик>/profile.json
//! files/ab/<sha256>                    файлы с нашего сервера
//! instances/<сборка>/<конфигурация>/   папка игры
//! ```
//!
//! Раньше у каждой версии были свои `assets/<версия>` и `libraries/<версия>`,
//! а у каждого загрузчика — своя `libraries`.

use crate::launch::JarFile;
use crate::loader::{LoaderProfile, PROFILE_FILE};
use crate::util;
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use tokio::task;

/// Что делать с файлом, который на новом месте уже есть.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Existing {
    Keep,
    /// Заменить, если содержимое другое. Одинаковый файл не трогаем: на Windows
    /// запущенная игра не даёт его заменить.
    Replace,
}

/// Переносит старые папки. Ошибка не мешает запуску: недостающее скачается,
/// а остальное перенесёт следующий запуск.
pub async fn migrate(root: &Path) {
    let root = root.to_path_buf();
    let result = task::spawn_blocking(move || {
        for (name, step) in [
            ("libraries", migrate_libraries as fn(&Path) -> io::Result<()>),
            ("assets", migrate_assets),
            ("loaders", migrate_loaders),
        ] {
            if let Err(err) = step(&root) {
                eprintln!("failed to move old {name}: {err}");
            }
        }
    })
    .await;
    if let Err(err) = result {
        eprintln!("failed to move old files: {err}");
    }
}

fn migrate_libraries(root: &Path) -> io::Result<()> {
    // По имени версию не отличить от группы Maven, но у версии есть и своя папка.
    let libraries = util::libraries_path(root);
    for version in subdirs(&root.join("versions"))? {
        let Some(name) = version.file_name() else { continue };
        merge_dir(&libraries.join(name), &libraries, Existing::Keep)?;
    }
    Ok(())
}

fn migrate_assets(root: &Path) -> io::Result<()> {
    let assets = util::assets_path(root);
    for dir in subdirs(&assets)? {
        if dir.join("objects").is_dir() || dir.join("indexes").is_dir() {
            merge_dir(&dir, &assets, Existing::Keep)?;
        }
    }
    Ok(())
}

fn migrate_loaders(root: &Path) -> io::Result<()> {
    for version in subdirs(&root.join("loaders"))? {
        for dir in subdirs(&version)? {
            let libraries = dir.join("libraries");
            if !libraries.is_dir() {
                continue;
            }
            let profile_path = dir.join(PROFILE_FILE);
            let profile = fs::read(&profile_path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<LoaderProfile>(&bytes).ok());
            let Some(mut profile) = profile else {
                // Без профиля установка не закончена, её всё равно начинать заново.
                fs::remove_dir_all(&dir)?;
                continue;
            };
            // Список готов до переноса: после сбоя в папке будет уже не всё.
            if profile.installed_files.is_empty() {
                profile.installed_files = unlisted_files(&libraries, &profile.libraries)?;
                let part = dir.join("profile.json.part");
                fs::write(&part, serde_json::to_vec_pretty(&profile)?)?;
                fs::rename(&part, &profile_path)?;
            }
            // Копия игры, которую оставил установщик.
            let versions = dir.join("versions");
            if versions.is_dir() {
                fs::remove_dir_all(versions)?;
            }
            merge_dir(&libraries, &util::libraries_path(root), Existing::Keep)?;
        }
    }
    Ok(())
}

/// Переносит содержимое `from` в `to` и удаляет пустые папки. По символическим
/// ссылкам не переходит и оставляет их на месте.
pub fn merge_dir(from: &Path, to: &Path, existing: Existing) -> io::Result<()> {
    let entries = match fs::read_dir(from) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    fs::create_dir_all(to)?;
    for entry in entries {
        let entry = entry?;
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            merge_dir(&source, &target, existing)?;
        } else if kind.is_file() {
            let keep = target.is_file()
                && (existing == Existing::Keep || has_same_content(&source, &target)?);
            if keep {
                fs::remove_file(&source)?;
            } else {
                fs::rename(&source, &target)?;
            }
        }
    }
    // Непустая папка не удалится, это и нужно.
    let _ = fs::remove_dir(from);
    Ok(())
}

/// Пути файлов в папке библиотек, которых нет среди `known`.
pub fn unlisted_files(libraries: &Path, known: &[JarFile]) -> io::Result<Vec<String>> {
    let known: HashSet<&str> = known.iter().map(|jar| jar.path.as_str()).collect();
    let mut files = Vec::new();
    let mut dirs = vec![(libraries.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = format!("{prefix}{}", entry.file_name().to_string_lossy());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                dirs.push((entry.path(), format!("{path}/")));
            } else if kind.is_file() && !path.ends_with(".part") && !known.contains(path.as_str()) {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

fn has_same_content(a: &Path, b: &Path) -> io::Result<bool> {
    let (a, b) = (fs::File::open(a)?, fs::File::open(b)?);
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let mut b = io::BufReader::new(b).bytes();
    for byte in io::BufReader::new(a).bytes() {
        if b.next().transpose()? != Some(byte?) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn subdirs(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        }
    }
    Ok(dirs)
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
