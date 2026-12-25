use super::*;
use crate::test_server;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use chrono::Utc;

const PLATFORM: &str = "linux-x86_64";
const OLD: &[u8] = b"old launcher";
const NEW: &[u8] = b"new launcher";

fn key(seed: u8) -> Ed25519KeyPair {
    Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap()
}

fn release(signer: &Ed25519KeyPair, id: &str, version: &str) -> LauncherReleaseResponse {
    let sha256 = hex::encode(Sha256::digest(NEW));
    let parsed = Version::parse(version).unwrap();
    let message = release_message(id, PLATFORM, &parsed, NEW.len() as u64, &sha256);
    LauncherReleaseResponse {
        platform: PLATFORM.into(),
        version: version.into(),
        file_name: "launcher".into(),
        sha256,
        size: NEW.len() as i64,
        signature: hex::encode(signer.sign(message.as_bytes())),
        created_at: Utc::now(),
        url: "http://evil.example/launcher".into(),
    }
}

struct Fixture {
    channel: Channel,
    server: test_server::Shared,
    client: ClientWithMiddleware,
    dir: tempfile::TempDir,
}

impl Fixture {
    async fn new(releases: Vec<LauncherReleaseResponse>) -> Self {
        let (url, server) = test_server::start().await;
        server.lock().unwrap().releases = releases;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("launcher"), OLD).unwrap();
        let channel = Channel {
            url,
            launcher_id: "mine".into(),
            key: key(1).public_key().as_ref().to_vec(),
            platform: PLATFORM.into(),
            version: Version::new(0, 9, 0),
        };
        let client = reqwest_middleware::ClientBuilder::new(reqwest::Client::new()).build();
        Self { channel, server, client, dir }
    }

    async fn found(&self) -> Option<String> {
        let update = self.channel.find_update(&self.client).await.unwrap();
        update.map(|(version, _)| version.to_string())
    }

    fn serve(&self, version: &str, content: &[u8]) {
        let path = format!("{PLATFORM}/{version}");
        self.server.lock().unwrap().files.insert(path, content.to_vec());
    }

    fn exe(&self) -> PathBuf {
        self.dir.path().join("launcher")
    }

    fn file_count(&self) -> usize {
        std::fs::read_dir(self.dir.path()).unwrap().count()
    }
}

#[tokio::test]
async fn newest_release_is_chosen_by_version() {
    let mine = key(1);
    let versions = ["0.8.0", "0.10.0", "0.9.1", "0.9.0"];
    let releases = versions.map(|version| release(&mine, "mine", version)).to_vec();
    let mut fixture = Fixture::new(releases).await;
    assert_eq!(fixture.found().await.as_deref(), Some("0.10.0"));
    // На версию старше не откатываемся.
    fixture.channel.version = Version::new(0, 10, 0);
    assert_eq!(fixture.found().await, None);
    fixture.channel.platform = "windows-x86_64".into();
    fixture.channel.version = Version::new(0, 1, 0);
    assert_eq!(fixture.found().await, None);
}

#[tokio::test]
async fn foreign_and_altered_releases_are_ignored() {
    let mine = key(1);
    // Другой ключ и другой лаунчер с тем же ключом.
    let mut releases = vec![release(&key(2), "mine", "9.0.0"), release(&mine, "other", "8.0.0")];
    let alter = |change: fn(&mut LauncherReleaseResponse)| {
        let mut release = release(&mine, "mine", "1.0.0");
        change(&mut release);
        release
    };
    releases.extend([
        alter(|release| release.version = "7.0.0".into()),
        alter(|release| release.sha256 = "0".repeat(64)),
        alter(|release| release.size += 1),
        alter(|release| release.size = -1),
        alter(|release| release.signature = "zz".into()),
    ]);
    let fixture = Fixture::new(releases).await;
    assert_eq!(fixture.found().await, None);
    // Чужие выпуски не мешают найти свой.
    let own = release(&mine, "mine", "1.0.0");
    fixture.server.lock().unwrap().releases.push(own);
    assert_eq!(fixture.found().await.as_deref(), Some("1.0.0"));
}

#[tokio::test]
async fn verified_file_replaces_launcher() {
    let own = release(&key(1), "mine", "1.0.0");
    let fixture = Fixture::new(vec![own.clone()]).await;
    let exe = fixture.exe();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    for content in [&b"new launch3r"[..], b"new", b"new launcher and more", b""] {
        fixture.serve("1.0.0", content);
        let result = fixture.channel.install(&fixture.client, &own, &exe, |_| {}).await;
        assert!(matches!(result, Err(UpdateError::Install(_))));
        assert_eq!(std::fs::read(&exe).unwrap(), OLD);
        assert_eq!(fixture.file_count(), 1);
    }

    fixture.serve("1.0.0", NEW);
    let mut progress = Vec::new();
    let result = fixture.channel.install(&fixture.client, &own, &exe, |p| progress.push(p)).await;
    result.unwrap();
    assert_eq!(progress.last(), Some(&100));
    assert_eq!(std::fs::read(&exe).unwrap(), NEW);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&exe).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(fixture.file_count(), 1);
    }
}
