//! SQLSTATE-coded errors.
//!
//! PostgreSQL codes are reused whenever the meaning matches; CataSQL-specific
//! conditions use class `CQ`. Catalog:
//! <https://fabiangftech.github.io/catasql/#/en/specification/errors>

use std::fmt;

/// A five-character SQLSTATE.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SqlState([u8; 5]);

impl SqlState {
    pub const fn new(code: &[u8; 5]) -> Self {
        Self(*code)
    }

    /// Parses a five-character code such as `"40001"` (as sent on the wire).
    pub fn from_code(code: &str) -> Option<Self> {
        let bytes: [u8; 5] = code.as_bytes().try_into().ok()?;
        bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            .then_some(Self(bytes))
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("SQLSTATE is ASCII")
    }

    /// `true` for errors where the client may safely retry the transaction.
    pub fn is_retryable(&self) -> bool {
        matches!(
            &self.0,
            b"40001" | b"40P01" | b"CQ014" | b"CQ041" | b"CQ060"
        )
    }

    // PostgreSQL classes reused by CataSQL.
    pub const UNIQUE_VIOLATION: SqlState = SqlState::new(b"23505");
    pub const DUPLICATE_OBJECT: SqlState = SqlState::new(b"42710");
    pub const NOT_NULL_VIOLATION: SqlState = SqlState::new(b"23502");
    pub const CHECK_VIOLATION: SqlState = SqlState::new(b"23514");
    pub const READ_ONLY_SQL_TRANSACTION: SqlState = SqlState::new(b"25006");
    pub const SERIALIZATION_FAILURE: SqlState = SqlState::new(b"40001");
    pub const SYNTAX_ERROR: SqlState = SqlState::new(b"42601");
    pub const UNDEFINED_TABLE: SqlState = SqlState::new(b"42P01");
    pub const UNDEFINED_COLUMN: SqlState = SqlState::new(b"42703");
    pub const QUERY_CANCELED: SqlState = SqlState::new(b"57014");
    pub const FEATURE_NOT_SUPPORTED: SqlState = SqlState::new(b"0A000");
    pub const INTERNAL_ERROR: SqlState = SqlState::new(b"XX000");
    pub const DATA_CORRUPTED: SqlState = SqlState::new(b"XX001");
    pub const IO_ERROR: SqlState = SqlState::new(b"58030");
    pub const STRING_DATA_RIGHT_TRUNCATION: SqlState = SqlState::new(b"22001");
    pub const NUMERIC_VALUE_OUT_OF_RANGE: SqlState = SqlState::new(b"22003");
    pub const INVALID_TEXT_REPRESENTATION: SqlState = SqlState::new(b"22P02");
    pub const IN_FAILED_SQL_TRANSACTION: SqlState = SqlState::new(b"25P02");
    pub const INVALID_SCHEMA_NAME: SqlState = SqlState::new(b"3F000");
    pub const DUPLICATE_COLUMN: SqlState = SqlState::new(b"42701");
    pub const UNDEFINED_OBJECT: SqlState = SqlState::new(b"42704");
    pub const INSUFFICIENT_PRIVILEGE: SqlState = SqlState::new(b"42501");
    pub const RESERVED_NAME: SqlState = SqlState::new(b"42939");
    pub const INVALID_GRANT_OPERATION: SqlState = SqlState::new(b"0LP01");
    pub const DEPENDENT_OBJECTS_STILL_EXIST: SqlState = SqlState::new(b"2BP01");
    pub const OBJECT_IN_USE: SqlState = SqlState::new(b"55006");
    pub const INVALID_AUTHORIZATION_SPECIFICATION: SqlState = SqlState::new(b"28000");
    pub const DATATYPE_MISMATCH: SqlState = SqlState::new(b"42804");
    pub const UNDEFINED_FUNCTION: SqlState = SqlState::new(b"42883");
    pub const DUPLICATE_TABLE: SqlState = SqlState::new(b"42P07");
    pub const INVALID_TABLE_DEFINITION: SqlState = SqlState::new(b"42P16");
}

impl fmt::Debug for SqlState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Display for SqlState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The error type returned across CataSQL crates.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{state}: {message}")]
pub struct Error {
    pub state: SqlState,
    pub message: String,
}

impl Error {
    pub fn new(state: SqlState, message: impl Into<String>) -> Self {
        Self {
            state,
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(SqlState::INTERNAL_ERROR, message)
    }

    pub fn corrupted(message: impl Into<String>) -> Self {
        Self::new(SqlState::DATA_CORRUPTED, message)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_and_retry() {
        let e = Error::new(SqlState::SERIALIZATION_FAILURE, "write conflict");
        assert_eq!(e.to_string(), "40001: write conflict");
        assert!(e.state.is_retryable());
        assert!(!SqlState::UNIQUE_VIOLATION.is_retryable());
    }
}
