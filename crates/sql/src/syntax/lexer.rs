//! SQL text as tokens, as PostgreSQL reads them.
//!
//! Unquoted names fold to lower case (the parser recovers their written spelling from the text
//! where the catalog needs it); quoted names, strings and parameters keep their text. A
//! character SQL gives no meaning becomes [`Kind::Other`], so that the GQL text inside a
//! `GRAPH_TABLE ( … )` can be skipped over by counting parentheses; the parser refuses it
//! anywhere else.

use std::iter::{self, Peekable};
use std::str::CharIndices;

use leaph_gql::json::JsonFunction;

use super::ast::{LetterCase, Negation};

use crate::error::{Location, SqlError};

/// One token and where it is.
#[derive(Clone, Debug)]
pub(crate) struct Token {
    /// What the token is.
    pub(crate) kind: Kind,
    /// Where it begins.
    pub(crate) at: Location,
    /// The byte offset at which it begins.
    pub(crate) start: usize,
    /// The byte offset at which it ends.
    pub(crate) end: usize,
}

/// What a token is.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Kind {
    /// An unquoted name or keyword, folded to lower case.
    Word(String),
    /// A `"quoted"` name, as written between the quotes.
    Quoted(String),
    /// A string literal, its escapes resolved.
    Text(String),
    /// A number, as written.
    Number(String),
    /// A parameter `$name` or `$1`, without the `$`.
    Parameter(String),
    /// A punctuation mark or operator SQL lowers.
    Symbol(Symbol),
    /// Any other character.
    Other(char),
    /// The end of the text.
    End,
}

/// A punctuation mark or operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Symbol {
    /// `(`
    Open,
    /// `)`
    Close,
    /// `,`
    Comma,
    /// `.`
    Dot,
    /// `..`, which only a loop of PL/pgSQL has between two numbers.
    DotDot,
    /// `;`
    Semicolon,
    /// `*`
    Star,
    /// `+`
    Plus,
    /// `-`
    Minus,
    /// `/`
    Slash,
    /// `%`
    Percent,
    /// `=`
    Eq,
    /// `<>` or `!=`
    NotEq,
    /// `<`
    Lt,
    /// `<=`
    LtEq,
    /// `>`
    Gt,
    /// `>=`
    GtEq,
    /// `||`
    Concat,
    /// `::`
    Cast,
    /// One of the [`JSON`] operators
    Json(JsonFunction),
    /// `~`, `~*`, `!~` or `!~*`
    Matches(LetterCase, Negation),
    /// One of the [`INFIX`] operators, by the name of the function that it is
    Infix(&'static str),
    /// One of the [`PREFIX`] operators, by the name of the function that it is
    Prefix(&'static str),
    /// `^`
    Power,
    /// `:`
    Colon,
    /// `=>`
    Arrow,
    /// `[`
    OpenArray,
    /// `]`
    CloseArray,
}

/// The operators of JSON documents and the functions that they are, none after one that it begins
/// with.
const JSON: &[(&str, JsonFunction)] = &[
    ("->>", JsonFunction::GetText),
    ("->", JsonFunction::Get),
    ("#>>", JsonFunction::ExtractText),
    ("#>", JsonFunction::Extract),
    ("#-", JsonFunction::DeletePath),
    ("@>", JsonFunction::Contains),
    ("@?", JsonFunction::PathFinds),
    ("@@", JsonFunction::PathSays),
    ("<@", JsonFunction::Contained),
    ("?|", JsonFunction::ExistsAny),
    ("?&", JsonFunction::ExistsAll),
    ("?", JsonFunction::Exists),
];

/// The operators of arrays, of the bits of integers, of addresses and of vectors, and the functions that they are, none after
/// one that it begins with.
const INFIX: &[(&str, &str)] = &[
    ("&&", "arrayoverlap"),
    ("&", "int8and"),
    ("|", "int8or"),
    ("#", "int8xor"),
    ("<->", "tsquery_phrase"),
    ("<=>", "cosine_distance"),
    ("<#>", "vector_negative_inner_product"),
    ("<+>", "l1_distance"),
    ("<<=", "network_subeq"),
    ("<<", "int8shl"),
    (">>=", "network_supeq"),
    (">>", "int8shr"),
    ("^@", "starts_with"),
];

/// The operators before a number and the functions that they are.
const PREFIX: &[(&str, &str)] = &[
    ("|/", "sqrt"),
    ("||/", "cbrt"),
    ("@", "abs"),
    ("!!", "tsquery_not"),
];

/// How the operator that `function` is is written.
pub(crate) fn operator(function: JsonFunction) -> &'static str {
    spelling(JSON, &function)
}

