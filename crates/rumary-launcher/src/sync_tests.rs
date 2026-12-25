use super::*;
use crate::test_server::{self, LOGIN, PASSWORD, Shared};
use rumary_dto::dto::api::response::File;
use tempfile::TempDir;
use uuid::Uuid;

struct Fixture {
    api: ApiClient,
    server: Shared,
    temp: TempDir,
    configuration: GetConfigurationResponse,
}

impl Fixture {
    async fn new() -> Self {
        let (url, server) = test_server::start().await;
        let api = ApiClient::new(&url, None).unwrap();
        api.login(LOGIN.into(), PASSWORD.into()).await.unwrap();
        Self { api, server, temp: tempfile::tempdir().unwrap(), configuration: configuration() }
    }

    fn build(&self) -> PathBuf {
        self.temp.path().join("build")
    }

    /// Добавляет файл в список и на сервер.
    fn publish(&mut self, path: &str, content: &str, file_type: FileType) {
        let file = File {
            sha1: String::new(),
            sha256: hex::encode(Sha256::digest(content)),
            size: content.len() as i64,
            file_type,
            url: format!("/files/{path}"),
        };
        self.configuration.files.insert(path.to_string(), file);
        self.serve(path, content);
    }

    fn serve(&self, path: &str, content: &str) {
        self.server.lock().unwrap().files.insert(path.to_string(), content.into());
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.build().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn stored(&self, content: &str) -> PathBuf {
        let sha256 = FileHash::try_from(hex::encode(Sha256::digest(content))).unwrap();
        stored_path(&self.temp.path().join("files"), &sha256)
    }

    fn read(&self, path: &str) -> Option<String> {
        fs::read_to_string(self.build().join(path)).ok()
    }

    fn take_downloads(&self) -> Vec<String> {
        let mut downloads = std::mem::take(&mut self.server.lock().unwrap().downloads);
        downloads.sort();
        downloads
    }

    async fn sync(&self) -> SyncResult<SyncReport> {
        self.sync_to(self.build()).await
    }

    async fn sync_to(&self, build: PathBuf) -> SyncResult<SyncReport> {
        let json = serde_json::to_vec(&self.configuration).unwrap();
        let configuration = serde_json::from_slice(&json).unwrap();
        sync(&self.api, configuration, build, self.temp.path().join("files"), |_, _| {}).await
    }
}

fn configuration() -> GetConfigurationResponse {
    GetConfigurationResponse {
        id: Uuid::new_v4(),
        icon: None,
        dir_name: "low".into(),
        display_name: "Low".into(),
        instance_id: Uuid::new_v4(),
        hard_dirs: vec!["mods".into()],
        soft_dirs: vec!["config".into()],
        files: HashMap::new(),
    }
}

#[tokio::test]
async fn downloads_only_new_and_changed_files() {
    let mut fixture = Fixture::new().await;
    fixture.publish("mods/new.jar", "new", FileType::Required);
    fixture.publish("mods/changed.jar", "bbb", FileType::Required);
    fixture.publish("mods/same.jar", "same", FileType::Required);
    fixture.publish("options.txt", "options", FileType::Required);
    // Тот же размер: изменение видно только по хешу.
    fixture.write("mods/changed.jar", "aaa");
    fixture.write("mods/same.jar", "same");

    let report = fixture.sync().await.unwrap();
    assert_eq!(report, SyncReport { updated: 3, removed: 0 });
    assert_eq!(fixture.take_downloads(), ["mods/changed.jar", "mods/new.jar", "options.txt"]);
    assert_eq!(fixture.read("mods/new.jar").as_deref(), Some("new"));
    assert_eq!(fixture.read("mods/changed.jar").as_deref(), Some("bbb"));
    assert_eq!(fixture.read("options.txt").as_deref(), Some("options"));
    assert!(!fixture.build().join(STAGING_DIR).exists());

    assert_eq!(fixture.sync().await.unwrap(), SyncReport::default());
    assert!(fixture.take_downloads().is_empty());
}

#[tokio::test]
async fn removes_extra_files_only_from_hard_dirs() {
    let mut fixture = Fixture::new().await;
    fixture.configuration.soft_dirs.push("mods/player".into());
    fixture.publish("mods/a.jar", "a", FileType::Required);
    fixture.publish("config/a.json", "a", FileType::Required);
    for path in ["mods/extra.jar", "mods/sub/extra.jar"] {
        fixture.write(path, "extra");
    }
    let player_files = ["mods/player/map.dat", "config/player.json", "saves/world/level.dat", "own.txt"];
    for path in player_files {
        fixture.write(path, "player");
    }

    assert_eq!(fixture.sync().await.unwrap(), SyncReport { updated: 2, removed: 2 });
    assert_eq!(fixture.read("mods/a.jar").as_deref(), Some("a"));
    assert!(!fixture.build().join("mods/extra.jar").exists());
    assert!(!fixture.build().join("mods/sub").exists());
    for path in player_files {
        assert_eq!(fixture.read(path).as_deref(), Some("player"), "{path}");
    }
}

#[tokio::test]
async fn optional_file_is_updated_but_not_imposed() {
    let mut fixture = Fixture::new().await;
    fixture.publish("mods/absent.jar", "new", FileType::Optional);
    fixture.publish("mods/present.jar", "new", FileType::Optional);
    fixture.write("mods/present.jar", "old");

    assert_eq!(fixture.sync().await.unwrap(), SyncReport { updated: 1, removed: 0 });
    assert_eq!(fixture.read("mods/absent.jar"), None);
    assert_eq!(fixture.read("mods/present.jar").as_deref(), Some("new"));
}

#[tokio::test]
async fn corrupted_download_leaves_build_untouched() {
    let mut fixture = Fixture::new().await;
    fixture.publish("mods/a.jar", "good", FileType::Required);
    fixture.write("mods/a.jar", "old");
    fixture.write("mods/extra.jar", "extra");

    // Подмена того же размера, обрыв и лишние данные.
    for content in ["evil", "go", "good and more"] {
        fixture.serve("mods/a.jar", content);
        let error = fixture.sync().await.unwrap_err();
        assert!(matches!(error, SyncError::Corrupted(_)), "{error}");
        assert_eq!(fixture.read("mods/a.jar").as_deref(), Some("old"));
        assert_eq!(fixture.read("mods/extra.jar").as_deref(), Some("extra"));
        assert_eq!(fixture.take_downloads().len(), DOWNLOAD_ATTEMPTS as usize);
    }

    fixture.serve("mods/a.jar", "good");
    fixture.sync().await.unwrap();
    assert_eq!(fixture.read("mods/a.jar").as_deref(), Some("good"));
}

#[tokio::test]
async fn builds_share_downloaded_files() {
    let mut fixture = Fixture::new().await;
    fixture.publish("mods/a.jar", "mod", FileType::Required);
    fixture.publish("config/a.json", "config", FileType::Required);
    fixture.sync().await.unwrap();
    assert_eq!(fixture.take_downloads().len(), 2);

    let other = fixture.temp.path().join("other");
    fixture.sync_to(other.clone()).await.unwrap();
    assert!(fixture.take_downloads().is_empty());
    let same = |path| same_file::is_same_file(fixture.build().join(path), other.join(path)).unwrap();
    assert!(same("mods/a.jar"));
    // Настройки игра правит на месте, поэтому у каждой сборки они свои.
    assert!(!same("config/a.json"));
    fixture.write("config/a.json", "changed");
    assert_eq!(fs::read_to_string(other.join("config/a.json")).unwrap(), "config");
    assert_eq!(fs::read_to_string(fixture.stored("config")).unwrap(), "config");
}

#[tokio::test]
async fn damaged_shared_file_is_downloaded_again() {
    let mut fixture = Fixture::new().await;
    fixture.publish("mods/a.jar", "good", FileType::Required);
    let other = fixture.temp.path().join("other");
    fixture.sync().await.unwrap();
    fixture.sync_to(other.clone()).await.unwrap();
    fixture.take_downloads();

    // Запись через ссылку портит файл сразу везде.
    fixture.write("mods/a.jar", "evil");
    assert_eq!(fs::read_to_string(fixture.stored("good")).unwrap(), "evil");
    fixture.sync().await.unwrap();
    fixture.sync_to(other.clone()).await.unwrap();
    assert_eq!(fixture.take_downloads().len(), 1);
    assert_eq!(fixture.read("mods/a.jar").as_deref(), Some("good"));
    assert_eq!(fs::read_to_string(other.join("mods/a.jar")).unwrap(), "good");
}

#[tokio::test]
async fn existing_copies_become_shared() {
    let mut fixture = Fixture::new().await;
    fixture.publish("mods/a.jar", "a", FileType::Required);
    let other = fixture.temp.path().join("other");
    fixture.write("mods/a.jar", "a");
    fs::create_dir_all(other.join("mods")).unwrap();
    fs::write(other.join("mods/a.jar"), "a").unwrap();

    assert_eq!(fixture.sync().await.unwrap(), SyncReport::default());
    assert_eq!(fixture.sync_to(other.clone()).await.unwrap(), SyncReport::default());
    assert!(fixture.take_downloads().is_empty());
    let mod_path = fixture.build().join("mods/a.jar");
    assert!(same_file::is_same_file(&mod_path, other.join("mods/a.jar")).unwrap());
    assert!(same_file::is_same_file(&mod_path, fixture.stored("a")).unwrap());
}

#[tokio::test]
async fn same_content_is_downloaded_once() {
    let mut fixture = Fixture::new().await;
    let paths = ["mods/a.jar", "mods/b.jar", "config/c.jar"];
    for path in paths {
        fixture.publish(path, "same", FileType::Required);
    }
    assert_eq!(fixture.sync().await.unwrap().updated, 3);
    assert_eq!(fixture.take_downloads().len(), 1);
    for path in paths {
        assert_eq!(fixture.read(path).as_deref(), Some("same"), "{path}");
    }
}

#[tokio::test]
async fn dangerous_paths_are_rejected_before_any_change() {
    let paths = [
        "../outside.txt",
        "mods/../../outside.txt",
        "/tmp/outside.txt",
        "C:/outside.txt",
        "mods\\..\\..\\outside.txt",
        ".rumary-sync/a",
        "",
    ];
    for path in paths {
        let mut fixture = Fixture::new().await;
        fixture.publish("mods/a.jar", "a", FileType::Required);
        fixture.publish(path, "evil", FileType::Required);
        let error = fixture.sync().await.unwrap_err();
        assert!(matches!(error, SyncError::DangerousPath(_)), "{path:?}: {error}");
        assert!(!fixture.build().exists() && !fixture.temp.path().join("outside.txt").exists());
    }
    for dir in ["", "..", "mods/..", "/"] {
        let mut fixture = Fixture::new().await;
        fixture.write("own.txt", "player");
        fixture.configuration.hard_dirs = vec![dir.into()];
        assert!(matches!(fixture.sync().await, Err(SyncError::DangerousPath(_))), "{dir:?}");
        assert_eq!(fixture.read("own.txt").as_deref(), Some("player"));
    }
}

#[test]
fn build_directory_names_are_single_segments() {
    let root = Path::new("root");
    assert_eq!(build_dir(root, "foo", "low").unwrap(), root.join("instances/foo/low"));
    for (instance, configuration) in [("..", "low"), ("foo", ".."), ("a/b", "low"), ("foo", "")] {
        assert!(build_dir(root, instance, configuration).is_err());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn symlinks_cannot_lead_outside() {
    use std::os::unix::fs::symlink;

    // Папка сборки подменена ссылкой: ни записи, ни удаления снаружи.
    for (link, path) in [("mods", "mods/a.jar"), ("config", "config/sub/a.json")] {
        let mut fixture = Fixture::new().await;
        let outside = fixture.temp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("own.jar"), "player").unwrap();
        fs::create_dir_all(fixture.build()).unwrap();
        symlink(&outside, fixture.build().join(link)).unwrap();
        fixture.publish(path, "a", FileType::Required);

        assert!(matches!(fixture.sync().await, Err(SyncError::DangerousPath(_))), "{link}");
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    }

    // Ссылки внутри строгой папки заменяются или удаляются, а их цели остаются.
    let mut fixture = Fixture::new().await;
    let outside = fixture.temp.path().join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("own.jar"), "player").unwrap();
    fs::create_dir_all(fixture.build().join("mods")).unwrap();
    symlink(&outside, fixture.build().join("mods/dir")).unwrap();
    symlink(outside.join("own.jar"), fixture.build().join("mods/a.jar")).unwrap();
    fixture.publish("mods/a.jar", "a", FileType::Required);

    assert_eq!(fixture.sync().await.unwrap(), SyncReport { updated: 1, removed: 1 });
    assert_eq!(fixture.read("mods/a.jar").as_deref(), Some("a"));
    assert!(!fixture.build().join("mods/a.jar").is_symlink());
    assert_eq!(fs::read_to_string(outside.join("own.jar")).unwrap(), "player");
}

#[tokio::test]
async fn expired_token_is_refreshed_once_during_sync() {
    let mut fixture = Fixture::new().await;
    for index in 0..20 {
        fixture.publish(&format!("mods/{index}.jar"), &index.to_string(), FileType::Required);
    }
    fixture.server.lock().unwrap().access_expired = true;
    assert_eq!(fixture.sync().await.unwrap().updated, 20);
    assert_eq!(fixture.server.lock().unwrap().refreshes, 1);
}
