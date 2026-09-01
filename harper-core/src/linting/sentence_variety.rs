//! Sentence variety analysis.
//!
//! Detects stylistic issues related to sentence structure:
//! - Too many sentences of similar length (monotonous rhythm)
//! - Consecutive sentences starting with the same word
//! - Imbalance between long and short sentences
//!
//! Based on Grammarly's `sentenceVariety` feature.

use std::collections::HashMap;

use super::{Lint, LintKind, Linter};
use crate::TokenStringExt;
use crate::{Document, Span};

const MAX_SIMILAR_LENGTH_RATIO: f64 = 0.8;

#[derive(Debug, Clone, Default)]
pub struct SentenceVariety;

impl Linter for SentenceVariety {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let mut lints = Vec::new();

        let sentences: Vec<_> = document.iter_sentences().collect();
        if sentences.len() < 4 {
            return lints;
        }

        // --- 1. Monotonous sentence length ---
        let word_counts: Vec<usize> = sentences
            .iter()
            .map(|s| s.iter_words().count())
            .collect();

        let avg_len = word_counts.iter().sum::<usize>() as f64 / word_counts.len() as f64;

        // Count how many sentences are within 30% of average
        let similar_count = word_counts
            .iter()
            .filter(|&&c| {
                let ratio = if avg_len > 0.0 {
                    (c as f64 / avg_len).min(avg_len / c as f64)
                } else {
                    0.0
                };
                ratio > 0.7
            })
            .count();

        // If >70% of sentences are similar length, flag it at the middle sentence
        if similar_count as f64 / sentences.len() as f64 > MAX_SIMILAR_LENGTH_RATIO
            && sentences.len() >= 5
        {
            let mid = sentences[sentences.len() / 2];
            let span = Span::new(
                mid.first_word().unwrap().span.start,
                mid.last().unwrap().span.end,
            );
            lints.push(Lint {
                span,
                lint_kind: LintKind::Enhancement,
                message: format!(
                    "Sentence variety is low: {similar_count}/{} sentences have similar length. \
                     Try varying sentence structure for better rhythm.",
                    sentences.len()
                ),
                ..Default::default()
            });
        }

        // --- 2. Repeated sentence starters ---
        let mut starter_counts: HashMap<String, Vec<usize>> = HashMap::new();

        for (i, sentence) in sentences.iter().enumerate() {
            if let Some(first_word) = sentence.first_word() {
                let word_str = first_word.span.get_content_string(document.get_source()).to_lowercase();
                starter_counts
                    .entry(word_str)
                    .or_default()
                    .push(i);
            }
        }

        for (word, positions) in &starter_counts {
            // Flag if the same starter appears 3+ times in close proximity
            if positions.len() >= 3 {
                let consecutive_runs = positions
                    .windows(2)
                    .filter(|w| w[1] - w[0] <= 2)
                    .count();

                if consecutive_runs >= 2 {
                    let first_affected = sentences[positions[0]];
                    let span = Span::new(
                        first_affected.first_word().unwrap().span.start,
                        sentences[*positions.last().unwrap()]
                            .last()
                            .unwrap()
                            .span
                            .end,
                    );

                    lints.push(Lint {
                        span,
                        lint_kind: LintKind::Enhancement,
                        message: format!(
                            "{} consecutive sentences start with \"{word}\". \
                             Consider varying sentence openings.",
                            positions.len()
                        ),
                        ..Default::default()
                    });
                }
            }
        }

        // --- 3. Detect very short sentence followed by very long, or vice versa ---
        for window in word_counts.windows(2) {
            if (window[0] as f64 / window[1] as f64 > 5.0 && window[0] >= 3)
                || (window[1] as f64 / window[0] as f64 > 5.0 && window[1] >= 3)
            {
                let idx = word_counts
                    .windows(2)
                    .position(|w| w == window)
                    .unwrap_or(0);
                if idx < sentences.len() - 1 {
                    let short = &sentences[idx + if window[0] < window[1] { 0 } else { 1 }];
                    let long = &sentences[idx + if window[0] < window[1] { 1 } else { 0 }];
                    let span = Span::new(
                        short.first_word().unwrap().span.start,
                        long.last().unwrap().span.end,
                    );
                    lints.push(Lint {
                        span,
                        lint_kind: LintKind::Enhancement,
                        message: format!(
                            "Sentence lengths vary sharply ({} vs {} words). \
                             Consider smoothing transitions.",
                            window[0].min(window[1]),
                            window[0].max(window[1]),
                        ),
                        priority: 100,
                    });
                }
                break; // Only flag once
            }
        }

        lints
    }

    fn description(&self) -> &'static str {
        "Analyzes sentence variety: flags monotonous length, repeated starters, and sharp transitions."
    }
}

#[cfg(test)]
mod tests {
    use super::SentenceVariety;
    use crate::linting::tests::assert_lint_count;

    #[test]
    fn varied_text_no_lints() {
        assert_lint_count(
            "The sun rose. A gentle breeze stirred the leaves. Birds began their morning chorus. \
             In the distance, cars hummed along the highway.",
            SentenceVariety::default(),
            0,
        );
    }

    #[test]
    fn repeated_starters_flag() {
        assert_lint_count(
            "I went to the store. I bought some milk. I came home. I made dinner.",
            SentenceVariety::default(),
            1,
        );
    }

    #[test]
    fn too_few_sentences() {
        assert_lint_count(
            "Hello world. How are you?",
            SentenceVariety::default(),
            0,
        );
    }

    #[test]
    fn sharp_length_transition() {
        assert_lint_count(
            "This is a very long sentence that goes on and on and explains many things in great detail about the topic at hand. It's short.",
            SentenceVariety::default(),
            1,
        );
    }
}
