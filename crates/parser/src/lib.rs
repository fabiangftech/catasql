//! SQL parsing: `sqlparser-rs` with the PostgreSQL dialect.
//!
//! Grammar: <https://fabiangftech.github.io/catasql/#/en/specification/grammar>
//!
//! v0.1 parses standard SQL only. The CataSQL extensions (`PUBLISH`,
//! `CREATE TOPIC`, rules, workflows) arrive with keyword pre-dispatch in a
//! `dialect` module.

use catasql_core::{Error, Result, SqlState};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

pub use sqlparser::ast;

/// Parses one or more `;`-separated statements. Errors use SQLSTATE `42601`.
pub fn parse(sql: &str) -> Result<Vec<ast::Statement>> {
    Parser::parse_sql(&PostgreSqlDialect {}, sql)
        .map_err(|e| Error::new(SqlState::SYNTAX_ERROR, e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_many_and_reports_syntax_errors() {
        assert_eq!(parse("SELECT 1; SELECT 2").unwrap().len(), 2);
        assert_eq!(parse("SELEC 1").unwrap_err().state, SqlState::SYNTAX_ERROR);
    }
}
