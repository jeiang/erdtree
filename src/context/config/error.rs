use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("The configuration file is improperly formatted: {}: {source}", path.display())]
    InvalidFormat {
        path: PathBuf,
        source: toml::de::Error,
    },

    #[error("The configuration file could not be read: {}: {source}", path.display())]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("Named table '{0}' was not found in '.erdtree.toml'")]
    MissingAltConfig(String),

    #[error("'{0}' is required to be a pointer-sized unsigned integer type")]
    InvalidInteger(String),

    #[error("'{0}' has a type that is invalid")]
    InvalidArgument(String),
}
