use crate::domain::api::value_object::file::StoredFileError;
use crate::domain::api::{BuildFile, SetBuildFile, StoredFile};
use crate::dto::api::request::SetBuildFileRequest;
use crate::dto::api::response::{BuildFileResponse, StoredFileResponse};

impl From<StoredFile> for StoredFileResponse {
    fn from(file: StoredFile) -> Self {
        Self {
            sha256: file.sha256.as_str().to_string(),
            sha1: file.sha1,
            size: file.size,
            name: file.name,
            created_at: file.created_at,
            usage_count: file.usage_count,
        }
    }
}

impl From<BuildFile> for BuildFileResponse {
    fn from(entry: BuildFile) -> Self {
        Self {
            path: entry.path,
            required: entry.required,
            file: entry.file.map(Into::into),
        }
    }
}

impl TryFrom<SetBuildFileRequest> for SetBuildFile {
    type Error = StoredFileError;

    fn try_from(request: SetBuildFileRequest) -> Result<Self, Self::Error> {
        Ok(Self {
            path: request.path.try_into()?,
            required: request.required,
            sha256: request.sha256.map(TryInto::try_into).transpose()?,
        })
    }
}
