use crate::domain::api::{BuildFile, Configuration, NewConfiguration, UpdateConfiguration};
use crate::domain::api::value_object::error::ValueObjectError;
use crate::domain::api::value_object::instance::InstanceId;
use crate::domain::api::value_object::name::{DirectoryName, DisplayName};
use crate::domain::api::value_object::url::IconUrl;
use crate::dto::api::request::{NewConfigurationRequest, UpdateConfigurationRequest};
use crate::dto::api::response::{File, FileType, GetConfigurationResponse};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

/// Папка модов: лишний мод ломает вход на сервер, поэтому она строгая.
const HARD_DIR: &str = "mods";

impl GetConfigurationResponse {
    /// `files` — итоговый состав: общие файлы сборки с отличиями конфигурации.
    pub fn new(config: Configuration, files: Vec<BuildFile>) -> Self {
        let id: Uuid = config.id.into();
        let files: HashMap<String, File> = files
            .into_iter()
            .filter_map(|entry| {
                let file = entry.file?;
                let response = File {
                    sha1: file.sha1,
                    sha256: file.sha256.as_str().to_string(),
                    size: file.size,
                    file_type: if entry.required { FileType::Required } else { FileType::Optional },
                    url: format!("/api/v1/download/{id}/{}", encode_path(&entry.path)),
                };
                Some((entry.path, response))
            })
            .collect();

        // Строгой папка становится, только если сборка что-то в неё кладёт:
        // иначе лаунчер стёр бы игроку все его моды.
        let dirs: BTreeSet<&str> = files
            .keys()
            .filter_map(|path| path.split_once('/').map(|(dir, _)| dir))
            .collect();
        let (hard_dirs, soft_dirs) = dirs
            .into_iter()
            .map(String::from)
            .partition(|dir| dir.eq_ignore_ascii_case(HARD_DIR));

        Self {
            id,
            icon: config.icon.map(Into::into),
            dir_name: config.dir_name.into(),
            display_name: config.display_name.into(),
            instance_id: config.instance_id.into(),
            hard_dirs,
            soft_dirs,
            files,
        }
    }
}

fn encode_path(path: &str) -> String {
    path.bytes().fold(String::with_capacity(path.len()), |mut url, byte| {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                url.push(byte as char)
            }
            _ => url.push_str(&format!("%{byte:02X}")),
        }
        url
    })
}

impl TryFrom<NewConfigurationRequest> for NewConfiguration {
    type Error = ValueObjectError;

    fn try_from(request: NewConfigurationRequest) -> Result<Self, Self::Error> {
        let dir_name = request.dir_name.try_into()?;
        let display_name = request.display_name.try_into()?;
        let icon = request.icon.try_into()?;
        Ok(NewConfiguration {
            icon,
            dir_name,
            display_name,
            instance_id: request.instance_id.into(),
            is_public: request.is_public,
        })
    }
}

impl TryFrom<UpdateConfigurationRequest> for UpdateConfiguration {
    type Error = ValueObjectError;

    fn try_from(value: UpdateConfigurationRequest) -> Result<Self, Self::Error> {
        let instance_id = value.instance_id.map(InstanceId::from);
        let dir_name = value.dir_name.map(DirectoryName::try_from).transpose()?;
        let display_name = value.display_name.map(DisplayName::try_from).transpose()?;
        let icon = value.icon.map(IconUrl::try_from).transpose()?;
        Ok(UpdateConfiguration {
            icon,
            dir_name,
            display_name,
            instance_id,
        })
    }
}
