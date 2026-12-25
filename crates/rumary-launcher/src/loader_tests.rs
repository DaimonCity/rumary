use super::*;
use axum::Router;
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use rumary_dto::domain::api::value_object::version::Version;
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::sync::Mutex;

type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// Репозиторий Maven в памяти.
async fn start() -> (String, Files) {
    async fn file(State(files): State<Files>, UrlPath(path): UrlPath<String>) -> Result<Vec<u8>, StatusCode> {
        files.lock().unwrap().get(&path).cloned().ok_or(StatusCode::NOT_FOUND)
    }
    let files = Files::default();
    let router = Router::new().route("/{*path}", axum::routing::get(file)).with_state(files.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (url, files)
}

fn client() -> ClientWithMiddleware {
    reqwest_middleware::ClientBuilder::new(reqwest::Client::new()).build()
}

fn sha1(content: &str) -> String {
    hex::encode(Sha1::digest(content))
}

fn put(files: &Files, path: &str, content: impl Into<Vec<u8>>) {
    files.lock().unwrap().insert(path.into(), content.into());
}

fn version(version: &str) -> Version {
    Version::try_from(version.to_string()).unwrap()
}

fn fabric(libraries: Value) -> Vec<u8> {
    let profile = json!({
        "inheritsFrom": "1.21.1",
        "mainClass": "net.fabricmc.loader.impl.launch.knot.KnotClient",
        "arguments": { "game": [], "jvm": ["-DFabricMcEmu= net.minecraft.client.main.Main "] },
        "libraries": libraries,
    });
    serde_json::to_vec(&profile).unwrap()
}

#[tokio::test]
async fn fabric_hash_comes_from_profile_or_repository() {
    let (url, files) = start().await;
    let library = |name| json!({ "name": name, "url": format!("{url}/") });
    let mut with_hash = library("a:in-profile:1");
    with_hash["sha1"] = json!(sha1("a"));
    put(&files, "profile", fabric(json!([with_hash, library("a:published:1"), library("a:none:1")])));
    put(&files, "a/published/1/published-1.jar.sha1", sha1("b"));

    let profile_url = format!("{url}/profile");
    let profile = fabric_profile(&client(), &profile_url, "1.21.1").await.unwrap();
    let hashes: Vec<_> = profile.libraries.iter().map(|jar| jar.sha1.clone()).collect();
    assert_eq!(hashes, [Some(sha1("a")), Some(sha1("b")), None]);
    assert_eq!(profile.libraries[1].url, format!("{url}/a/published/1/published-1.jar"));

    // Профиль для другой версии игры не подходит.
    assert!(fabric_profile(&client(), &profile_url, "1.20.1").await.is_err());
}

#[tokio::test]
async fn corrupted_library_is_not_installed() {
    let (url, files) = start().await;
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("a/a.jar");
    let jar = |sha1| JarFile::new("a:a:1", "a/a.jar".into(), format!("{url}/a.jar"), sha1).unwrap();
    let jars = [jar(Some(sha1("good")))];

    put(&files, "a.jar", "evil");
    assert!(fetch_jars(&client(), temp.path(), &jars).await.is_err());
    assert!(!path.exists());

    put(&files, "a.jar", "good");
    fetch_jars(&client(), temp.path(), &jars).await.unwrap();
    // Повреждённый на диске файл скачивается заново, целый — нет.
    std::fs::write(&path, "broken").unwrap();
    fetch_jars(&client(), temp.path(), &jars).await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "good");
    files.lock().unwrap().clear();
    fetch_jars(&client(), temp.path(), &jars).await.unwrap();

    // Ответ 404 не должен стать файлом, даже если хеш не публиковали.
    std::fs::remove_file(&path).unwrap();
    assert!(fetch_jars(&client(), temp.path(), &[jar(None)]).await.is_err());
    assert!(!path.exists());
}

