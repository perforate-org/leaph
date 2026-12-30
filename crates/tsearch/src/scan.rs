//! Reading the text of a vector or of a query: words, bare or in quotes.

use std::fmt;

use crate::query::TooDeep;
use crate::vector::TooLong;

/// A text says no vector or no query.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Malformed {
    /// It is not written as a vector is.
    #[error("syntax error in tsvector: \"{0}\"")]
    Vector(String),
    /// It is not written as a query is.
    #[error("syntax error in tsquery: \"{0}\"")]
    Query(String),
    /// It ends in a `\`.
    #[error("there is no escaped character: \"{0}\"")]
    Escape(String),
    /// A word of it stood at 0.
    #[error("wrong position info in tsvector: \"{0}\"")]
    Place(String),
    /// An operator of it has nothing to work on.
    #[error("no operand in tsquery: \"{0}\"")]
    NoOperand(String),
    /// Two words are to be too far apart.
    #[error(
        "distance in phrase operator must be an integer value between zero and 16384 inclusive"
    )]
    Distance,
    /// There is too much of it.
    #[error(transparent)]
    TooLong(#[from] TooLong),
    /// It has too many operators in one another.
    #[error(transparent)]
    TooDeep(#[from] TooDeep),
}

/// Whose words a [`Scanner`] reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Style {
    /// Those of a vector, which a space ends.
    Vector,
    /// Those of a query, which an operator ends too.
    Query,
    /// Those that a person types, where neither `'` nor `\` means anything.
    Web,
}

/// A text, read from the front.
#[derive(Clone, Debug)]
pub(crate) struct Scanner<'a> {
    whole: &'a str,
    rest: &'a str,
    style: Style,
}

/// Whether `letter` is between words: not, as the C library has it, if no line may end there.
pub(crate) const fn is_space(letter: char) -> bool {
    letter.is_whitespace() && !matches!(letter, '\u{85}' | '\u{a0}' | '\u{2007}' | '\u{202f}')
}

/// Whether `letter` begins an operator of a query.
pub(crate) const fn is_operator(letter: char) -> bool {
    matches!(letter, '!' | '&' | '|' | '(' | ')' | '<')
}

impl<'a> Scanner<'a> {
    pub(crate) const fn new(text: &'a str, style: Style) -> Self {
        Self {
            whole: text,
            rest: text,
            style,
        }
    }

    pub(crate) fn peek(&self) -> Option<char> {
        self.rest.chars().next()
    }

    /// Pass the next letter, which is returned.
    pub(crate) fn skip(&mut self) -> Option<char> {
        let mut letters = self.rest.chars();
        let next = letters.next();
        self.rest = letters.as_str();
        next
    }

    pub(crate) fn skip_spaces(&mut self) {
        self.rest = self.rest.trim_start();
    }

    /// Pass `letter`, if it is next.
    pub(crate) fn take(&mut self, letter: char) -> bool {
        let rest = self.rest.strip_prefix(letter);
        self.rest = rest.unwrap_or(self.rest);
        rest.is_some()
    }

    /// What is before the next `end`, which it passes.
    #[cfg(feature = "languages")]
    pub(crate) fn until(&mut self, end: char) -> &'a str {
        let (before, rest) = self.rest.split_once(end).unwrap_or((self.rest, ""));
        self.rest = rest;
        before
    }

    /// Pass the word "or", if it is next and something follows that it may join.
    #[cfg(feature = "languages")]
    pub(crate) fn take_or(&mut self) -> bool {
        let Some((word, rest)) = self.rest.split_at_checked(2) else {
            return false;
        };
        let mut letters = rest.chars();
        let is_or = word.eq_ignore_ascii_case("or")
            && letters
                .next()
                .is_some_and(|next| !matches!(next, '-' | '_') && !next.is_alphanumeric())
            && letters.any(|next| !is_space(next));
        if is_or {
            self.rest = rest;
        }
        is_or
    }

    /// The digits that are next, as a number: of one too large, some large one.
    pub(crate) fn number(&mut self) -> Option<u32> {
        let after = self
            .rest
            .trim_start_matches(|next: char| next.is_ascii_digit());
        let digits = self.rest.strip_suffix(after)?;
        self.rest = after;
        (!digits.is_empty()).then(|| digits.parse().unwrap_or(u32::MAX))
    }

    /// That it is not written as it should be.
    pub(crate) fn wrong(&self) -> Malformed {
        let text = self.whole.to_owned();
        match self.style {
            Style::Vector => Malformed::Vector(text),
            Style::Query | Style::Web => Malformed::Query(text),
        }
    }

    pub(crate) fn misplaced(&self) -> Malformed {
        Malformed::Place(self.whole.to_owned())
    }

    pub(crate) fn no_operand(&self) -> Malformed {
        Malformed::NoOperand(self.whole.to_owned())
    }

    /// Whether `next` ends a word that is in no quotes.
    fn ends(&self, next: char) -> bool {
        is_space(next)
            || next == ':'
            || match self.style {
                Style::Vector => false,
                Style::Query => is_operator(next),
                Style::Web => is_operator(next) || next == '"',
            }
    }

    /// The letter after a `\`.
    fn escaped(&mut self) -> Result<char, Malformed> {
        self.skip()
            .ok_or_else(|| Malformed::Escape(self.whole.to_owned()))
    }

    /// The next word, or none at the end.
    pub(crate) fn word(&mut self) -> Result<Option<Box<str>>, Malformed> {
        self.skip_spaces();
        let Some(first) = self.peek() else {
            return Ok(None);
        };
        let is_plain = self.style == Style::Web;
        if first == '\'' && !is_plain {
            self.skip();
            return self.quoted().map(Some);
        }
        // A `:` may begin a word, though it ends one.
        if first != ':' && self.ends(first) {
            return Err(self.wrong());
        }
        let mut word = String::new();
        while let Some(next) = self.peek() {
            if !word.is_empty() && self.ends(next) {
                break;
            }
            self.skip();
            let letter = if next == '\\' && !is_plain {
                self.escaped()?
            } else {
                next
            };
            word.push(letter);
        }
        Ok(Some(word.into()))
    }

    /// The word whose opening `'` is passed.
    fn quoted(&mut self) -> Result<Box<str>, Malformed> {
        let mut word = String::new();
        while let Some(next) = self.skip() {
            let letter = match next {
                '\\' => self.escaped()?,
                '\'' if !self.take('\'') => {
                    return if word.is_empty() {
                        Err(self.wrong())
                    } else {
                        Ok(word.into())
                    };
                }
                _ => next,
            };
            word.push(letter);
        }
        Err(self.wrong())
    }
}

/// Write `word` so that a [`Scanner`] reads it.
pub(crate) fn quoted(f: &mut fmt::Formatter<'_>, word: &str) -> fmt::Result {
    f.write_str("'")?;
    for letter in word.chars() {
        if matches!(letter, '\'' | '\\') {
            write!(f, "{letter}")?;
        }
        write!(f, "{letter}")?;
    }
    f.write_str("'")
}
