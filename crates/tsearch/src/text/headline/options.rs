//! The options of a [`Headline`], such as `StartSel=*, StopSel=*, MaxWords=10`.

use std::num::IntErrorKind;

use super::{Headline, Parts, Tags};

/// What is wrong with the options of a headline.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BadOption {
    /// They are not a list of names and values.
    #[error("invalid parameter list format: \"{0}\"")]
    Malformed(String),
    /// There is no option of this name.
    #[error("unrecognized headline parameter: \"{0}\"")]
    Unknown(String),
    /// This is to be a number, and is not.
    #[error("invalid input syntax for type integer: \"{0}\"")]
    NoNumber(String),
    /// This is to be a number that is not so large.
    #[error("value \"{0}\" is out of range for type integer")]
    TooLarge(String),
    /// Its value cannot be so.
    #[error("{0}")]
    Wrong(&'static str),
}

impl Default for Headline {
    fn default() -> Self {
        Self {
            most: 35,
            least: 15,
            short: 3,
            parts: Parts::One,
            tags: Tags::Space,
            marks: ("<b>".to_owned(), "</b>".to_owned()),
            between: " ... ".to_owned(),
        }
    }
}

/// The names and values of a list, such as `a=1, b='x y'`.
fn read(text: &str) -> Option<Vec<(String, String)>> {
    let is_space = |letter: char| letter.is_ascii_whitespace();
    let mut all = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches(|letter| is_space(letter) || letter == ',');
        if rest.is_empty() {
            return Some(all);
        }
        let name;
        if let Some(inside) = rest.strip_prefix('"') {
            (name, rest) = quoted(inside, '"')?;
        } else {
            let (before, after) = upto(rest, |letter| is_space(letter) || letter == '=')?;
            (name, rest) = (before.to_owned(), after);
        }
        rest = rest.trim_start_matches(is_space).strip_prefix('=')?;
        rest = rest.trim_start_matches(is_space);
        let value;
        if let Some(inside) = rest.strip_prefix('\'').or_else(|| rest.strip_prefix("E'")) {
            (value, rest) = quoted(inside, '\'')?;
        } else if let Some(inside) = rest.strip_prefix('"') {
            (value, rest) = quoted(inside, '"')?;
        } else {
            let (before, after) = upto(rest, |letter| is_space(letter) || letter == ',')?;
            (value, rest) = (before.to_owned(), after);
        }
        all.push((name, value));
    }
}

/// At least one letter of `text` and what `is_end` does not end, and what is after it.
fn upto(text: &str, is_end: impl Fn(char) -> bool) -> Option<(&str, &str)> {
    let first = text.chars().next()?.len_utf8();
    let end = text.get(first..)?.find(is_end);
    text.split_at_checked(end.map_or(text.len(), |end| first + end))
}

/// What is up to `quote`, where two of them are one, and what is after it.
fn quoted(text: &str, quote: char) -> Option<(String, &str)> {
    let mut inside = String::new();
    let mut letters = text.chars();
    loop {
        let letter = letters.next()?;
        let rest = letters.as_str();
        let is_twice = rest.starts_with(letter);
        if letter == quote && !is_twice {
            return Some((inside, rest));
        }
        if is_twice && (letter == quote || letter == '\\' && quote == '\'') {
            letters.next();
        }
        inside.push(letter);
    }
}

fn number(value: &str) -> Result<i32, BadOption> {
    let number = value.trim_ascii().parse::<i32>();
    number.map_err(|error| {
        let is_number = matches!(
            error.kind(),
            IntErrorKind::PosOverflow | IntErrorKind::NegOverflow
        );
        if is_number {
            BadOption::TooLarge(value.to_owned())
        } else {
            BadOption::NoNumber(value.to_owned())
        }
    })
}

impl Headline {
    /// The usual one but for `options`, such as `StartSel=*, StopSel=*, MaxWords=10`.
    ///
    /// # Errors
    ///
    /// There is no such option, or it cannot be so.
    pub fn new(options: &str) -> Result<Self, BadOption> {
        let mut headline = Self::default();
        let all = read(options).ok_or_else(|| BadOption::Malformed(options.to_owned()))?;
        let (mut short, mut several) = (3, 0);
        let mut is_whole = false;
        for (name, value) in all {
            match name.to_ascii_lowercase().as_str() {
                "maxwords" => headline.most = number(&value)?,
                "minwords" => headline.least = number(&value)?,
                "shortword" => short = number(&value)?,
                "maxfragments" => several = number(&value)?,
                "startsel" => headline.marks.0 = value,
                "stopsel" => headline.marks.1 = value,
                "fragmentdelimiter" => headline.between = value,
                "highlightall" => {
                    let value = value.to_ascii_lowercase();
                    is_whole = matches!(value.as_str(), "1" | "on" | "true" | "t" | "y" | "yes");
                }
                _ => return Err(BadOption::Unknown(name)),
            }
        }
        // With `HighlightAll`, the numbers mean nothing.
        let wrong = if is_whole {
            None
        } else if headline.least >= headline.most {
            Some("MinWords must be less than MaxWords")
        } else if headline.least <= 0 {
            Some("MinWords must be positive")
        } else if short < 0 {
            Some("ShortWord must be >= 0")
        } else if several < 0 {
            Some("MaxFragments must be >= 0")
        } else {
            None
        };
        if let Some(wrong) = wrong {
            return Err(BadOption::Wrong(wrong));
        }
        headline.short = usize::try_from(short).unwrap_or(0);
        headline.parts = match several {
            0 if is_whole => Parts::All,
            0 => Parts::One,
            several => Parts::Several(several),
        };
        if is_whole {
            headline.tags = Tags::Itself;
        }
        Ok(headline)
    }
}
