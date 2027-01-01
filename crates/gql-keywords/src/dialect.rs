//! Qualified names of the Gleaph GQL dialect that the parser and planner recognise.
//!
//! The planner fuses calls to these functions into plan operators, so their spelling is part of
//! the language this repository defines. A host database keeps its own registry of what each name
//! means at run time and re-exports the constants from here rather than spelling them again.

/// A dotted name such as `GLEAPH.VECTOR.L2_SQUARED`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct QualifiedName {
    parts: &'static [&'static str],
}

impl QualifiedName {
    /// A name made of `parts`, outermost first.
    #[must_use]
    pub const fn new(parts: &'static [&'static str]) -> Self {
        Self { parts }
    }

    /// The parts of the name, outermost first.
    #[must_use]
    pub fn parts(&self) -> &'static [&'static str] {
        self.parts
    }

    /// True when `parts` has the same length and each part matches exactly.
    pub fn matches_exact(&self, parts: &[impl AsRef<str>]) -> bool {
        parts.len() == self.parts.len()
            && parts
                .iter()
                .zip(self.parts)
                .all(|(part, expected)| part.as_ref() == *expected)
    }

    /// True when `parts` has the same length and each part matches ignoring ASCII case.
    pub fn matches_ascii_case_insensitive(&self, parts: &[impl AsRef<str>]) -> bool {
        parts.len() == self.parts.len()
            && parts
                .iter()
                .zip(self.parts)
                .all(|(part, expected)| part.as_ref().eq_ignore_ascii_case(expected))
    }
}

/// `GLEAPH.VECTOR.L2_SQUARED`
pub const GLEAPH_VECTOR_L2_SQUARED: QualifiedName =
    QualifiedName::new(&["GLEAPH", "VECTOR", "L2_SQUARED"]);

/// `GLEAPH.VECTOR.COSINE_DISTANCE`
pub const GLEAPH_VECTOR_COSINE_DISTANCE: QualifiedName =
    QualifiedName::new(&["GLEAPH", "VECTOR", "COSINE_DISTANCE"]);

/// `GLEAPH.VECTOR.DOT`
pub const GLEAPH_VECTOR_DOT: QualifiedName = QualifiedName::new(&["GLEAPH", "VECTOR", "DOT"]);

/// A function that shows where a text has the words of a query. What a word is, and so where it
/// is, is for a host to say: it is as in the host's index of words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextShown {
    /// `text_snippet(text, query[, length])`: the piece of the text that says the most of the
    /// query, and where it has the words.
    Snippet,
    /// `text_highlights(text, query)`: where the text has the words.
    Highlights,
}

impl TextShown {
    const ALL: [Self; 2] = [Self::Snippet, Self::Highlights];

    /// The function called `name`, in letters of either case.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        let mut all = Self::ALL.into_iter();
        all.find(|shown| shown.name().eq_ignore_ascii_case(name))
    }

    /// What it is called.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Snippet => "text_snippet",
            Self::Highlights => "text_highlights",
        }
    }

    /// Whether it may have so many arguments.
    #[must_use]
    pub const fn takes(self, count: usize) -> bool {
        match self {
            Self::Snippet => matches!(count, 2 | 3),
            Self::Highlights => count == 2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_shows_a_text_is_told_by_its_name_and_arguments() {
        for (name, counts) in [
            ("text_snippet", [false, true, true, false]),
            ("TEXT_HIGHLIGHTS", [false, true, false, false]),
        ] {
            let shown = TextShown::named(name).unwrap();
            assert!(shown.name().eq_ignore_ascii_case(name));
            assert_eq!([1, 2, 3, 4].map(|count| shown.takes(count)), counts);
        }
        assert_eq!(TextShown::named("text_score"), None);
    }

    #[test]
    fn exact_and_case_insensitive_matching_differ() {
        assert!(GLEAPH_VECTOR_DOT.matches_exact(&["GLEAPH", "VECTOR", "DOT"]));
        assert!(!GLEAPH_VECTOR_DOT.matches_exact(&["gleaph", "vector", "dot"]));
        assert!(GLEAPH_VECTOR_DOT.matches_ascii_case_insensitive(&["gleaph", "vector", "dot"]));
    }

    #[test]
    fn matching_rejects_wrong_length() {
        assert!(!GLEAPH_VECTOR_DOT.matches_exact(&["GLEAPH", "VECTOR"]));
        assert!(
            !GLEAPH_VECTOR_DOT.matches_ascii_case_insensitive(&["GLEAPH", "VECTOR", "DOT", "X"])
        );
    }

    #[test]
    fn vector_names_are_distinct() {
        assert_ne!(GLEAPH_VECTOR_L2_SQUARED, GLEAPH_VECTOR_COSINE_DISTANCE);
        assert_ne!(GLEAPH_VECTOR_COSINE_DISTANCE, GLEAPH_VECTOR_DOT);
        assert_ne!(GLEAPH_VECTOR_L2_SQUARED, GLEAPH_VECTOR_DOT);
    }
}