#[tokio::test]
async fn installed_loader_is_reused_offline() {
    let temp = tempfile::tempdir().unwrap();
    let libraries = temp.path().join("shared");
    let loader = Loader::Fabric(version("0.16.10"));
    let jar = JarFile::new("a:a:1", "a.jar".into(), String::new(), Some(sha1("a"))).unwrap();
    let profile = LoaderProfile {
        main_class: "Main".into(),
        jvm_args: vec![],
        game_args: vec![],
        libraries: vec![jar],
        installed_files: vec!["client/extra.jar".into()],
    };
    util::save_serde(temp.path().join(PROFILE_FILE), Arc::new(profile)).await.unwrap();
    util::save_file(libraries.join("a.jar"), b"a").await.unwrap();
    let extra = libraries.join("client/extra.jar");
    util::save_file(&extra, b"extra").await.unwrap();
    let on_install = || panic!("must not install");
    let profile = prepare(&client(), temp.path(), &libraries, "1.21.1", &loader, on_install).await.unwrap();
    let profile = profile.unwrap();
    assert_eq!(profile.main_class, "Main");

    // Такой файл не скачать отдельно, поэтому без него нужна новая установка.
    std::fs::remove_file(extra).unwrap();
    assert!(!has_generated_files(&libraries, &profile).await);
}

#[tokio::test]
async fn network_failure_keeps_installed_loader() {
    let (url, _files) = start().await;
    let temp = tempfile::tempdir().unwrap();
    let libraries = temp.path().join("shared");
    let jar = |name: &str, url| JarFile::new(name, format!("{name}.jar"), url, Some(sha1("a"))).unwrap();
    let profile = LoaderProfile {
        main_class: "Main".into(),
        jvm_args: vec![],
        game_args: vec![],
        libraries: vec![jar("generated", String::new()), jar("lost", format!("{url}/lost.jar"))],
        installed_files: vec![],
    };
    let generated = libraries.join("generated.jar");
    util::save_serde(temp.path().join(PROFILE_FILE), Arc::new(profile)).await.unwrap();
    util::save_file(&generated, b"a").await.unwrap();
    let loader = Loader::Forge(version("52.1.0"));
    let on_install = || panic!("must not reinstall");
    assert!(prepare(&client(), temp.path(), &libraries, "1.21.1", &loader, on_install).await.is_err());
    assert!(generated.exists());
}

#[tokio::test]
async fn installed_forge_profile_is_found_next_to_the_game() {
    let temp = tempfile::tempdir().unwrap();
    let artifact = |url| json!({ "path": "f/f-client.jar", "sha1": sha1("f"), "size": 1, "url": url });
    let profile = json!({
        "inheritsFrom": "1.21.1",
        "mainClass": "net.minecraftforge.bootstrap.ForgeBootstrap",
        "arguments": { "game": ["--launchTarget", "forge_client"], "jvm": [] },
        "libraries": [{ "name": "f:f:1:client", "downloads": { "artifact": artifact("") } }],
    });
    let name = "1.21.1-forge-52.1.0";
    for (name, content) in [("1.21.1", json!({})), (name, profile)] {
        let path = temp.path().join(name).join(format!("{name}.json"));
        util::save_file(path, content.to_string().as_bytes()).await.unwrap();
    }
    let profile = installed_profile(temp.path(), "1.21.1").await.unwrap();
    assert_eq!(profile.main_class, "net.minecraftforge.bootstrap.ForgeBootstrap");
    assert_eq!(profile.libraries[0].path, "f/f-client.jar");
    assert_eq!(profile.libraries[0].sha1, Some(sha1("f")));
    assert_eq!(profile.game_args.len(), 2);
}

#[test]
fn installer_urls_follow_each_repository() {
    let forge = installer_url(&Loader::Forge(version("52.1.0")), "1.21.1", "52.1.0");
    assert_eq!(
        forge,
        "https://maven.minecraftforge.net/net/minecraftforge/forge/1.21.1-52.1.0/forge-1.21.1-52.1.0-installer.jar"
    );
    let neoforge = |minecraft, v| installer_url(&Loader::NeoForge(version(v)), minecraft, v);
    assert_eq!(
        neoforge("1.21.1", "21.1.268"),
        "https://maven.neoforged.net/releases/net/neoforged/neoforge/21.1.268/neoforge-21.1.268-installer.jar"
    );
    assert_eq!(
        neoforge("1.20.1", "47.1.106"),
        "https://maven.neoforged.net/releases/net/neoforged/forge/1.20.1-47.1.106/forge-1.20.1-47.1.106-installer.jar"
    );
}
