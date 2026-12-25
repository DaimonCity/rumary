//! Сборка classpath и аргументов игры. Здесь нет ни сети, ни диска.

use crate::loader::LoaderProfile;
use crate::player::Player;
use crate::util;
use rumary_dto::domain::api::value_object::file::BuildPath;
use rumary_dto::domain::launcher::MinecraftLaunchArgs;
use rumary_dto::domain::launcher::state::OsType;
use rumary_dto::mojang::dto::response::{Argument, ArgumentValue, Library, Rule, VersionJson};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::env::consts::ARCH;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const JAVA: &str = "java";
/// Bootstrap ищет слово `bootstrap` в classpath, поэтому имя менять нельзя.
pub const BOOTSTRAP_JAR: &str = "rumary-bootstrap-1.0-without-token.jar";
const BOOTSTRAP_MAIN_CLASS: &str = "net.daimon.bootstrap.Main";
/// Bootstrap пишет в журнал через slf4j, а в игре он есть только с 1.18.
const BOOTSTRAP_REQUIRES: &str = "org.slf4j:slf4j-api";
const VANILLA_MAIN_CLASS: &str = "net.minecraft.client.main.Main";
const CLIENT_JAR_STEM: &str = "client";
/// Игра требует токен Mojang, а его у нас нет. Токен API сюда передавать нельзя:
/// командную строку видят другие программы, а моды могут его прочитать.
const NO_MOJANG_TOKEN: &str = "0";

/// Библиотека, которую осталось скачать и добавить в classpath.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JarFile {
    /// Координаты Maven: `группа:имя:версия[:классификатор]`.
    pub name: String,
    pub path: String,
    /// Пустой, если файл создаёт установщик загрузчика.
    pub url: String,
    pub sha1: Option<String>,
}

impl JarFile {
    /// Путь приходит из сети и не должен выводить за папку библиотек.
    pub fn new(name: &str, path: String, url: String, sha1: Option<String>) -> Result<Self, String> {
        let path = BuildPath::try_from(path).map_err(|err| format!("{name}: {err}"))?;
        Ok(Self { name: name.to_string(), path: path.as_str().to_string(), url, sha1 })
    }

    /// Одна и та же библиотека разных версий даёт одинаковый ключ.
    fn key(&self) -> String {
        let mut parts: Vec<&str> = self.name.split(':').collect();
        if parts.len() > 2 {
            parts.remove(2);
        }
        parts.join(":")
    }
}

/// `группа:имя:версия[:классификатор][@расширение]` → путь в репозитории Maven.
pub fn maven_path(name: &str) -> Option<String> {
    let (name, extension) = name.split_once('@').unwrap_or((name, "jar"));
    let parts: Vec<&str> = name.split(':').collect();
    let (&[group, artifact, version], classifier) = (parts.get(..3)?.try_into().ok()?, parts.get(3));
    let classifier = classifier.map(|value| format!("-{value}")).unwrap_or_default();
    let group = group.replace('.', "/");
    Some(format!("{group}/{artifact}/{version}/{artifact}-{version}{classifier}.{extension}"))
}

/// Библиотеки игры для этой системы.
pub fn game_libraries(libraries: &[Library], os: OsType) -> Result<Vec<JarFile>, String> {
    let mut jars: Vec<JarFile> = Vec::new();
    for library in libraries {
        if !is_allowed(library.rules.as_deref(), os) {
            continue;
        }
        let Some(downloads) = &library.downloads else {
            return Err(format!("no download for {}", library.name));
        };
        // До 1.19 нативные библиотеки лежат отдельно. LWJGL 3 сам достаёт их из classpath.
        let native = library.natives.as_ref().and_then(|natives| natives.get(os_name(os)));
        let native = native.and_then(|classifier| {
            let classifier = classifier.replace("${arch}", if ARCH == "x86" { "32" } else { "64" });
            let file = downloads.classifiers.as_ref()?.get(&classifier)?;
            Some((format!("{}:{classifier}", library.name), file))
        });
        let artifact = downloads.artifact.as_ref().map(|file| (library.name.clone(), file));
        for (name, file) in artifact.into_iter().chain(native) {
            let path = file.path.clone().or_else(|| maven_path(&name));
            let path = path.ok_or_else(|| format!("no path for {name}"))?;
            let jar = JarFile::new(&name, path, file.url.clone(), Some(file.sha1.clone()))?;
            if !jars.iter().any(|known| known.path == jar.path) {
                jars.push(jar);
            }
        }
    }
    Ok(jars)
}

/// Папки запуска. Все пути абсолютные: игра работает из папки сборки.
pub struct LaunchPaths {
    pub root: PathBuf,
    pub game_dir: PathBuf,
    /// Библиотеки загрузчика, если он есть.
    pub loader_libraries: Option<PathBuf>,
}

