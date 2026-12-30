//! What holds for every vector, query and text.

use leaph_tsearch::{Needed, TsQuery, TsVector};
use proptest::prelude::{
    ProptestConfig, Strategy, any, prop, prop_assert, prop_assert_eq, proptest,
};

fn vectors() -> impl Strategy<Value = TsVector> {
    let words = prop::collection::vec("[a-d]{1,2}(:[1-9][0-9]?[A-D]?){0,1}", 0..8);
    words.prop_map(|words| words.join(" ").parse().unwrap_or_default())
}

fn queries() -> impl Strategy<Value = TsQuery> {
    let word = "[a-d]{1,2}(:[A-D*]){0,1}".prop_map(|word| word.parse().unwrap_or_default());
    word.prop_recursive(4, 24, 2, |part| {
        (part.clone(), part, 0..5).prop_map(|(one, other, joint): (TsQuery, TsQuery, i32)| {
            let joined = match joint {
                0 => one.negated(),
                1 => one.or(&other),
                2 => return one.then(joint, &other).unwrap_or_default(),
                _ => one.and(&other),
            };
            joined.unwrap_or_default()
        })
    })
}

/// Whether the text has what an index is asked for.
fn has(vector: &TsVector, needed: &Needed<'_>) -> bool {
    match needed {
        Needed::Term(term) => vector.words().any(|lexeme| term.means(lexeme.word())),
        Needed::All(all) => all.iter().all(|needed| has(vector, needed)),
        Needed::Any(any) => any.iter().any(|needed| has(vector, needed)),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn a_vector_is_read_as_it_is_written(vector in vectors()) {
        prop_assert_eq!(TsVector::from_bytes(vector.as_bytes()), Some(vector.clone()));
        prop_assert_eq!(vector.to_string().parse(), Ok(vector));
    }

    #[test]
    fn a_query_is_read_as_it_is_written(query in queries()) {
        prop_assert_eq!(TsQuery::from_bytes(&query.to_bytes()), Some(query.clone()));
        prop_assert_eq!(query.to_string().parse(), Ok(query));
    }

    #[test]
    fn bytes_that_are_neither_are_told(bytes in prop::collection::vec(any::<u8>(), 0..24)) {
        if let Some(vector) = TsVector::from_bytes(&bytes) {
            prop_assert_eq!(vector.as_bytes(), bytes.as_slice());
        }
        if let Some(query) = TsQuery::from_bytes(&bytes) {
            prop_assert_eq!(TsQuery::from_bytes(&query.to_bytes()), Some(query));
        }
    }

    #[test]
    fn an_index_misses_nothing_that_matches(vector in vectors(), query in queries()) {
        if vector.matches(&query) && let Some(needed) = query.needed() {
            prop_assert!(has(&vector, &needed));
        }
    }
}

#[cfg(feature = "languages")]
mod texts {
    use leaph_tsearch::{Headline, Kind, Language, Token, Tokens};
    use proptest::prelude::{ProptestConfig, prop_assert, prop_assert_eq, proptest};

    /// What the tokens of `text` are of, without what comes whole before it comes in parts.
    fn whole(text: &str) -> String {
        let tokens = Tokens::new(text).filter(|token| {
            !matches!(
                token.kind(),
                Kind::Url | Kind::AsciiHyphenated | Kind::Hyphenated | Kind::NumHyphenated
            )
        });
        tokens.map(Token::text).collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2000))]

        #[test]
        fn the_tokens_of_a_text_are_all_of_it(text in "([a-c1é]|[-./@_<>&:~]|<b>|http://|x\\.com| ){0,20}|.{0,20}") {
            prop_assert_eq!(whole(&text), text);
        }

        #[test]
        fn a_headline_shows_nothing_else(text in "([a-c]|the|[-.]| ){0,30}") {
            let query = Language::English.query("a <-> b | c").unwrap_or_default();
            let headline = Headline::new("StartSel='', StopSel='', MinWords=2, MaxWords=5");
            let shown = headline.map(|headline| headline.show(Language::English, &text, &query));
            prop_assert!(shown.is_ok_and(|shown| text.contains(&shown)));
        }

        #[test]
        fn a_text_matches_its_own_phrase(text in "([a-z]{1,5} ){1,6}") {
            let query = Language::Simple.query_of_phrase(&text).unwrap_or_default();
            let vector = Language::Simple.vector(&text).unwrap_or_default();
            prop_assert!(vector.matches(&query));
        }
    }
}
