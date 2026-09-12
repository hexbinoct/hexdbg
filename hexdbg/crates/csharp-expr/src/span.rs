//! Byte offsets into the expression text.
//!
//! Spans are bytes, not chars, because Roslyn's `TextSpan` is UTF-16 code units and our
//! text is UTF-8: neither matches the other, so a conversion has to happen somewhere and
//! the honest place is the oracle comparison, where it is visible. `nc-evalnotenglish` is
//! the scenario that keeps this true — it asks about identifiers outside ASCII.

use std::fmt;

/// A half-open byte range `[start, end)` of the expression text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Span {
        debug_assert!(start <= end, "a span cannot end before it starts");
        Span { start: start as u32, end: end as u32 }
    }

    /// The span covering both, and everything between them.
    pub fn to(self, other: Span) -> Span {
        Span { start: self.start.min(other.start), end: self.end.max(other.end) }
    }

    pub fn len(self) -> usize {
        (self.end - self.start) as usize
    }

    pub fn is_empty(self) -> bool {
        self.start == self.end
    }

    /// The slice of the original text this span covers, or `None` if it does not fall on
    /// character boundaries (which would mean the span was built wrong).
    pub fn slice(self, text: &str) -> Option<&str> {
        text.get(self.start as usize..self.end as usize)
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_both_ends() {
        let a = Span::new(2, 5);
        let b = Span::new(9, 11);
        assert_eq!(a.to(b), Span::new(2, 11));
        assert_eq!(b.to(a), Span::new(2, 11));
    }

    #[test]
    fn slices_the_text_it_came_from() {
        let text = "left + right";
        assert_eq!(Span::new(0, 4).slice(text), Some("left"));
        assert_eq!(Span::new(7, 12).slice(text), Some("right"));
    }

    #[test]
    fn a_span_inside_a_character_slices_to_nothing_rather_than_panicking() {
        let text = "переменная";
        assert_eq!(Span::new(0, 1).slice(text), None);
    }
}
