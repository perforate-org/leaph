//! [`Language`], by which the words of a text are found whatever form they have.

use std::collections::HashSet;
use std::sync::LazyLock;

use crate::text::Kind;

/// The languages, each with its name, its stemmer, and the words by which no text is found.
macro_rules! languages {
    ($($(#[$doc:meta])* $language:ident $name:literal $stem:expr, $stop:expr;)*) => {
        /// How the words of a text are read: what `PostgreSQL` calls a text search configuration,
        /// of which it has these. The parser is the same for all.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[non_exhaustive]
        pub enum Language {
            $($(#[$doc])* $language,)*
        }

        impl Language {
            /// All of them, by their names.
            pub const ALL: &[Self] = &[$(Self::$language,)*];

            /// Its name, such as `english`.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    $(Self::$language => $name,)*
                }
            }

            /// The stem of `word`, which is in lower case.
            fn stem(self, word: &str) -> String {
                match self {
                    $(Self::$language => ($stem)(word),)*
                }
            }

            /// Whether a text is not found by `word`, which is in lower case.
            fn is_stop(self, word: &str) -> bool {
                match self {
                    $(Self::$language => {
                        static WORDS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
                            let words: &str = $stop;
                            words.lines().map(str::trim).filter(|word| !word.is_empty()).collect()
                        });
                        WORDS.contains(word)
                    })*
                }
            }
        }
    };
}

/// The stop words of a language, from the file of its name.
macro_rules! stop {
    ($name:literal) => {
        include_str!(concat!("../stopwords/", $name, ".stop"))
    };
}

/// A stemmer of either version of the crate. `PostgreSQL` 18 has the algorithms of a version of
/// Snowball between the two: this takes the one that stems more of the common words as it does.
macro_rules! stemmer {
    ($version:ident $algorithm:ident) => {
        |word: &str| {
            $version::Stemmer::create($version::Algorithm::$algorithm)
                .stem(word)
                .into_owned()
        }
    };
}

languages! {
    /// Arabic.
    Arabic "arabic" stemmer!(rust_stemmers Arabic), "";
    /// Armenian.
    Armenian "armenian" stemmer!(rust_stemmers Armenian), "";
    /// Basque.
    Basque "basque" stemmer!(rust_stemmers Basque), "";
    /// Catalan.
    Catalan "catalan" stemmer!(rust_stemmers Catalan), "";
    /// Danish.
    Danish "danish" stemmer!(rust_stemmers Danish), stop!("danish");
    /// Dutch.
    Dutch "dutch" stemmer!(rust_stemmers_1 Dutch), stop!("dutch");
    /// English.
    English "english" stemmer!(rust_stemmers_1 English), stop!("english");
    /// Estonian.
    Estonian "estonian" stemmer!(rust_stemmers Estonian), "";
    /// Finnish.
    Finnish "finnish" stemmer!(rust_stemmers Finnish), stop!("finnish");
    /// French.
    French "french" stemmer!(rust_stemmers_1 French), stop!("french");
    /// German.
    German "german" stemmer!(rust_stemmers_1 German), stop!("german");
    /// Greek.
    Greek "greek" stemmer!(rust_stemmers Greek), "";
    /// Hindi, and English for what is in Latin letters.
    Hindi "hindi" stemmer!(rust_stemmers Hindi), "";
    /// Hungarian.
    Hungarian "hungarian" stemmer!(rust_stemmers Hungarian), stop!("hungarian");
    /// Indonesian.
    Indonesian "indonesian" stemmer!(rust_stemmers Indonesian), "";
    /// Irish.
    Irish "irish" stemmer!(rust_stemmers Irish), "";
    /// Italian.
    Italian "italian" stemmer!(rust_stemmers Italian), stop!("italian");
    /// Lithuanian.
    Lithuanian "lithuanian" stemmer!(rust_stemmers Lithuanian), "";
    /// Nepali.
    Nepali "nepali" stemmer!(rust_stemmers Nepali), stop!("nepali");
    /// Norwegian.
    Norwegian "norwegian" stemmer!(rust_stemmers_1 Norwegian), stop!("norwegian");
    /// Portuguese.
    Portuguese "portuguese" stemmer!(rust_stemmers Portuguese), stop!("portuguese");
    /// Romanian.
    Romanian "romanian" stemmer!(rust_stemmers Romanian), "";
    /// Russian, and English for what is in Latin letters.
    Russian "russian" stemmer!(rust_stemmers Russian), stop!("russian");
    /// Serbian.
    Serbian "serbian" stemmer!(rust_stemmers Serbian), "";
    /// None: a word is found by its own letters, of either case.
    Simple "simple" str::to_owned, "";
    /// Spanish.
    Spanish "spanish" stemmer!(rust_stemmers_1 Spanish), stop!("spanish");
    /// Swedish.
    Swedish "swedish" stemmer!(rust_stemmers_1 Swedish), stop!("swedish");
    /// Tamil.
    Tamil "tamil" stemmer!(rust_stemmers Tamil), "";
    /// Turkish.
    Turkish "turkish" stemmer!(rust_stemmers Turkish), stop!("turkish");
    /// Yiddish.
    Yiddish "yiddish" stemmer!(rust_stemmers Yiddish), "";
}

/// What a token of a text is found by.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a token is no word, a word that is passed over, or one that is kept"
)]
pub enum Lexed {
    /// It is no word.
    Nothing,
    /// It is a word by which no text is found, like "the", though it takes a place.
    Stop,
    /// By this.
    Word(Box<str>),
}

/// How long a word may be and have a stem.
const LONGEST_STEMMED: usize = 1000;

impl Language {
    /// The one of that name.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|one| one.name() == name)
    }

    /// The one by which a word is read that has Latin letters without accents alone.
    const fn latin(self) -> Self {
        if matches!(self, Self::Hindi | Self::Russian) {
            Self::English
        } else {
            self
        }
    }

    /// What a token of this `kind` and `text` is found by.
    #[must_use]
    pub fn lex(self, kind: Kind, text: &str) -> Lexed {
        let language = match kind {
            Kind::Blank | Kind::Tag | Kind::Protocol | Kind::Entity => return Lexed::Nothing,
            Kind::AsciiWord | Kind::AsciiHyphenated | Kind::AsciiPart => self.latin(),
            Kind::Word | Kind::Hyphenated | Kind::Part => self,
            Kind::NumWord
            | Kind::Email
            | Kind::Url
            | Kind::Host
            | Kind::SFloat
            | Kind::Version
            | Kind::NumPart
            | Kind::NumHyphenated
            | Kind::UrlPath
            | Kind::File
            | Kind::Float
            | Kind::Int
            | Kind::UInt => Self::Simple,
        };
        language.lexize(text)
    }

    /// What `word` is found by: `ts_lexize`.
    #[must_use]
    pub fn lexize(self, word: &str) -> Lexed {
        // One letter for one, as the C library has it.
        let word: String = word
            .chars()
            .map(|letter| letter.to_lowercase().next().unwrap_or(letter))
            .collect();
        if self == Self::Simple || word.len() > LONGEST_STEMMED {
            return Lexed::Word(word.into());
        }
        if word.is_empty() || self.is_stop(&word) {
            return Lexed::Stop;
        }
        let stem = self.stem(&word);
        Lexed::Word(if stem.is_empty() { word } else { stem }.into())
    }
}
