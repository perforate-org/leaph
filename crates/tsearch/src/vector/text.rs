//! A [`TsVector`] as a text: `'cat':2 'mat':5B,9`.

use std::fmt;
use std::str::FromStr;

use super::{Place, TsVector, Weight};
use crate::scan::{Malformed, Scanner, Style, is_space, quoted};

impl fmt::Display for TsVector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (number, lexeme) in self.words().enumerate() {
            if number > 0 {
                f.write_str(" ")?;
            }
            quoted(f, lexeme.word())?;
            for (number, place) in lexeme.places().enumerate() {
                let before = if number == 0 { ':' } else { ',' };
                write!(f, "{before}{}", place.at())?;
                if place.weight() != Weight::D {
                    write!(f, "{}", place.weight().letter())?;
                }
            }
        }
        Ok(())
    }
}

impl FromStr for TsVector {
    type Err = Malformed;

    fn from_str(text: &str) -> Result<Self, Malformed> {
        let mut scanner = Scanner::new(text, Style::Vector);
        let mut words = Vec::new();
        while let Some(word) = scanner.word()? {
            let places = if scanner.take(':') {
                places(&mut scanner)?
            } else {
                Vec::new()
            };
            words.push((word, places));
        }
        Ok(Self::collect(words)?)
    }
}

/// The places after the `:` of a word: `2,5B`.
fn places(scanner: &mut Scanner<'_>) -> Result<Vec<Place>, Malformed> {
    let mut places = Vec::new();
    loop {
        let at = scanner.number().ok_or_else(|| scanner.wrong())?;
        let mut weight = Weight::D;
        // What follows the number names its weight, of which one other than `D` is the last.
        while let Some(letter) = scanner.peek() {
            let said = match letter {
                '*' => Weight::A,
                // A digit after the weight says nothing.
                '0'..='9' => {
                    scanner.skip();
                    continue;
                }
                _ => match Weight::of(letter) {
                    Some(said) => said,
                    None => break,
                },
            };
            if weight != Weight::D {
                return Err(scanner.wrong());
            }
            weight = said;
            scanner.skip();
        }
        places.push(Place::new(at, weight).ok_or_else(|| scanner.misplaced())?);
        if !scanner.take(',') {
            break;
        }
    }
    if scanner.peek().is_some_and(|next| !is_space(next)) {
        return Err(scanner.wrong());
    }
    Ok(places)
}
