use thiserror::Error;

#[derive(Debug, Error)]
pub enum HashError {
    #[error("io error at `{path}`: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },

    #[error("root path `{0}` does not exist")]
    RootNotFound(String),

    #[error("root path `{0}` is not a directory")]
    NotADirectory(String),
}

impl HashError {
    pub(crate) fn io(path: impl Into<String>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}
