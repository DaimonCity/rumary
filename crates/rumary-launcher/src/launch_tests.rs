use super::*;
use serde_json::json;

fn library(name: &str) -> serde_json::Value {
    let path = maven_path(name).unwrap();
    let artifact = json!({ "path": path, "sha1": "00", "size": 1, "url": format!("https://l/{path}") });
    json!({ "name": name, "downloads": { "artifact": artifact } })
}

fn only_on(mut library: serde_json::Value, os: &str) -> serde_json::Value {
    library["rules"] = json!([{ "action": "allow", "os": { "name": os } }]);
    library
}

fn version(libraries: Vec<serde_json::Value>) -> VersionJson {
    serde_json::from_value(json!({
        "id": "1.21.1",
        "arguments": {
            "game": ["--username", "${auth_player_name}"],
            "jvm": [
                { "rules": [{ "action": "allow", "os": { "name": "osx" } }], "value": ["-XstartOnFirstThread"] },
                "-Djava.library.path=${natives_directory}",
                "-cp",
                "${classpath}"
            ]
        },
        "assetIndex": { "id": "17", "sha1": "00", "size": 1, "totalSize": 1, "url": "https://a" },
        "assets": "17",
        "complianceLevel": 1,
        "downloads": { "client": { "sha1": "00", "size": 1, "url": "https://c" } },
        "javaVersion": { "component": "java-runtime-delta", "majorVersion": 21 },
        "libraries": libraries,
        "mainClass": VANILLA_MAIN_CLASS,
        "minimumLauncherVersion": 21,
        "releaseTime": "",
        "time": "",
        "type": "release"
    }))
    .unwrap()
}

fn game() -> VersionJson {
    version(vec![
        library("org.slf4j:slf4j-api:2.0.9"),
        library("org.ow2.asm:asm:9.3"),
        library("org.lwjgl:lwjgl:3.3.3"),
        only_on(library("org.lwjgl:lwjgl:3.3.3:natives-linux"), "linux"),
        only_on(library("org.lwjgl:lwjgl:3.3.3:natives-windows"), "windows"),
    ])
}

fn loader(main_class: &str, jvm: &[&str], game: &[&str], libraries: &[&str]) -> LoaderProfile {
    let arguments = |list: &[&str]| list.iter().map(|s| Argument::String(s.to_string())).collect();
    LoaderProfile {
        main_class: main_class.into(),
        jvm_args: arguments(jvm),
        game_args: arguments(game),
        libraries: libraries
            .iter()
            .map(|name| JarFile::new(name, maven_path(name).unwrap(), String::new(), None).unwrap())
            .collect(),
    }
}

fn paths(loader: bool) -> LaunchPaths {
    LaunchPaths {
        root: "/root".into(),
        game_dir: "/root/instances/foo/low".into(),
        loader_libraries: loader.then(|| "/root/loaders/x/libraries".into()),
    }
}

fn player() -> Player {
    Player { name: "Steve_1".into(), uuid: uuid::Uuid::from_u128(1) }
}

/// Classpath без общего начала путей: остаётся то, что важно для порядка.
fn classpath(args: &MinecraftLaunchArgs) -> Vec<&str> {
    args.classpath
        .split(':')
        .map(|path| path.strip_prefix(&*text(Path::new("/root/"))).unwrap())
        .collect()
}

fn has_pair(args: &[String], name: &str, value: &str) -> bool {
    args.windows(2).any(|pair| pair == [name, value])
}

