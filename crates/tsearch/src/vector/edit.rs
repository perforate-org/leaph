//! What makes one [`TsVector`] of another.

use super::{LAST, MOST_PLACES, Place, TooLong, TsVector, Weight, Writer};
use crate::query::Weights;

impl TsVector {
    /// The vector whose words have the places that `keep` leaves, or that lacks those for which it
    /// leaves none.
    fn changed(&self, mut keep: impl FnMut(&str, Vec<Place>) -> Option<Vec<Place>>) -> Self {
        let mut writer = Writer::default();
        for lexeme in self.words() {
            if let Some(places) = keep(lexeme.word, lexeme.places().collect()) {
                writer.write(lexeme.word, places.into_iter());
            }
        }
        // No longer than it was.
        Self(writer.bytes.into())
    }

    /// The words without where they stood: `strip`.
    #[must_use]
    pub fn stripped(&self) -> Self {
        self.changed(|_, _| Some(Vec::new()))
    }

    /// The vector where each word of which `is_meant` counts for `weight`: `setweight`.
    #[must_use]
    pub fn weighted(&self, weight: Weight, mut is_meant: impl FnMut(&str) -> bool) -> Self {
        self.changed(|word, mut places| {
            if is_meant(word) {
                for place in &mut places {
                    place.weight = weight;
                }
            }
            Some(places)
        })
    }

    /// The vector without the words of which `is_meant`: `ts_delete`.
    #[must_use]
    pub fn without(&self, mut is_meant: impl FnMut(&str) -> bool) -> Self {
        self.changed(|word, places| (!is_meant(word)).then_some(places))
    }

    /// The places that count for one of `weights`, and the words that have one: `ts_filter`.
    #[must_use]
    pub fn filtered(&self, weights: Weights) -> Self {
        self.changed(|_, mut places| {
            places.retain(|place| weights.has(place.weight));
            (!places.is_empty()).then_some(places)
        })
    }

    /// The vector of the text of this one and then that of `next`: `||`.
    ///
    /// # Errors
    ///
    /// Both have too many words for one.
    pub fn followed_by(&self, next: &Self) -> Result<Self, TooLong> {
        let last = self
            .words()
            .filter_map(|lexeme| lexeme.places().last())
            .map(Place::at)
            .max()
            .unwrap_or(0);
        let mut writer = Writer::default();
        let mut ours = self.words().peekable();
        let mut theirs = next.words().peekable();
        loop {
            let word = match (ours.peek(), theirs.peek()) {
                (Some(one), Some(other)) => one.word.min(other.word),
                (Some(one), None) => one.word,
                (None, Some(other)) => other.word,
                (None, None) => return writer.finish(),
            };
            let mut places = Vec::new();
            if let Some(lexeme) = ours.next_if(|lexeme| lexeme.word == word) {
                places.extend(lexeme.places());
            }
            if let Some(lexeme) = theirs.next_if(|lexeme| lexeme.word == word) {
                places.extend(lexeme.places().map(|place| Place {
                    at: place.at.saturating_add(last).min(LAST),
                    weight: place.weight,
                }));
            }
            places.dedup_by_key(|place| place.at);
            places.truncate(MOST_PLACES);
            writer.write(word, places.into_iter());
        }
    }
}
