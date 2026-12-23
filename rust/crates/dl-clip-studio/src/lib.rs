pub mod consent;
pub mod description;
pub mod export;
pub mod model;
pub mod privacy;
pub mod retention;
pub mod store;
pub mod voting;

pub const PAGE_SIZE: i64 = 50;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("not found")]
    NotFound,
    #[error("revision conflict")]
    Conflict,
    #[error("invalid: {0}")]
    Invalid(&'static str),
    #[error("duplicate clip")]
    Duplicate,
    #[error("import blocked for this subject")]
    ImportBlocked,
    #[error("no valid consent")]
    NoConsent,
    #[error("voting is closed")]
    VotingClosed,
    #[error("clips not usable: {0:?}")]
    Unusable(Vec<i64>),
    #[error("publication can still be published")]
    StillPublishable,
    #[error("cut contains a deleted clip")]
    OutdatedCut,
    #[error("package predates a clip deletion")]
    RecutNeeded,
    #[error("subject tag keys unavailable")]
    Keys,
    #[error("database: {0}")]
    Db(#[from] sqlx::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("zip: {0}")]
    Zip(#[from] zip::result::ZipError),
}

impl From<dl_central_db::CentralDbError> for Error {
    fn from(_: dl_central_db::CentralDbError) -> Self {
        Self::Keys
    }
}

pub type Result<T> = std::result::Result<T, Error>;
