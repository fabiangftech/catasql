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

/// Parses a single expression, as stored in the catalog for `CHECK` and
/// `DEFAULT`. Trailing input is a syntax error.
pub fn parse_expr(sql: &str) -> Result<ast::Expr> {
    let syntax =
        |e: sqlparser::parser::ParserError| Error::new(SqlState::SYNTAX_ERROR, e.to_string());
    let dialect = PostgreSqlDialect {};
    let mut parser = Parser::new(&dialect).try_with_sql(sql).map_err(syntax)?;
    let expr = parser.parse_expr().map_err(syntax)?;
    parser
        .expect_token(&sqlparser::tokenizer::Token::EOF)
        .map_err(syntax)?;
    Ok(expr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_many_and_reports_syntax_errors() {
        assert_eq!(parse("SELECT 1; SELECT 2").unwrap().len(), 2);
        assert_eq!(parse("SELEC 1").unwrap_err().state, SqlState::SYNTAX_ERROR);
    }

    #[test]
    fn expressions_roundtrip_through_display() {
        let e = parse_expr("price >= 0 AND (qty IS NULL OR qty < 10)").unwrap();
        assert_eq!(parse_expr(&e.to_string()).unwrap(), e);
        assert!(parse_expr("1 +").is_err());
        assert!(parse_expr("1 2").is_err());
    }
}