#[test]
fn vanilla_runs_through_bootstrap() {
    let args = build(&game(), None, &paths(false), &player(), OsType::Linux).unwrap();
    assert_eq!(
        classpath(&args),
        [
            BOOTSTRAP_JAR,
            "libraries/1.21.1/org/slf4j/slf4j-api/2.0.9/slf4j-api-2.0.9.jar",
            "libraries/1.21.1/org/ow2/asm/asm/9.3/asm-9.3.jar",
            "libraries/1.21.1/org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3.jar",
            "libraries/1.21.1/org/lwjgl/lwjgl/3.3.3/lwjgl-3.3.3-natives-linux.jar",
            "versions/1.21.1/client.jar",
        ]
    );
    assert_eq!(args.main_class, BOOTSTRAP_MAIN_CLASS);
    assert_eq!(
        args.jvm_args,
        ["-Xmx2G", "-Dloader=vanilla", "-Djava.library.path=/root/natives/1.21.1"]
    );
    assert!(has_pair(&args.game_args, "--username", "Steve_1"));
    assert!(has_pair(&args.game_args, "--uuid", "00000000-0000-0000-0000-000000000001"));
    assert!(has_pair(&args.game_args, "--accessToken", NO_MOJANG_TOKEN));
    assert!(has_pair(&args.game_args, "--gameDir", "/root/instances/foo/low"));
    assert!(has_pair(&args.game_args, "--assetsDir", "/root/assets/1.21.1"));
    assert!(has_pair(&args.game_args, "--assetIndex", "17"));
    assert!(has_pair(&args.game_args, "--version", "1.21.1"));
}

#[test]
fn fabric_library_versions_replace_game_ones() {
    let knot = "net.fabricmc.loader.impl.launch.knot.KnotClient";
    let emu = "-DFabricMcEmu= net.minecraft.client.main.Main ";
    let fabric = loader(knot, &[emu], &[], &["org.ow2.asm:asm:9.7.1", "net.fabricmc:fabric-loader:0.16.10"]);
    let args = build(&game(), Some(&fabric), &paths(true), &player(), OsType::Linux).unwrap();
    let classpath = classpath(&args);
    assert_eq!(
        classpath[..3],
        [
            BOOTSTRAP_JAR,
            "loaders/x/libraries/org/ow2/asm/asm/9.7.1/asm-9.7.1.jar",
            "loaders/x/libraries/net/fabricmc/fabric-loader/0.16.10/fabric-loader-0.16.10.jar",
        ]
    );
    assert_eq!(classpath.iter().filter(|path| path.contains("/asm-")).count(), 1);
    assert_eq!(classpath.last(), Some(&"versions/1.21.1/client.jar"));
    assert_eq!(args.main_class, BOOTSTRAP_MAIN_CLASS);
    assert!(args.jvm_args.contains(&"-Dloader=fabric".to_string()));
    // Пробелы внутри значения — часть одного аргумента.
    assert!(args.jvm_args.contains(&emu.to_string()));
}

#[test]
fn neoforge_starts_directly_with_its_own_arguments() {
    let neoforge = loader(
        "cpw.mods.bootstraplauncher.BootstrapLauncher",
        &[
            "-DignoreList=client-extra,${version_name}.jar",
            "-p",
            "${library_directory}/a.jar${classpath_separator}${library_directory}/b.jar",
            "--add-opens",
            "java.base/a=b",
            "--add-opens",
            "java.base/c=d",
        ],
        &["--launchTarget", "forgeclient"],
        &["net.neoforged.fancymodloader:loader:4.0.45"],
    );
    let args = build(&game(), Some(&neoforge), &paths(true), &player(), OsType::Linux).unwrap();
    assert_eq!(args.main_class, neoforge.main_class);
    assert!(!args.classpath.contains(BOOTSTRAP_JAR));
    assert!(!args.jvm_args.iter().any(|arg| arg.starts_with("-Dloader=")));
    assert_eq!(
        args.jvm_args[2..],
        [
            "-DignoreList=client-extra,client.jar",
            "-p",
            "/root/loaders/x/libraries/a.jar:/root/loaders/x/libraries/b.jar",
            "--add-opens",
            "java.base/a=b",
            "--add-opens",
            "java.base/c=d",
        ]
    );
    assert!(has_pair(&args.game_args, "--launchTarget", "forgeclient"));
    assert!(has_pair(&args.game_args, "--version", "1.21.1"));
}