/// How the operator that the function called `name` is is written.
pub(crate) fn called(name: &str) -> &'static str {
    match spelling(INFIX, &name) {
        "" => spelling(PREFIX, &name),
        spelt => spelt,
    }
}

/// How the operator that stands for `sought` in `all` is written.
fn spelling<T: PartialEq<S>, S>(all: &[(&'static str, T)], sought: &S) -> &'static str {
    let found = all.iter().find(|(_, known)| known == sought);
    found.map_or("", |(spelt, _)| spelt)
}

/// The radix of a number that begins with a zero and `letter`.
const fn radix(letter: char) -> Option<u32> {
    match letter {
        'x' | 'X' => Some(16),
        'o' | 'O' => Some(8),
        'b' | 'B' => Some(2),
        _ => None,
    }
}

/// The tokens of `sql`, ending with [`Kind::End`] or with why the text has no more, each read when
/// it is asked for: all of them take more than a hundred times as much memory as a text of short
/// ones.
pub(crate) fn tokens(sql: &str) -> impl Iterator<Item = Result<Token, SqlError>> {
    let mut lexer = Some(Lexer {
        chars: sql.char_indices().peekable(),
        at: Location::START,
        len: sql.len(),
    });
    iter::from_fn(move || {
        let token = lexer.as_mut()?.token();
        if !matches!(&token, Ok(token) if token.kind != Kind::End) {
            lexer = None;
        }
        Some(token)
    })
}

/// The state of reading one text.
struct Lexer<'s> {
    /// The characters not read yet.
    chars: Peekable<CharIndices<'s>>,
    /// The location of the next character.
    at: Location,
    /// The length of the text in bytes.
    len: usize,
}

impl Lexer<'_> {
    /// The next character, if any, moving past it.
    fn bump(&mut self) -> Option<char> {
        let (_, c) = self.chars.next()?;
        self.at = self.at.after(c);
        Some(c)
    }

    /// The next character, without moving past it.
    fn peek(&mut self) -> Option<char> {
        self.chars.peek().map(|&(_, c)| c)
    }

    /// The character after the next one.
    fn peek_second(&self) -> Option<char> {
        let mut ahead = self.chars.clone();
        ahead.next();
        ahead.next().map(|(_, c)| c)
    }

    /// Moves past the next character if it is `c`.
    fn eat(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        if found {
            self.bump();
        }
        found
    }

    /// The byte offset of the next character.
    fn offset(&mut self) -> usize {
        let len = self.len;
        self.chars.peek().map_or(len, |&(offset, _)| offset)
    }

    /// A syntax error at `at`.
    fn error(at: Location, expected: &'static str, found: &str) -> SqlError {
        SqlError::Syntax {
            at,
            expected,
            found: found.to_owned(),
        }
    }

    /// Skips whitespace and comments.
    fn skip(&mut self) -> Result<(), SqlError> {
        loop {
            match self.peek() {
                Some(c) if c.is_whitespace() => {
                    self.bump();
                }
                Some('-') if self.peek_second() == Some('-') => {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.bump();
                    }
                }
                Some('/') if self.peek_second() == Some('*') => self.block_comment()?,
                _ => return Ok(()),
            }
        }
    }

    /// Skips a `/* … */` comment, which nests as in PostgreSQL.
    fn block_comment(&mut self) -> Result<(), SqlError> {
        let at = self.at;
        self.bump();
        self.bump();
        let mut depth = 1_usize;
        while depth > 0 {
            match self.bump() {
                None => return Err(Self::error(at, "the end of the comment", "the end")),
                Some('*') if self.eat('/') => depth = depth.saturating_sub(1),
                Some('/') if self.eat('*') => depth = depth.saturating_add(1),
                Some(_) => {}
            }
        }
        Ok(())
    }

    /// The next token.
    fn token(&mut self) -> Result<Token, SqlError> {
        self.skip()?;
        let at = self.at;
        let start = self.offset();
        let Some(c) = self.bump() else {
            return Ok(Token {
                kind: Kind::End,
                at,
                start,
                end: start,
            });
        };
        let kind = match c {
            '\'' => Kind::Text(self.string(at, Escapes::Standard)?),
            'e' | 'E' if self.peek() == Some('\'') => {
                self.bump();
                Kind::Text(self.string(at, Escapes::Backslash)?)
            }
            'u' | 'U' if self.peek() == Some('&') && self.peek_second() == Some('\'') => {
                self.bump();
                self.bump();
                let text = self.string(at, Escapes::Standard)?;
                let letters = leaph_gql::spelling::unescape(&text);
                let letters = letters.ok_or_else(|| Self::error(at, "the code of a letter", &text));
                Kind::Text(letters?)
            }
            '"' => Kind::Quoted(self.quoted(at)?),
            '$' => match self.tag() {
                Some(tag) => Kind::Text(self.between(at, &tag)?),
                None => Kind::Parameter(self.parameter(at)?),
            },
            '0'..='9' => Kind::Number(self.number(at, c)?),
            '.' if self.peek().is_some_and(|c| c.is_ascii_digit()) => {
                Kind::Number(self.number(at, c)?)
            }
            c if c.is_alphabetic() || c == '_' => Kind::Word(self.word(c)),
            c => self.symbol(c),
        };
        Ok(Token {
            kind,
            at,
            start,
            end: self.offset(),
        })
    }

    /// The rest of a name beginning with `first`, folded to lower case.
    fn word(&mut self, first: char) -> String {
        let mut word = String::from(first.to_ascii_lowercase());
        while let Some(c) = self
            .peek()
            .filter(|&c| c.is_alphanumeric() || c == '_' || c == '$')
        {
            self.bump();
            word.push(c.to_ascii_lowercase());
        }
        word
    }

    /// The rest of a number beginning with `first` at `at`, in decimal digits. As in PostgreSQL,
    /// what follows it at once is no name.
    fn number(&mut self, at: Location, first: char) -> Result<String, SqlError> {
        let radix = Some(first)
            .filter(|&c| c == '0')
            .and_then(|_| self.peek())
            .and_then(radix);
        let text = match radix {
            Some(radix) => self.whole(at, radix)?,
            None => self.decimal(first),
        };
        let after = self.peek().filter(|&c| c.is_alphanumeric() || c == '_');
        let Some(c) = after else {
            return Ok(text);
        };
        self.bump();
        let found = text + &self.word(c);
        Err(Self::error(at, "the end of the number", &found))
    }

    /// The rest of a number in decimal digits beginning with `first`.
    fn decimal(&mut self, first: char) -> String {
        let mut text = String::from(first);
        if first == '.' {
            self.digits(&mut text, 10);
        } else {
            self.more_digits(&mut text, 10);
            // Two are no part of a number.
            if self.peek_second() != Some('.') && self.eat('.') {
                text.push('.');
                self.digits(&mut text, 10);
            }
        }
        if let Some(e) = self.peek().filter(|&c| c == 'e' || c == 'E') {
            let second = self.peek_second();
            let signed = matches!(second, Some('+' | '-'));
            let exponent = if signed {
                let mut ahead = self.chars.clone();
                ahead.nth(2).is_some_and(|(_, c)| c.is_ascii_digit())
            } else {
                second.is_some_and(|c| c.is_ascii_digit())
            };
            if exponent {
                self.bump();
                text.push(e);
                if let Some(sign) = second.filter(|_| signed) {
                    self.bump();
                    text.push(sign);
                }
                self.digits(&mut text, 10);
            }
        }
        text
    }

    /// The rest of a whole number in digits of `radix`, at `at`, of which the zero has been read.
    fn whole(&mut self, at: Location, radix: u32) -> Result<String, SqlError> {
        let mut spelt = String::from("0");
        spelt.extend(self.bump());
        let mut digits = String::new();
        self.more_digits(&mut digits, radix);
        spelt.push_str(&digits);
        if digits.is_empty() {
            return Err(Self::error(at, "a digit", &spelt));
        }
        let value = u128::from_str_radix(&digits, radix).map_err(|_| SqlError::Number(spelt))?;
        Ok(value.to_string())
    }

    /// Appends the digits of `radix` that come next to `text`, without the `_` between two of
    /// them.
    fn digits(&mut self, text: &mut String, radix: u32) {
        if let Some(c) = self.peek().filter(|c| c.is_digit(radix)) {
            self.bump();
            text.push(c);
            self.more_digits(text, radix);
        }
    }

    /// Appends the digits of `radix` that come after one to `text`, without the `_` before them.
    fn more_digits(&mut self, text: &mut String, radix: u32) {
        loop {
            if self.peek() == Some('_') && self.peek_second().is_some_and(|c| c.is_digit(radix)) {
                self.bump();
            }
            let Some(c) = self.peek().filter(|c| c.is_digit(radix)) else {
                return;
            };
            self.bump();
            text.push(c);
        }
    }

    /// The text of a string whose opening quote, at `at`, has been read.
    fn string(&mut self, at: Location, escapes: Escapes) -> Result<String, SqlError> {
        let mut text = String::new();
        loop {
            match self.bump() {
                None => return Err(Self::error(at, "the end of the string", "the end")),
                Some('\'') if self.eat('\'') => text.push('\''),
                Some('\'') => return Ok(text),
                Some('\\') if matches!(escapes, Escapes::Backslash) => {
                    let escaped = self
                        .bump()
                        .ok_or_else(|| Self::error(at, "the end of the string", "the end"))?;
                    text.push(match escaped {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        other => other,
                    });
                }
                Some(c) => text.push(c),
            }
        }
    }

    /// The text of a quoted name whose opening quote, at `at`, has been read.
    fn quoted(&mut self, at: Location) -> Result<String, SqlError> {
        let mut text = String::new();
        loop {
            match self.bump() {
                None => return Err(Self::error(at, "the end of the quoted name", "the end")),
                Some('"') if self.eat('"') => text.push('"'),
                Some('"') if text.is_empty() => {
                    return Err(Self::error(at, "a name between the quotes", "\"\""));
                }
                Some('"') => return Ok(text),
                Some(c) => text.push(c),
            }
        }
    }

    /// The rest of the `$…$` that a string begins with, whose first `$` has been read, if that is
    /// what comes next.
    fn tag(&mut self) -> Option<String> {
        let ahead = self.chars.clone().map(|(_, c)| c);
        let tag: String = ahead
            .take_while(|&c| c.is_alphanumeric() || c == '_')
            .collect();
        let end = self.chars.clone().nth(tag.chars().count());
        let is_tag =
            matches!(end, Some((_, '$'))) && !tag.starts_with(|c: char| c.is_ascii_digit());
        if !is_tag {
            return None;
        }
        for _ in 0..=tag.chars().count() {
            self.bump();
        }
        Some(tag)
    }

    /// The text of a string that ends with the `tag` that it began with, at `at`.
    fn between(&mut self, at: Location, tag: &str) -> Result<String, SqlError> {
        let end = format!("${tag}$");
        let mut text = String::new();
        while let Some(c) = self.bump() {
            text.push(c);
            if c == '$'
                && let Some(whole) = text.strip_suffix(&end)
            {
                return Ok(whole.to_owned());
            }
        }
        Err(Self::error(at, "the end of the string", "the end"))
    }

    /// The name of a parameter whose `$`, at `at`, has been read.
    fn parameter(&mut self, at: Location) -> Result<String, SqlError> {
        let mut name = String::new();
        while let Some(c) = self.peek().filter(|&c| c.is_alphanumeric() || c == '_') {
            self.bump();
            name.push(c);
        }
        if name.is_empty() {
            return Err(Self::error(at, "a parameter name after $", "$"));
        }
        Ok(name)
    }

    /// What the operator among `all` that begins with `c` stands for, moving past it.
    fn among<T: Copy>(&mut self, c: char, all: &[(&str, T)]) -> Option<T> {
        let (spelt, function) = all.iter().find(|(spelt, _)| {
            let ahead = self.chars.clone().map(|(_, c)| c);
            let mut ahead = iter::once(c).chain(ahead);
            spelt.chars().all(|c| ahead.next() == Some(c))
        })?;
        for _ in spelt.chars().skip(1) {
            self.bump();
        }
        Some(*function)
    }

    /// Whether the match whose `~` is read tells upper from lower case: not before a `*`.
    fn letter_case(&mut self) -> LetterCase {
        if self.eat('*') {
            LetterCase::Insensitive
        } else {
            LetterCase::Sensitive
        }
    }

    /// The symbol that begins with `c`.
    fn symbol(&mut self, c: char) -> Kind {
        if let Some(function) = self.among(c, JSON) {
            // `@@@` is what `@@` once was.
            let _is_old = function == JsonFunction::PathSays && self.eat('@');
            return Kind::Symbol(Symbol::Json(function));
        }
        if let Some(name) = self.among(c, PREFIX) {
            return Kind::Symbol(Symbol::Prefix(name));
        }
        let is_concat = c == '|' && self.peek() == Some('|');
        if !is_concat && let Some(name) = self.among(c, INFIX) {
            return Kind::Symbol(Symbol::Infix(name));
        }
        let symbol = match c {
            '(' => Symbol::Open,
            ')' => Symbol::Close,
            ',' => Symbol::Comma,
            '.' if self.eat('.') => Symbol::DotDot,
            '.' => Symbol::Dot,
            ';' => Symbol::Semicolon,
            '*' => Symbol::Star,
            '+' => Symbol::Plus,
            '-' => Symbol::Minus,
            '/' => Symbol::Slash,
            '%' => Symbol::Percent,
            '^' => Symbol::Power,
            '=' if self.eat('>') => Symbol::Arrow,
            '=' => Symbol::Eq,
            '<' if self.eat('>') => Symbol::NotEq,
            '<' if self.eat('=') => Symbol::LtEq,
            '<' => Symbol::Lt,
            '>' if self.eat('=') => Symbol::GtEq,
            '>' => Symbol::Gt,
            '!' if self.eat('=') => Symbol::NotEq,
            '!' if self.eat('~') => Symbol::Matches(self.letter_case(), Negation::Negated),
            '~' => Symbol::Matches(self.letter_case(), Negation::Plain),
            '|' if self.eat('|') => Symbol::Concat,
            '[' => Symbol::OpenArray,
            ']' => Symbol::CloseArray,
            ':' if self.eat(':') => Symbol::Cast,
            ':' => Symbol::Colon,
            other => return Kind::Other(other),
        };
        Kind::Symbol(symbol)
    }
}

