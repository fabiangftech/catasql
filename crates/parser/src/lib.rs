//! SQL parsing: `sqlparser-rs` with the PostgreSQL dialect.
//!
//! Grammar: <https://fabiangftech.github.io/catasql/#/en/specification/grammar>
//!
//! v0.1 parses standard SQL only. The CataSQL extensions (`PUBLISH`,
//! `CREATE TOPIC`, rules, workflows) arrive with keyword pre-dispatch in a
//! `dialect` module.

use catasql_core::{Error, Result, SqlState};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::keywords::Keyword;
use sqlparser::parser::{Parser, ParserError};
use sqlparser::tokenizer::Token;

pub use sqlparser::ast;

/// Parses one or more `;`-separated statements. Errors use SQLSTATE `42601`.
///
/// `CREATE USER` is parsed as PostgreSQL defines it: `CREATE ROLE` with
/// `LOGIN` by default. (sqlparser parses it with Snowflake's grammar.)
pub fn parse(sql: &str) -> Result<Vec<ast::Statement>> {
    statements(sql).map_err(|e| Error::new(SqlState::SYNTAX_ERROR, e.to_string()))
}

/// [`Parser::parse_statements`] with the `CREATE USER` pre-dispatch.
fn statements(sql: &str) -> std::result::Result<Vec<ast::Statement>, ParserError> {
    let dialect = PostgreSqlDialect {};
    let mut parser = Parser::new(&dialect).try_with_sql(sql)?;
    let mut out = Vec::new();
    let mut expecting_delimiter = false;
    loop {
        while parser.consume_token(&Token::SemiColon) {
            expecting_delimiter = false;
        }
        let next = parser.peek_token();
        if next.token == Token::EOF {
            return Ok(out);
        }
        if expecting_delimiter {
            return parser.expected("end of statement", next);
        }
        let statement = if parser.parse_keywords(&[Keyword::CREATE, Keyword::USER]) {
            let mut role = parser.parse_create_role(ast::RoleKeyword::Role)?;
            role.login.get_or_insert(true);
            ast::Statement::CreateRole(role)
        } else {
            parser.parse_statement()?
        };
        out.push(statement);
        expecting_delimiter = true;
    }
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
        assert_eq!(parse(";;SELECT 1;").unwrap().len(), 1);
        assert!(parse("SELECT 1 SELECT 2").is_err());
    }

    #[test]
    fn create_user_is_a_login_role() {
        let login = |sql: &str| match parse(sql).unwrap().remove(0) {
            ast::Statement::CreateRole(r) => r.login,
            other => panic!("{other:?}"),
        };
        assert_eq!(login("CREATE USER bob WITH PASSWORD 'x'"), Some(true));
        assert_eq!(login("create user bob nologin"), Some(false));
        assert_eq!(login("CREATE ROLE bob"), None);
        assert_eq!(parse("CREATE USER a; CREATE USER b").unwrap().len(), 2);
    }

    #[test]
    fn expressions_roundtrip_through_display() {
        let e = parse_expr("price >= 0 AND (qty IS NULL OR qty < 10)").unwrap();
        assert_eq!(parse_expr(&e.to_string()).unwrap(), e);
        assert!(parse_expr("1 +").is_err());
        assert!(parse_expr("1 2").is_err());
    }
}
