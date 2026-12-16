//! Bounded reader for a Cloudflare D1 export.
//!
//! A D1 export is SQLite dump syntax: a handful of DDL statements we do not model
//! plus `INSERT INTO <table> (<columns>) VALUES (...), (...);` statements that we
//! do. The reader is deliberately strict — anything it does not understand is a
//! refusal with a line number, never a guess — because a migration that quietly
//! skips an unfamiliar statement looks exactly like a migration that worked.

use std::collections::BTreeMap;

use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum D1ImportError {
    #[error("line {line}: unsupported statement {keyword:?} (this reader models INSERT only)")]
    UnsupportedStatement { line: usize, keyword: String },
    #[error("line {line}: INSERT without an explicit column list is not supported")]
    InsertWithoutColumns { line: usize },
    #[error("line {line}: expected {expected}, found {found:?}")]
    Expected {
        line: usize,
        expected: &'static str,
        found: String,
    },
    #[error("line {line}: unterminated {construct}")]
    Unterminated {
        line: usize,
        construct: &'static str,
    },
    #[error("line {line}: {table} repeats column {column} in one INSERT")]
    DuplicateColumn {
        line: usize,
        table: String,
        column: String,
    },
    #[error("line {line}: row in {table} has {found} values but {columns} columns")]
    RowWidthMismatch {
        line: usize,
        table: String,
        found: usize,
        columns: usize,
    },
    #[error("line {line}: unsupported literal {literal:?}")]
    UnsupportedLiteral { line: usize, literal: String },
    #[error("line {line}: numeric literal {literal:?} does not parse")]
    BadNumber { line: usize, literal: String },
    #[error("line {line}: blob literals (X'..') are not supported")]
    Blob { line: usize },
}

#[derive(Debug, Clone, PartialEq)]
pub enum D1Value {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
}