/// How a string literal escapes characters.
#[derive(Clone, Copy)]
enum Escapes {
    /// Only `''`, as in standard SQL.
    Standard,
    /// `''` and backslash escapes, as in PostgreSQL's `E'…'`.
    Backslash,
}

#[cfg(test)]
mod tests {
    use super::{JSON, Kind, Symbol, Token, operator, tokens};
    use crate::error::SqlError;
    use leaph_gql::json::JsonFunction;

    fn read(sql: &str) -> Result<Vec<Token>, SqlError> {
        tokens(sql).collect()
    }

    fn kinds(sql: &str) -> Vec<Kind> {
        let read = read(sql).unwrap();
        read.into_iter().map(|token| token.kind).collect()
    }

    #[test]
    fn reads_names_strings_numbers_and_symbols() {
        assert_eq!(
            kinds(
                "SELECT \"Name\", 'it''s', E'a\\nb', 1.5e-3, .5, $id <> -- note\n x /* a /* b */ */"
            ),
            vec![
                Kind::Word("select".to_owned()),
                Kind::Quoted("Name".to_owned()),
                Kind::Symbol(Symbol::Comma),
                Kind::Text("it's".to_owned()),
                Kind::Symbol(Symbol::Comma),
                Kind::Text("a\nb".to_owned()),
                Kind::Symbol(Symbol::Comma),
                Kind::Number("1.5e-3".to_owned()),
                Kind::Symbol(Symbol::Comma),
                Kind::Number(".5".to_owned()),
                Kind::Symbol(Symbol::Comma),
                Kind::Parameter("id".to_owned()),
                Kind::Symbol(Symbol::NotEq),
                Kind::Word("x".to_owned()),
                Kind::End,
            ]
        );
    }

