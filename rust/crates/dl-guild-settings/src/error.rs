#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("revision conflict, current revision is {current}")]
    Conflict { current: i64 },
    #[error("invalid value for {field}")]
    Invalid { field: String },
    #[error("not found")]
    NotFound,
    #[error("home server cannot be removed or deleted")]
    HomeProtected,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

impl StoreError {
    pub(crate) fn invalid(field: impl Into<String>) -> Self {
        Self::Invalid {
            field: field.into(),
        }
    }
}

fn violation(error: &sqlx::Error) -> Option<&dyn sqlx::error::DatabaseError> {
    let database = error.as_database_error()?;
    database
        .code()
        .is_some_and(|code| code.starts_with("23") || code.starts_with("22"))
        .then_some(database)
}

pub(crate) fn invalid_field(error: sqlx::Error, table: &str) -> StoreError {
    let Some(database) = violation(&error) else {
        return error.into();
    };
    let column = database
        .constraint()
        .and_then(|name| name.strip_prefix(table))
        .and_then(|name| name.strip_prefix('_'))
        .and_then(|name| name.strip_suffix("_check"));
    StoreError::invalid(column.unwrap_or(table))
}

pub(crate) fn invalid_list(error: sqlx::Error, field: &str) -> StoreError {
    if violation(&error).is_some() {
        StoreError::invalid(field)
    } else {
        error.into()
    }
}