#[test]
fn bootstrap_is_skipped_without_slf4j() {
    let version = version(vec![library("org.ow2.asm:asm:9.3")]);
    let args = build(&version, None, &paths(false), &player(), OsType::Linux).unwrap();
    assert_eq!(args.main_class, VANILLA_MAIN_CLASS);
    assert!(!args.classpath.contains(BOOTSTRAP_JAR));
}

#[test]
fn libraries_and_arguments_depend_on_os() {
    let args = build(&game(), None, &paths(false), &player(), OsType::Windows).unwrap();
    assert!(args.classpath.contains("natives-windows.jar;"));
    assert!(!args.classpath.contains("natives-linux"));
    let args = build(&game(), None, &paths(false), &player(), OsType::MacOs).unwrap();
    assert!(!args.classpath.contains("natives"));
    assert!(args.jvm_args.contains(&"-XstartOnFirstThread".to_string()));
}

#[test]
fn last_matching_rule_decides() {
    let rules = |json| serde_json::from_value::<Vec<Rule>>(json).unwrap();
    let except_osx = rules(json!([
        { "action": "allow" },
        { "action": "disallow", "os": { "name": "osx" } }
    ]));
    assert!(is_allowed(Some(&except_osx), OsType::Linux));
    assert!(!is_allowed(Some(&except_osx), OsType::MacOs));
    assert!(is_allowed(None, OsType::Linux));
    assert!(!is_allowed(Some(&[]), OsType::Linux));
}

#[test]
fn old_natives_are_added_as_separate_jars() {
    let mut lwjgl = library("org.lwjgl:lwjgl:3.2.2");
    lwjgl["natives"] = json!({ "linux": "natives-linux" });
    lwjgl["downloads"]["classifiers"] = json!({
        "natives-linux": { "path": "n/linux.jar", "sha1": "11", "size": 1, "url": "https://n" }
    });
    let libraries: Vec<Library> = vec![serde_json::from_value(lwjgl).unwrap()];
    let paths = |os| {
        let jars = game_libraries(&libraries, os).unwrap();
        jars.into_iter().map(|jar| jar.path).collect::<Vec<_>>()
    };
    let main = "org/lwjgl/lwjgl/3.2.2/lwjgl-3.2.2.jar";
    assert_eq!(paths(OsType::Linux), [main, "n/linux.jar"]);
    assert_eq!(paths(OsType::Windows), [main]);
}

#[test]
fn library_path_cannot_leave_its_directory() {
    for path in ["../a.jar", "/a.jar", "a/../../b.jar", ""] {
        assert!(JarFile::new("a:b:1", path.into(), String::new(), None).is_err(), "{path:?}");
    }
}

#[test]
fn maven_coordinates_become_paths() {
    let cases = [
        ("a.b:c:1.0", Some("a/b/c/1.0/c-1.0.jar")),
        ("a.b:c:1.0:client", Some("a/b/c/1.0/c-1.0-client.jar")),
        ("a.b:c:1.0:mappings@txt", Some("a/b/c/1.0/c-1.0-mappings.txt")),
        ("a.b:c", None),
    ];
    for (name, path) in cases {
        assert_eq!(maven_path(name).as_deref(), path, "{name}");
    }
}

#[test]
fn command_runs_in_the_build_directory() {
    let args = build(&game(), None, &paths(false), &player(), OsType::Linux).unwrap();
    let command = java_command(&args);
    assert_eq!(command.get_current_dir(), Some(Path::new("/root/instances/foo/low")));
    let list: Vec<_> = command.get_args().map(|arg| arg.to_str().unwrap()).collect();
    let main = list.iter().position(|arg| *arg == BOOTSTRAP_MAIN_CLASS).unwrap();
    assert_eq!(list[main - 2..main], ["-cp", args.classpath.as_str()]);
    assert_eq!(list[main + 1], "--username");
}
