//! Ключи, подпись и публикация выпусков лаунчера. См. docs/launcher-updates.md.

mod publish;
mod signing;

use std::error::Error;
use std::path::Path;
use std::process::ExitCode;

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;

const USAGE: &str = "\
Использование:
  rumary-launcher-builder keygen <файл для закрытого ключа>
      Создаёт пару ключей. Закрытый ключ пишет в файл, открытый выводит на экран.

  rumary-launcher-builder publish <версия X.Y.Z> <платформа>=<файл>...
      Подписывает файлы и публикует их в API. Платформа: windows-x86_64, linux-x86_64,
      macos-aarch64, macos-x86_64...

Переменные окружения для publish:
  RUMARY_UPDATE_URL            адрес API с выпусками, по умолчанию RUMARY_API_URL
  RUMARY_LAUNCHER_ID           идентификатор лаунчера, по умолчанию rumary
  RUMARY_UPDATE_KEY            открытый ключ, с которым собран лаунчер
  RUMARY_UPDATE_PRIVATE_KEY    закрытый ключ
  RUMARY_PUBLISH_LOGIN         аккаунт с правом launcher.create, без 2FA
  RUMARY_PUBLISH_PASSWORD      его пароль";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["keygen", path] => keygen(Path::new(path)),
        ["publish", version, files @ ..] if !files.is_empty() => {
            publish::publish(version, files).await
        }
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

fn keygen(path: &Path) -> Result<()> {
    let key = signing::PrivateKey::generate()?;
    key.save(path)?;
    println!("RUMARY_UPDATE_KEY={}", key.public_hex());
    eprintln!(
        "Закрытый ключ записан в {}. Сохраните копию в надёжном месте: \
         без него уже установленные лаунчеры не обновить.",
        path.display()
    );
    Ok(())
}