impl D1Value {
    pub fn as_json(&self) -> serde_json::Value {
        match self {
            Self::Null => serde_json::Value::Null,
            Self::Integer(value) => serde_json::Value::from(*value),
            Self::Real(value) => serde_json::Number::from_f64(*value)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            Self::Text(value) => serde_json::Value::String(value.clone()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct D1Row {
    pub line: usize,
    pub values: BTreeMap<String, D1Value>,
}

#[derive(Debug, Default)]
pub struct D1Export {
    /// Table name -> rows in file order.
    pub tables: BTreeMap<String, Vec<D1Row>>,
    /// DDL and pragma statements seen and deliberately not modelled.
    pub ignored_statements: usize,
}

impl D1Export {
    pub fn rows(&self, table: &str) -> &[D1Row] {
        self.tables.get(table).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn row_count(&self, table: &str) -> usize {
        self.rows(table).len()
    }
}

struct Cursor {
    chars: Vec<char>,
    position: usize,
    line: usize,
}

impl Cursor {
    fn new(text: &str) -> Self {
        Self {
            chars: text.chars().collect(),
            position: 0,
            line: 1,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.position).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let character = self.chars.get(self.position).copied()?;
        self.position += 1;
        if character == '\n' {
            self.line += 1;
        }
        Some(character)
    }

    fn skip_trivia(&mut self) {
        loop {
            match self.peek() {
                Some(character) if character.is_whitespace() => {
                    self.bump();
                }
                Some('-') if self.chars.get(self.position + 1) == Some(&'-') => {
                    while let Some(character) = self.bump() {
                        if character == '\n' {
                            break;
                        }
                    }
                }
                Some('/') if self.chars.get(self.position + 1) == Some(&'*') => {
                    self.bump();
                    self.bump();
                    while let Some(character) = self.bump() {
                        if character == '*' && self.chars.get(self.position) == Some(&'/') {
                            self.bump();
                            break;
                        }
                    }
                }
                _ => return,
            }
        }
    }

    fn at_end(&mut self) -> bool {
        self.skip_trivia();
        self.peek().is_none()
    }

    fn word(&mut self) -> Option<String> {
        self.skip_trivia();
        match self.peek()? {
            quote @ ('"' | '`') => {
                self.bump();
                let mut value = String::new();
                while let Some(character) = self.bump() {
                    if character == quote {
                        return Some(value);
                    }
                    value.push(character);
                }
                None
            }
            '[' => {
                self.bump();
                let mut value = String::new();
                while let Some(character) = self.bump() {
                    if character == ']' {
                        return Some(value);
                    }
                    value.push(character);
                }
                None
            }
            character if character.is_alphanumeric() || character == '_' || character == '$' => {
                let mut value = String::new();
                while let Some(character) = self.peek() {
                    if character.is_alphanumeric() || character == '_' || character == '$' {
                        value.push(character);
                        self.bump();
                    } else {
                        break;
                    }
                }
                Some(value)
            }
            _ => None,
        }
    }

    fn expect_character(&mut self, expected: char) -> Result<(), D1ImportError> {
        self.skip_trivia();
        match self.peek() {
            Some(character) if character == expected => {
                self.bump();
                Ok(())
            }
            Some(character) => Err(D1ImportError::Expected {
                line: self.line,
                expected: match expected {
                    '(' => "(",
                    ')' => ")",
                    ',' => ",",
                    ';' => ";",
                    _ => "character",
                },
                found: character.to_string(),
            }),
            None => Err(D1ImportError::Unterminated {
                line: self.line,
                construct: "statement",
            }),
        }
    }

    fn string_literal(&mut self) -> Result<String, D1ImportError> {
        self.bump();
        let mut value = String::new();
        loop {
            match self.bump() {
                None => {
                    return Err(D1ImportError::Unterminated {
                        line: self.line,
                        construct: "string literal",
                    });
                }
                Some('\'') => {
                    if self.peek() == Some('\'') {
                        self.bump();
                        value.push('\'');
                    } else {
                        return Ok(value);
                    }
                }
                Some(character) => value.push(character),
            }
        }
    }

    /// Bounded evaluator for Wrangler's text-literal encoding:
    /// `replace(<text>, '<needle>', char(<code>))`, optionally nested.
    ///
    /// Wrangler emits newlines/CRs inside string literals as the two-character
    /// sequences `\\n` / `\\r` wrapped in this expression, e.g.
    /// `replace('a\\nb', '\\n', char(10))`. Evaluating only this one fixed shape
    /// (text or nested replace, a literal needle, and `char(<scalar>)`) preserves
    /// CRLF, quotes and Unicode exactly without executing arbitrary dump SQL.
    /// Any other shape is an ordinary unsupported-literal refusal.
    fn replace_expression(&mut self, line: usize) -> Result<D1Value, D1ImportError> {
        self.expect_character('(')?;
        let D1Value::Text(text) = self.value()? else {
            return Err(D1ImportError::UnsupportedLiteral {
                line,
                literal: "replace over non-text".to_owned(),
            });
        };
        self.expect_character(',')?;
        self.skip_trivia();
        if self.peek() != Some('\'') {
            return Err(D1ImportError::Expected {
                line: self.line,
                expected: "replace needle string literal",
                found: self.peek().map(String::from).unwrap_or_default(),
            });
        }
        let needle = self.string_literal()?;
        self.expect_character(',')?;
        let function = self.word().ok_or_else(|| D1ImportError::Expected {
            line: self.line,
            expected: "char",
            found: "end of input".to_owned(),
        })?;
        if !function.eq_ignore_ascii_case("char") {
            return Err(D1ImportError::Expected {
                line: self.line,
                expected: "char",
                found: function,
            });
        }
        self.expect_character('(')?;
        self.skip_trivia();
        let mut digits = String::new();
        while matches!(self.peek(), Some(character) if character.is_ascii_digit()) {
            digits.push(self.bump().expect("digit just peeked"));
        }
        let code: u32 = digits.parse().map_err(|_| D1ImportError::BadNumber {
            line,
            literal: digits.clone(),
        })?;
        self.expect_character(')')?;
        self.expect_character(')')?;
        let Some(replacement) = char::from_u32(code) else {
            return Err(D1ImportError::UnsupportedLiteral {
                line,
                literal: format!("char({code}) is not a Unicode scalar"),
            });
        };
        if needle.is_empty() {
            return Ok(D1Value::Text(text));
        }
        Ok(D1Value::Text(
            text.replace(&needle, &replacement.to_string()),
        ))
    }

    fn value(&mut self) -> Result<D1Value, D1ImportError> {
        self.skip_trivia();
        let line = self.line;
        match self.peek() {
            Some('\'') => Ok(D1Value::Text(self.string_literal()?)),
            Some(character)
                if character.is_ascii_digit() || character == '-' || character == '+' =>
            {
                let mut literal = String::new();
                while let Some(character) = self.peek() {
                    if character.is_ascii_digit()
                        || matches!(character, '-' | '+' | '.' | 'e' | 'E')
                    {
                        literal.push(character);
                        self.bump();
                    } else {
                        break;
                    }
                }
                if let Ok(integer) = literal.parse::<i64>() {
                    return Ok(D1Value::Integer(integer));
                }
                literal
                    .parse::<f64>()
                    .map(D1Value::Real)
                    .map_err(|_| D1ImportError::BadNumber { line, literal })
            }
            Some('X') | Some('x') if self.chars.get(self.position + 1) == Some(&'\'') => {
                Err(D1ImportError::Blob { line })
            }
            _ => {
                let word = self
                    .word()
                    .ok_or_else(|| D1ImportError::UnsupportedLiteral {
                        line,
                        literal: self.peek().map(String::from).unwrap_or_default(),
                    })?;
                match word.to_ascii_uppercase().as_str() {
                    "NULL" => Ok(D1Value::Null),
                    "TRUE" => Ok(D1Value::Integer(1)),
                    "FALSE" => Ok(D1Value::Integer(0)),
                    "REPLACE" => self.replace_expression(line),
                    _ => Err(D1ImportError::UnsupportedLiteral {
                        line,
                        literal: word,
                    }),
                }
            }
        }
    }

    /// Consume the rest of a statement we deliberately do not model.
    ///
    /// For `CREATE TRIGGER` the body is `BEGIN \u{2026}; END;`: an inner `;` must not
    /// terminate consumption, or the trailing `END;` is misread as a new
    /// statement. String literals are skipped whole so a `;` or the words
    /// BEGIN/END inside a literal cannot affect the depth. Termination is the
    /// `;` at depth zero (for a trigger, the `;` after its closing `END`).
    fn consume_statement(&mut self, in_trigger_body: bool) {
        let mut depth: i32 = 0;
        let mut word = String::new();
        let mut in_string = false;
        let mut in_line_comment = false;
        let mut in_block_comment = false;
        while let Some(character) = self.bump() {
            // Comments are skipped whole: an apostrophe or ';' inside a comment
            // is prose, not a string opener or a statement terminator (a real
            // DDL comment once swallowed every following access_* INSERT).
            if in_line_comment {
                if character == '\n' {
                    in_line_comment = false;
                }
                continue;
            }
            if in_block_comment {
                if character == '*' && self.peek() == Some('/') {
                    self.bump();
                    in_block_comment = false;
                }
                continue;
            }
            if !in_string && character == '-' && self.peek() == Some('-') {
                self.bump();
                word.clear();
                in_line_comment = true;
                continue;
            }
            if !in_string && character == '/' && self.peek() == Some('*') {
                self.bump();
                word.clear();
                in_block_comment = true;
                continue;
            }
            if in_string {
                if character == '\'' {
                    if self.peek() == Some('\'') {
                        self.bump();
                    } else {
                        in_string = false;
                    }
                }
                continue;
            }
            match character {
                '\'' => {
                    word.clear();
                    in_string = true;
                }
                c if c.is_ascii_alphabetic() || c == '_' => word.push(c),
                ';' => {
                    if in_trigger_body && word.eq_ignore_ascii_case("END") {
                        depth -= 1;
                    }
                    word.clear();
                    if !in_trigger_body || depth <= 0 {
                        return;
                    }
                }
                _ => {
                    if in_trigger_body && !word.is_empty() {
                        if word.eq_ignore_ascii_case("BEGIN") {
                            depth += 1;
                        } else if word.eq_ignore_ascii_case("END") {
                            depth -= 1;
                        }
                    }
                    word.clear();
                }
            }
        }
    }
}

/// Parse a D1 export into per-table rows.
pub fn parse_d1_export(sql: &str) -> Result<D1Export, D1ImportError> {
    let mut cursor = Cursor::new(sql);
    let mut export = D1Export::default();

    while !cursor.at_end() {
        let line = cursor.line;
        let keyword = cursor
            .word()
            .ok_or_else(|| D1ImportError::UnsupportedStatement {
                line,
                keyword: cursor.peek().map(String::from).unwrap_or_default(),
            })?;

        match keyword.to_ascii_uppercase().as_str() {
            "PRAGMA" | "BEGIN" | "COMMIT" | "ALTER" | "INDEX" | "DROP" => {
                cursor.consume_statement(false);
                export.ignored_statements += 1;
            }
            "CREATE" => {
                let second = cursor.word();
                let is_trigger = second
                    .as_deref()
                    .is_some_and(|word| word.eq_ignore_ascii_case("TRIGGER"));
                cursor.consume_statement(is_trigger);
                export.ignored_statements += 1;
            }
            "INSERT" => parse_insert(&mut cursor, &mut export)?,
            _ => {
                return Err(D1ImportError::UnsupportedStatement { line, keyword });
            }
        }
    }

    Ok(export)
}

fn parse_insert(cursor: &mut Cursor, export: &mut D1Export) -> Result<(), D1ImportError> {
    let line = cursor.line;
    let keyword = cursor.word().ok_or_else(|| D1ImportError::Expected {
        line,
        expected: "INTO",
        found: "end of input".to_owned(),
    })?;
    if !keyword.eq_ignore_ascii_case("INTO") {
        return Err(D1ImportError::Expected {
            line,
            expected: "INTO",
            found: keyword,
        });
    }

    let table = cursor.word().ok_or_else(|| D1ImportError::Expected {
        line,
        expected: "table name",
        found: "end of input".to_owned(),
    })?;

    cursor.skip_trivia();
    if cursor.peek() != Some('(') {
        return Err(D1ImportError::InsertWithoutColumns { line });
    }
    cursor.bump();

    let mut columns = Vec::new();
    loop {
        cursor.skip_trivia();
        if cursor.peek() == Some(')') {
            cursor.bump();
            break;
        }
        let column = cursor.word().ok_or_else(|| D1ImportError::Expected {
            line: cursor.line,
            expected: "column name",
            found: "end of input".to_owned(),
        })?;
        if columns.iter().any(|existing| existing == &column) {
            // A repeated column in one INSERT is ambiguous: SQLite rejects it, and a
            // last-wins reading would silently drop whichever value we happened to
            // overwrite. Refuse rather than choose.
            return Err(D1ImportError::DuplicateColumn {
                line: cursor.line,
                table: table.clone(),
                column,
            });
        }
        columns.push(column);
        cursor.skip_trivia();
        match cursor.peek() {
            Some(',') => {
                cursor.bump();
            }
            Some(')') => {
                cursor.bump();
                break;
            }
            Some(character) => {
                return Err(D1ImportError::Expected {
                    line: cursor.line,
                    expected: ")",
                    found: character.to_string(),
                });
            }
            None => {
                return Err(D1ImportError::Unterminated {
                    line: cursor.line,
                    construct: "column list",
                });
            }
        }
    }

    let values_keyword = cursor.word().ok_or_else(|| D1ImportError::Expected {
        line: cursor.line,
        expected: "VALUES",
        found: "end of input".to_owned(),
    })?;
    if !values_keyword.eq_ignore_ascii_case("VALUES") {
        return Err(D1ImportError::Expected {
            line: cursor.line,
            expected: "VALUES",
            found: values_keyword,
        });
    }

    let rows = export.tables.entry(table.clone()).or_default();
    loop {
        cursor.expect_character('(')?;
        let row_line = cursor.line;
        let mut values = BTreeMap::new();
        let mut position = 0usize;
        loop {
            cursor.skip_trivia();
            if cursor.peek() == Some(')') {
                cursor.bump();
                break;
            }
            let value = cursor.value()?;
            let column = columns
                .get(position)
                .ok_or_else(|| D1ImportError::RowWidthMismatch {
                    line: row_line,
                    table: table.clone(),
                    found: position + 1,
                    columns: columns.len(),
                })?;
            values.insert(column.clone(), value);
            position += 1;
            cursor.skip_trivia();
            match cursor.peek() {
                Some(',') => {
                    cursor.bump();
                }
                Some(')') => {
                    cursor.bump();
                    break;
                }
                Some(character) => {
                    return Err(D1ImportError::Expected {
                        line: cursor.line,
                        expected: ")",
                        found: character.to_string(),
                    });
                }
                None => {
                    return Err(D1ImportError::Unterminated {
                        line: cursor.line,
                        construct: "VALUES row",
                    });
                }
            }
        }
        if position != columns.len() {
            return Err(D1ImportError::RowWidthMismatch {
                line: row_line,
                table: table.clone(),
                found: position,
                columns: columns.len(),
            });
        }
        rows.push(D1Row {
            line: row_line,
            values,
        });

        cursor.skip_trivia();
        match cursor.peek() {
            Some(',') => {
                cursor.bump();
            }
            Some(';') => {
                cursor.bump();
                break;
            }
            Some(character) => {
                return Err(D1ImportError::Expected {
                    line: cursor.line,
                    expected: ";",
                    found: character.to_string(),
                });
            }
            None => {
                return Err(D1ImportError::Unterminated {
                    line: cursor.line,
                    construct: "INSERT statement (missing ';')",
                });
            }
        }
    }

    Ok(())
}
