fn main() {
    check_distribution();
    slint_build::compile("ui/main.slint").expect("failed to compile slint UI");
}

/// Ошибка в этих параметрах навсегда оставила бы игроков без обновлений,
/// поэтому такая сборка не должна получиться. См. src/distribution.rs.
fn check_distribution() {
    let id = env("RUMARY_LAUNCHER_ID");
    assert!(
        id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
        "RUMARY_LAUNCHER_ID may contain only a-z, 0-9 and -"
    );

    let name = env("RUMARY_LAUNCHER_NAME");
    assert!(
        name.trim() == name && !name.contains(char::is_control),
        "RUMARY_LAUNCHER_NAME must be one line without spaces around it"
    );

    let version = env("RUMARY_LAUNCHER_VERSION");
    let is_number = |part: &str| {
        part.parse::<u64>().is_ok_and(|number| number.to_string() == part)
    };
    assert!(
        version.is_empty() || version.split('.').count() == 3 && version.split('.').all(is_number),
        "RUMARY_LAUNCHER_VERSION must look like 1.2.3"
    );

    let (api_url, update_url) = (env("RUMARY_API_URL"), env("RUMARY_UPDATE_URL"));
    for url in [&api_url, &update_url] {
        assert!(
            url.is_empty() || url.starts_with("https://") || url.starts_with("http://"),
            "RUMARY_API_URL and RUMARY_UPDATE_URL must start with https:// or http://"
        );
    }

    let key = env("RUMARY_UPDATE_KEY");
    if !key.is_empty() {
        assert!(
            key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()),
            "RUMARY_UPDATE_KEY must be 64 hex characters"
        );
        assert!(
            !(api_url.is_empty() && update_url.is_empty()),
            "RUMARY_UPDATE_KEY needs RUMARY_UPDATE_URL or RUMARY_API_URL"
        );
    }
}

fn env(name: &str) -> String {
    println!("cargo::rerun-if-env-changed={name}");
    std::env::var(name).unwrap_or_default()
}