    #[test]
    fn numbers_are_read_as_postgresql_does() {
        for (spelt, read) in [
            ("1_000", "1000"),
            ("1_0_0.0_5e1_0", "100.05e10"),
            (".5_5", ".55"),
            ("1.", "1."),
            ("1.e3", "1.e3"),
            ("0x1F", "31"),
            ("0X_fF_f", "4095"),
            ("0o17", "15"),
            ("0b1_01", "5"),
            ("0b0", "0"),
        ] {
            assert_eq!(
                kinds(spelt),
                [Kind::Number(read.to_owned()), Kind::End],
                "{spelt}"
            );
        }
        for (junk, found) in [
            ("1abc", "1abc"),
            ("1_", "1_"),
            ("1__0", "1__0"),
            ("1.5abc", "1.5abc"),
            ("1e", "1e"),
            ("2.a", "2.a"),
            ("0x", "0x"),
            ("0xG", "0x"),
            ("0b102", "22"),
            ("0o8", "0o"),
        ] {
            let refused = read(junk).unwrap_err().to_string();
            assert!(
                refused.contains(&format!("at or near \"{found}\"")),
                "{refused}"
            );
        }
        assert!(read(&format!("0x{}", "f".repeat(33))).is_err());
        let two = |text: &str| Kind::Number(text.to_owned());
        assert_eq!(kinds("0x1F .5"), [two("31"), two(".5"), Kind::End]);
    }

