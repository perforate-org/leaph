//! A query as a person writes one to a search engine: `fat "black cat" -dog`.

use super::{DEEPEST, Draft, Joint, TooDeep, TsQuery};
use crate::scan::{Scanner, Style, is_operator};

/// The query that `text` says as a person writes one to a search engine: `fat "black cat" -dog`.
/// `words` tells what the words of a part of it look for.
pub(crate) fn read_plainly(
    text: &str,
    mut words: impl FnMut(&str) -> Draft,
) -> Result<TsQuery, TooDeep> {
    let mut scanner = Scanner::new(text, Style::Web);
    let mut any = Vec::new();
    let mut all = Vec::new();
    loop {
        all.push((Joint::And, wanted(&mut scanner, &mut words)?));
        let Some(joint) = joint(&mut scanner) else {
            break;
        };
        if joint == Joint::Or {
            any.push((Joint::Or, together(std::mem::take(&mut all))));
        }
    }
    any.push((Joint::Or, together(all)));
    together(any).finish()
}

/// What `parts` are, each joined to those before it.
fn together(parts: Vec<(Joint, Draft)>) -> Draft {
    let mut parts = parts.into_iter();
    parts.next().map_or(Draft::Stop, |(_, first)| {
        Draft::joined(first, parts.collect())
    })
}

/// The next word, or words in quotes, which a `-` rules out.
fn wanted(
    scanner: &mut Scanner<'_>,
    words: &mut impl FnMut(&str) -> Draft,
) -> Result<Draft, TooDeep> {
    let mut negations = 0;
    let mut draft = loop {
        scanner.skip_spaces();
        match scanner.peek() {
            None => break Draft::Stop,
            Some('-') => {
                scanner.skip();
                negations += 1;
                if negations > DEEPEST {
                    return Err(TooDeep);
                }
            }
            Some('"') => {
                scanner.skip();
                break words(scanner.until('"'));
            }
            Some(next) if is_operator(next) => {
                scanner.skip();
            }
            Some(_) => {
                let word = scanner.word().ok().flatten();
                break word.map_or(Draft::Stop, |word| words(&word));
            }
        }
    };
    for _ in 0..negations {
        draft = Draft::Not(Box::new(draft));
    }
    Ok(draft)
}

/// What joins what was read to what follows, unless nothing does.
fn joint(scanner: &mut Scanner<'_>) -> Option<Joint> {
    loop {
        scanner.skip_spaces();
        let next = scanner.peek()?;
        if scanner.take_or() {
            return Some(Joint::Or);
        }
        if !is_operator(next) {
            return Some(Joint::And);
        }
        scanner.skip();
    }
}
