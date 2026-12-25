use super::*;
use tempfile::TempDir;

fn write(root: &TempDir, path: &str, content: &str) {
    let path = root.path().join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn read(root: &TempDir, path: &str) -> Option<String> {
    fs::read_to_string(root.path().join(path)).ok()
}

fn profile(jar: &str) -> String {
    let jar = JarFile::new("a:a:1", jar.into(), "https://example.com/a.jar".into(), None).unwrap();
    let profile = LoaderProfile {
        main_class: "Main".into(),
        jvm_args: vec![],
        game_args: vec![],
        libraries: vec![jar],
        installed_files: vec![],
    };
    let mut json = serde_json::to_value(profile).unwrap();
    // Прежние версии лаунчера этого поля не писали.
    json.as_object_mut().unwrap().remove("installed_files");
    json.to_string()
}

#[tokio::test]
async fn old_folders_are_merged_once() {
    let root = tempfile::tempdir().unwrap();
    for version in ["1.21.4", "1.21.8"] {
        write(&root, &format!("versions/{version}/client.jar"), version);
        write(&root, &format!("libraries/{version}/com/a/1/a-1.jar"), "a");
        write(&root, &format!("libraries/{version}/com/{version}.jar"), version);
        write(&root, &format!("assets/{version}/objects/ab/abc"), "asset");
        write(&root, &format!("assets/{version}/indexes/{version}.json"), "{}");
    }
    let fabric = "loaders/1.21.4/fabric-1";
    write(&root, &format!("{fabric}/profile.json"), &profile("com/a/1/a-1.jar"));
    write(&root, &format!("{fabric}/libraries/com/a/1/a-1.jar"), "a");
    write(&root, &format!("{fabric}/libraries/net/client/srg.jar"), "srg");
    write(&root, &format!("{fabric}/versions/1.21.4/1.21.4.jar"), "copy");
    write(&root, "loaders/1.21.4/forge-1/libraries/broken.jar", "broken");
    write(&root, "instances/foo/low/options.txt", "player");

    for _ in 0..2 {
        migrate(root.path()).await;
        for version in ["1.21.4", "1.21.8"] {
            assert_eq!(read(&root, &format!("libraries/com/{version}.jar")).as_deref(), Some(version));
            assert_eq!(read(&root, &format!("assets/indexes/{version}.json")).as_deref(), Some("{}"));
            assert_eq!(read(&root, &format!("versions/{version}/client.jar")).as_deref(), Some(version));
            assert!(!root.path().join("libraries").join(version).exists());
            assert!(!root.path().join("assets").join(version).exists());
        }
        assert_eq!(read(&root, "libraries/com/a/1/a-1.jar").as_deref(), Some("a"));
        assert_eq!(read(&root, "libraries/net/client/srg.jar").as_deref(), Some("srg"));
        assert_eq!(read(&root, "assets/objects/ab/abc").as_deref(), Some("asset"));
        assert_eq!(read(&root, "instances/foo/low/options.txt").as_deref(), Some("player"));

        let profile: LoaderProfile =
            serde_json::from_str(&read(&root, &format!("{fabric}/profile.json")).unwrap()).unwrap();
        assert_eq!(profile.installed_files, ["net/client/srg.jar"]);
        assert!(!root.path().join(fabric).join("libraries").exists());
        assert!(!root.path().join(fabric).join("versions").exists());
        // Незаконченную установку не переносим.
        assert!(!root.path().join("loaders/1.21.4/forge-1").exists());
        assert!(!root.path().join("libraries/broken.jar").exists());
    }
}

#[test]
fn merge_replaces_only_different_files() {
    let root = tempfile::tempdir().unwrap();
    for (path, content) in [("from/a", "new"), ("to/a", "old"), ("from/b", "same"), ("to/b", "same")] {
        write(&root, path, content);
    }
    let modified = |path| fs::metadata(root.path().join(path)).unwrap().modified().unwrap();
    let before = modified("to/b");
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(&root, "from/b", "same");
    merge_dir(&root.path().join("from"), &root.path().join("to"), Existing::Replace).unwrap();
    assert_eq!(read(&root, "to/a").as_deref(), Some("new"));
    assert_eq!(modified("to/b"), before);
    assert!(!root.path().join("from").exists());
}
