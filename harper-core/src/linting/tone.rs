//! Document tone analysis.
//!
//! Analyzes the emotional tone of a document by counting positive and negative
//! polarity words. Produces a document-level informational lint summarizing the
//! overall tone: positive, negative, neutral, or mixed.
//!
//! Based on Grammarly's `toneAgent` feature — a simplified lexical approach
//! rather than the ML-based solution.

use super::{Lint, LintKind, Linter};
use crate::TokenStringExt;
use crate::{Document, Span};

/// Positive-polarity word list (common, non-exhaustive).
const POSITIVE_WORDS: &[&str] = &[
    "amazing", "awesome", "beautiful", "beneficial", "brilliant",
    "celebrate", "confident", "delightful", "eager", "effective",
    "elegant", "encouraging", "energetic", "enjoyable", "enthusiastic",
    "excellent", "exceptional", "exciting", "fantastic", "fortunate",
    "friendly", "generous", "glad", "good", "grateful",
    "great", "happy", "helpful", "hopeful", "impressive",
    "incredible", "innovative", "inspiring", "joyful", "kind",
    "love", "loved", "lovely", "lucky", "magnificent",
    "marvelous", "nice", "optimistic", "outstanding", "passionate",
    "perfect", "pleasant", "pleased", "positive", "powerful",
    "proud", "remarkable", "satisfied", "splendid", "strong",
    "success", "successful", "superb", "terrific", "thrilled",
    "valuable", "vibrant", "welcome", "wonderful", "worthwhile",
];

/// Negative-polarity word list (common, non-exhaustive).
const NEGATIVE_WORDS: &[&str] = &[
    "abandoned", "afraid", "aggravating", "angry", "annoying",
    "anxious", "awful", "bad", "boring", "broken",
    "catastrophic", "confusing", "cruel", "damaged", "dangerous",
    "depressed", "depressing", "desperate", "difficult", "disappointed",
    "disappointing", "disaster", "disgusting", "dreadful", "fear",
    "frightened", "frustrated", "frustrating", "gloomy", "grief",
    "guilty", "hate", "helpless", "horrible", "hostile",
    "hurt", "impossible", "inferior", "irritating", "jealous",
    "lonely", "loser", "mad", "mediocre", "miserable",
    "nasty", "negative", "nervous", "painful", "pathetic",
    "poor", "regret", "rejected", "sad", "scared",
    "selfish", "sick", "sorrow", "stressed", "stupid",
    "suffering", "terrible", "tired", "toxic", "tragic",
    "ugly", "unacceptable", "unfair", "unfortunate", "unhappy",
    "upset", "useless", "waste", "weak", "worried",
    "worse", "worst", "worthless", "wrong",
];

/// Detects and reports document-level tone.
#[derive(Debug, Clone, Copy, Default)]
pub struct Tone;

impl Linter for Tone {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let mut positive_count = 0u64;
        let mut negative_count = 0u64;

        for sentence in document.iter_sentences() {
            for word in sentence.iter_words() {
                let word_str = word.span.get_content_string(document.get_source());
                let lower = word_str.to_lowercase();

                if POSITIVE_WORDS.binary_search(&lower.as_str()).is_ok() {
                    positive_count += 1;
                } else if NEGATIVE_WORDS.binary_search(&lower.as_str()).is_ok() {
                    negative_count += 1;
                }
            }
        }

        if positive_count == 0 && negative_count == 0 {
            return Vec::new();
        }

        let tone_label = if positive_count > negative_count * 2 {
            "positive"
        } else if negative_count > positive_count * 2 {
            "negative"
        } else if positive_count > 0 && negative_count > 0 {
            "mixed"
        } else if positive_count > 0 {
            "slightly positive"
        } else {
            "slightly negative"
        };

        let source_len = document.get_source().len();
        vec![Lint {
            span: Span::new(0, source_len),
            lint_kind: LintKind::Enhancement,
            message: format!(
                "Tone: {tone_label} ({positive_count} positive, {negative_count} negative words detected).",
            ),
            priority: 254, // Very low priority (informational)
            ..Default::default()
        }]
    }

    fn description(&self) -> &'static str {
        "Analyzes document tone by counting positive and negative polarity words."
    }
}

#[cfg(test)]
mod tests {
    use super::Tone;
    use crate::linting::tests::assert_lint_count;

    #[test]
    fn detects_positive_tone() {
        assert_lint_count(
            "This is a wonderful and great experience. I am very happy and grateful.",
            Tone::default(),
            1,
        );
    }

    #[test]
    fn detects_negative_tone() {
        assert_lint_count(
            "This terrible situation is sad and frustrating. I feel miserable and upset.",
            Tone::default(),
            1,
        );
    }

    #[test]
    fn neutral_text_no_lint() {
        assert_lint_count(
            "The document describes the procedure for system setup.",
            Tone::default(),
            0,
        );
    }

    #[test]
    fn mixed_tone_still_reports() {
        assert_lint_count(
            "The good news is wonderful but the bad situation is terrible.",
            Tone::default(),
            1,
        );
    }
}
