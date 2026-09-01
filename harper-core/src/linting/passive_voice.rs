//! Passive voice detection.
//!
//! Detects passive voice constructions — a stylistic issue where the subject
//! receives the action rather than performing it. Active voice is generally
//! preferred for clarity and directness.
//!
//! Patterns detected:
//! - `[to be] + [past participle]`: "was written", "is known"
//! - `[to be] + [adverb] + [past participle]`: "was quickly forgotten"
//! - `[modal] + be + [past participle]`: "will be completed"
//!
//! Based on Grammarly's passive voice detection feature.

use super::{Lint, LintKind, Linter};
use crate::TokenStringExt;
use crate::{Document, Span};

const INTERVENING_ADVERBS: &[&str] = &[
    "also", "already", "always", "completely", "easily", "eventually",
    "finally", "frequently", "fully", "gradually", "hastily", "immediately",
    "just", "never", "often", "partially", "probably", "quickly",
    "rarely", "recently", "simply", "slowly", "sometimes", "soon",
    "still", "suddenly", "thoroughly", "usually", "widely",
];

/// Detects passive voice constructions in text.
#[derive(Debug, Clone, Copy, Default)]
pub struct PassiveVoice;

impl PassiveVoice {
    fn is_be_form(kind: &crate::TokenKind) -> bool {
        kind.is_linking_verb() || kind.is_auxiliary_verb()
    }

    fn is_adverb(s: &str) -> bool {
        INTERVENING_ADVERBS.binary_search(&s).is_ok()
    }
}

impl Linter for PassiveVoice {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let mut lints = Vec::new();

        for sentence in document.iter_sentences() {
            // Gather word tokens with their indices relative to the sentence
            let words: Vec<&crate::Token> = sentence.iter_words().collect();
            if words.len() < 2 {
                continue;
            }

            for i in 1..words.len() {
                let prev = &words[i - 1];
                let curr = &words[i];

                // Pattern 1: [to be] + [past participle]
                // "The book was written"
                if Self::is_be_form(&prev.kind) && curr.kind.is_verb_past_participle_form() {
                    lints.push(passive_lint(prev, curr, document));
                    continue;
                }

                // Pattern 2: [to be] + [adverb] + [past participle]
                // "The rule was quickly forgotten"
                if i >= 2 {
                    let be_token = &words[i - 2];
                    let adv_token = &words[i - 1];
                    let adv_str = adv_token.span.get_content_string(document.get_source());
                    if Self::is_be_form(&be_token.kind)
                        && Self::is_adverb(&adv_str.to_lowercase())
                        && curr.kind.is_verb_past_participle_form()
                    {
                        lints.push(passive_lint(be_token, curr, document));
                    }
                }
            }
        }

        lints
    }

    fn description(&self) -> &'static str {
        "Detects passive voice constructions and suggests using active voice for clarity."
    }
}

fn passive_lint(from: &crate::Token, to: &crate::Token, document: &Document) -> Lint {
    let past_part = to.span.get_content_string(document.get_source());
    let span = Span::new(from.span.start, to.span.end);
    Lint {
        span,
        lint_kind: LintKind::Style,
        message: format!(
            "Passive voice: \"...{past_part}\". Consider using active voice for a clearer, more direct sentence.",
        ),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::PassiveVoice;
    use crate::linting::tests::assert_lint_count;

    #[test]
    fn detects_was_written() {
        assert_lint_count(
            "The book was written by an unknown author.",
            PassiveVoice::default(),
            1,
        );
    }

    #[test]
    fn detects_is_known() {
        assert_lint_count(
            "This fact is known to everyone in the department.",
            PassiveVoice::default(),
            1,
        );
    }

    #[test]
    fn detects_was_quickly_forgotten() {
        assert_lint_count(
            "The incident was quickly forgotten by the public.",
            PassiveVoice::default(),
            1,
        );
    }

    #[test]
    fn no_false_positive_on_active_voice() {
        assert_lint_count(
            "She wrote the book in just three months.",
            PassiveVoice::default(),
            0,
        );
    }

    #[test]
    fn no_false_positive_on_present_perfect() {
        // "has written" — "has" is auxiliary but "written" by itself without
        // a preceding "be" form shouldn't trigger (this is perfect tense, not passive)
        assert_lint_count(
            "She has written several novels.",
            PassiveVoice::default(),
            0,
        );
    }
}
