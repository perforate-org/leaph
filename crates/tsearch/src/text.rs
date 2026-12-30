//! Reading a text: [`Tokens`] of it, the [`TsVector`] and the [`TsQuery`] that it is, and the part
//! of it that shows what a query found.

mod headline;
mod letter;
mod token;

pub use headline::{BadOption, Headline};
pub use token::{Kind, Token, Tokens};

use crate::language::{Language, Lexed};
use crate::query::{Draft, Joint, Reach, TooDeep, TsQuery, Weights, read, read_plainly};
use crate::scan::Malformed;
use crate::vector::{LONGEST, Place, TooLong, TsVector, Weight};

/// How many places of one word of a text are kept.
const MOST_PLACES: usize = 255;

/// A text that is read piece by piece, such as the strings of a document.
#[derive(Debug)]
pub struct Reading {
    language: Language,
    /// How many places are taken.
    at: u32,
    words: Vec<(Box<str>, u32)>,
}

impl Reading {
    /// Nothing yet, to be read as `language`.
    #[must_use]
    pub const fn new(language: Language) -> Self {
        Self {
            language,
            at: 0,
            words: Vec::new(),
        }
    }

    /// Read `text`.
    pub fn read(&mut self, text: &str) {
        for token in Tokens::new(text) {
            if token.text().len() > LONGEST {
                continue;
            }
            match self.language.lex(token.kind(), token.text()) {
                Lexed::Nothing => {}
                Lexed::Stop => self.at = self.at.saturating_add(1),
                Lexed::Word(word) => {
                    self.at = self.at.saturating_add(1);
                    self.words.push((word, self.at));
                }
            }
        }
    }

    /// Read `text`, whose last word is not next to the first of what is read after it.
    pub fn read_apart(&mut self, text: &str) {
        let before = self.words.len();
        self.read(text);
        if self.words.len() > before {
            self.at = self.at.saturating_add(1);
        }
    }

    /// The vector of what was read.
    ///
    /// # Errors
    ///
    /// It has too many words.
    pub fn finish(self) -> Result<TsVector, TooLong> {
        let words = self.words.into_iter().map(|(word, at)| {
            let place = Place::new(at, Weight::D);
            (word, place.into_iter().collect())
        });
        TsVector::collect_most(words, MOST_PLACES)
    }

    /// The words that were read, each `joint` to the one before.
    fn draft(self, joint: Joint, weights: Weights, reach: Reach) -> Draft {
        let mut parts = Vec::new();
        let mut last = None;
        for (word, at) in self.words {
            // Each word passed over takes its place, but for those before the first.
            for _ in last.map_or(at, |last: u32| last.saturating_add(1))..at {
                parts.push(Draft::Stop);
            }
            last = Some(at);
            parts.push(Draft::term(word, weights, reach));
        }
        let mut parts = parts.into_iter();
        parts.next().map_or(Draft::Stop, |first| {
            Draft::joined(first, parts.map(|part| (joint, part)).collect())
        })
    }
}

impl Language {
    fn draft(self, text: &str, joint: Joint, weights: Weights, reach: Reach) -> Draft {
        let mut reading = Reading::new(self);
        reading.read(text);
        reading.draft(joint, weights, reach)
    }

    /// The vector of `text`: `to_tsvector`.
    ///
    /// # Errors
    ///
    /// It has too many words.
    pub fn vector(self, text: &str) -> Result<TsVector, TooLong> {
        let mut reading = Reading::new(self);
        reading.read(text);
        reading.finish()
    }

    /// The query that `text` says with operators, such as `fat & !dogs`: `to_tsquery`.
    ///
    /// # Errors
    ///
    /// It is written wrong.
    pub fn query(self, text: &str) -> Result<TsQuery, Malformed> {
        read(text, |word, weights, reach| {
            Ok(self.draft(&word, Joint::Then(1), weights, reach))
        })
    }

    /// The query for all the words of `text`: `plainto_tsquery`.
    ///
    /// # Errors
    ///
    /// It is too deep, which it never is.
    pub fn query_of_words(self, text: &str) -> Result<TsQuery, TooDeep> {
        self.draft(text, Joint::And, Weights::NONE, Reach::Whole)
            .finish()
    }

    /// The query for the words of `text` one after the other: `phraseto_tsquery`.
    ///
    /// # Errors
    ///
    /// It is too deep, which it never is.
    pub fn query_of_phrase(self, text: &str) -> Result<TsQuery, TooDeep> {
        self.draft(text, Joint::Then(1), Weights::NONE, Reach::Whole)
            .finish()
    }

    /// The query that `text` says as one does to a search engine, such as `"fat rats" or -dogs`:
    /// `websearch_to_tsquery`.
    ///
    /// # Errors
    ///
    /// It has too many `-` in a row.
    pub fn query_of_web(self, text: &str) -> Result<TsQuery, TooDeep> {
        read_plainly(text, |words| {
            self.draft(words, Joint::Then(1), Weights::NONE, Reach::Whole)
        })
    }
}