pub fn build(
    version: &VersionJson,
    loader: Option<&LoaderProfile>,
    paths: &LaunchPaths,
    player: &Player,
    os: OsType,
) -> Result<MinecraftLaunchArgs, String> {
    let game_libraries_dir = util::get_libraries_path(&paths.root, &version.id);
    let loader_libraries_dir = paths.loader_libraries.as_deref().unwrap_or(&game_libraries_dir);
    let separator = if os == OsType::Windows { ";" } else { ":" };

    let game_jars = game_libraries(&version.libraries, os)?;
    let main_class = loader.map_or(VANILLA_MAIN_CLASS, |loader| &loader.main_class);
    let has_slf4j = game_jars.iter().any(|jar| jar.key() == BOOTSTRAP_REQUIRES);
    let bootstrap = bootstrap_loader(main_class).filter(|_| has_slf4j);

    let mut classpath = Vec::new();
    if bootstrap.is_some() {
        classpath.push(paths.root.join(BOOTSTRAP_JAR));
    }
    // Версии библиотек выбирает загрузчик: две версии ASM сразу ломают Fabric.
    let mut seen = HashSet::new();
    let loader_jars = loader.map(|loader| loader.libraries.as_slice()).unwrap_or_default();
    let jars = loader_jars
        .iter()
        .map(|jar| (loader_libraries_dir, jar))
        .chain(game_jars.iter().map(|jar| (game_libraries_dir.as_path(), jar)));
    for (dir, jar) in jars {
        if seen.insert(jar.key()) {
            classpath.push(dir.join(&jar.path));
        }
    }
    let client_dir = util::minecraft_jar_path(&paths.root, &version.id);
    classpath.push(client_dir.join(format!("{CLIENT_JAR_STEM}.jar")));
    let classpath = classpath.iter().map(|path| text(path)).collect::<Vec<_>>().join(separator);

    let natives = text(&util::natives_path(&paths.root, &version.id));
    let libraries = text(loader_libraries_dir);
    let substitute = |value: String| {
        [
            ("${natives_directory}", natives.as_str()),
            ("${library_directory}", &libraries),
            ("${classpath_separator}", separator),
            // Forge по этому имени исключает из classpath исходный клиент.
            ("${version_name}", CLIENT_JAR_STEM),
            ("${launcher_name}", "rumary-launcher"),
            ("${launcher_version}", env!("CARGO_PKG_VERSION")),
        ]
        .into_iter()
        .fold(value, |value, (name, replacement)| value.replace(name, replacement))
    };

    let mut jvm_args = vec!["-Xmx2G".to_string()];
    if let Some(loader) = bootstrap {
        jvm_args.push(format!("-Dloader={loader}"));
    }
    let version_args = version.arguments.as_ref().and_then(|arguments| arguments.jvm.as_deref());
    let loader_args = loader.map(|loader| loader.jvm_args.as_slice());
    jvm_args.extend(
        version_args
            .into_iter()
            .chain(loader_args)
            .flat_map(|arguments| flatten(arguments, os))
            // Classpath добавляет `java_command`.
            .filter(|value| value != "-cp" && value != "${classpath}")
            .map(substitute),
    );

    let mut game_args: Vec<String> = [
        ("username", player.name.clone()),
        ("uuid", player.uuid.to_string()),
        ("accessToken", NO_MOJANG_TOKEN.to_string()),
        ("gameDir", text(&paths.game_dir)),
        ("versionType", "release".to_string()),
        ("version", version.id.clone()),
        ("assetsDir", text(&util::assets_path(&paths.root, &version.id))),
        ("assetIndex", version.asset_index.id.clone()),
    ]
    .into_iter()
    .flat_map(|(name, value)| [format!("--{name}"), value])
    .collect();
    if let Some(loader) = loader {
        game_args.extend(flatten(&loader.game_args, os));
    }

    Ok(MinecraftLaunchArgs {
        jvm_args,
        main_class: match bootstrap {
            Some(_) => BOOTSTRAP_MAIN_CLASS.to_string(),
            None => main_class.to_string(),
        },
        game_args,
        classpath,
        game_dir: paths.game_dir.clone(),
    })
}

pub fn java_command(args: &MinecraftLaunchArgs) -> Command {
    let mut command = Command::new(JAVA);
    // Моды и журнал пишут по относительным путям, их место в папке сборки.
    command
        .current_dir(&args.game_dir)
        .args(&args.jvm_args)
        .arg("-cp")
        .arg(&args.classpath)
        .arg(&args.main_class)
        .args(&args.game_args);
    command
}

/// Главный класс bootstrap выбирает по `-Dloader` и знает только эти три.
/// Остальные (NeoForge, Forge с 1.17) запускаются напрямую.
fn bootstrap_loader(main_class: &str) -> Option<&'static str> {
    match main_class {
        VANILLA_MAIN_CLASS => Some("vanilla"),
        "net.fabricmc.loader.impl.launch.knot.KnotClient" => Some("fabric"),
        "cpw.mods.modlauncher.Launcher" => Some("forge"),
        _ => None,
    }
}

fn flatten(arguments: &[Argument], os: OsType) -> Vec<String> {
    let mut values = Vec::new();
    for argument in arguments {
        match argument {
            Argument::String(value) => values.push(value.clone()),
            Argument::Complex { rules, value } if is_allowed(rules.as_deref(), os) => match value {
                ArgumentValue::Single(value) => values.push(value.clone()),
                ArgumentValue::Multiple(list) => values.extend(list.iter().cloned()),
            },
            Argument::Complex { .. } => {}
        }
    }
    values
}

/// Без правил разрешено всё, иначе решает последнее подходящее.
fn is_allowed(rules: Option<&[Rule]>, os: OsType) -> bool {
    let Some(rules) = rules else {
        return true;
    };
    rules.iter().fold(false, |allowed, rule| {
        let matches = rule.os.as_ref().is_none_or(|rule| {
            rule.name.as_deref().is_none_or(|name| name == os_name(os))
                && rule.arch.as_deref().is_none_or(|arch| arch == ARCH)
        });
        if matches { rule.action == "allow" } else { allowed }
    })
}

fn os_name(os: OsType) -> &'static str {
    match os {
        OsType::Windows => "windows",
        OsType::Linux => "linux",
        OsType::MacOs => "osx",
    }
}

fn text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
#[path = "launch_tests.rs"]
mod tests;