    #[test]
    fn the_longest_operator_is_read() {
        let all: Vec<_> = JSON.iter().map(|(spelt, _)| *spelt).collect();
        for between in [" ", "a", "1", "'b'"] {
            let read = kinds(&all.join(between));
            let read = read.iter().filter_map(|kind| {
                let Kind::Symbol(Symbol::Json(function)) = kind else {
                    return None;
                };
                Some(operator(*function))
            });
            assert_eq!(read.collect::<Vec<_>>(), all, "{between}");
        }
        let get = Kind::Symbol(Symbol::Json(JsonFunction::Get));
        let (minus, one) = (Kind::Symbol(Symbol::Minus), Kind::Number("1".to_owned()));
        assert_eq!(
            kinds("->-1"),
            vec![get, minus.clone(), one.clone(), Kind::End]
        );
        let greater = Kind::Symbol(Symbol::Gt);
        assert_eq!(kinds(">-1"), vec![greater, minus, one, Kind::End]);
    }

    #[test]
    fn locations_count_characters() {
        let found = read("'é'\n  x").unwrap();
        let x = found.get(1).unwrap();
        assert_eq!((x.at.line(), x.at.column(), x.start), (2, 3, 7));
    }

    #[test]
    fn unterminated_text_is_an_error() {
        for sql in ["'open", "\"open", "/* open", "$"] {
            assert!(read(sql).is_err(), "{sql}");
            // Nothing comes after what is wrong.
            assert_eq!(tokens(sql).count(), 1, "{sql}");
        }
    }
}
