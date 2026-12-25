//! Decimals from and to floating point.

use core::fmt::{self, Write as _};

use crate::Decimal;

/// Text of a fixed size, enough for a float or a decimal.
struct Text {
    bytes: [u8; 48],
    len: usize,
}

impl Text {
    fn of(value: impl fmt::LowerExp) -> Option<Self> {
        let mut text = Self {
            bytes: [0; 48],
            len: 0,
        };
        write!(text, "{value:e}").ok()?;
        Some(text)
    }

    fn as_str(&self) -> &str {
        let bytes = self.bytes.get(..self.len).unwrap_or_default();
        str::from_utf8(bytes).unwrap_or_default()
    }
}

impl fmt::Write for Text {
    fn write_str(&mut self, more: &str) -> fmt::Result {
        let end = self.len + more.len();
        let slots = self.bytes.get_mut(self.len..end).ok_or(fmt::Error)?;
        for (slot, &byte) in slots.iter_mut().zip(more.as_bytes()) {
            *slot = byte;
        }
        self.len = end;
        Ok(())
    }
}

impl Decimal {
    /// The number that a float is written as: the shortest that reads back as the same float, so
    /// that `0.1` becomes 0.1 and not the 55 digits it stands for. Digits after the 38th after the
    /// point are rounded away.
    ///
    /// `None` for a float that is not finite or has more than 38 digits before the point.
    #[must_use]
    pub fn from_f64(value: f64) -> Option<Self> {
        Self::from_written(value.is_finite().then(|| Text::of(value))??)
    }

    /// [`from_f64`](Self::from_f64) for an `f32`, whose shortest text is shorter.
    #[must_use]
    pub fn from_f32(value: f32) -> Option<Self> {
        Self::from_written(value.is_finite().then(|| Text::of(value))??)
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "the text exists for this alone"
    )]
    fn from_written(text: Text) -> Option<Self> {
        Self::parse_rounded(text.as_str(), Self::DIGITS).ok()
    }

    /// The float nearest to this number.
    #[must_use]
    pub fn to_f64(self) -> f64 {
        let mut text = Text {
            bytes: [0; 48],
            len: 0,
        };
        // Neither can fail: the text is shorter than its room, and a float.
        let written = write!(text, "{}e-{}", self.mantissa, self.scale);
        written
            .ok()
            .and_then(|()| text.as_str().parse().ok())
            .unwrap_or(f64::NAN)
    }
}
