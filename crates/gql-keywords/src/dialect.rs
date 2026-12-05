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

#[cfg(test)]
mod tests {
    use super::*;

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
