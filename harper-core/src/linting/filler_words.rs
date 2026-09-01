use crate::expr::Expr;
use crate::expr::FirstMatchOf;
use crate::expr::FixedPhrase;
use crate::Lrc;
use crate::Token;
use crate::linting::expr_linter::Chunk;
use crate::linting::{ExprLinter, Lint, LintKind, Suggestion};
use crate::patterns::WordSet;
use crate::{TokenStringExt, expr::SequenceExpr};

/// Detects filler words that weaken writing.
///
/// Covers both single-word fillers (uh, um, like, basically, etc.)
/// and multi-word filler phrases (you know, I mean, sort of, etc.).
pub struct FillerWords {
    /// Combined expression that matches any filler.
    expr: FirstMatchOf,
}

impl Default for FillerWords {
    fn default() -> Self {
        // Single-word fillers
        let filler_words = Lrc::new(WordSet::new(&[
            "uh", "um", "er", "ah",
            "like", "basically", "actually", "literally", "okay",
            "anyway", "whatever", "so", "well", "just",
            "honestly", "frankly", "seriously",
        ]));

        let single_word_patterns: Vec<Box<dyn Expr>> = vec![
            Box::new(SequenceExpr::with(filler_words.clone()).then_whitespace()),
            Box::new(SequenceExpr::whitespace().then(filler_words)),
        ];

        // Multi-word filler phrases
        let multi_word_phrases: Vec<Box<dyn Expr>> = vec![
            "you know", "I mean", "sort of", "kind of",
            "or something", "and stuff", "and things", "or whatever",
            "and all that", "right", "you see", "believe me",
        ]
        .into_iter()
        .map(|s| Box::new(FixedPhrase::from_phrase(s)) as Box<dyn Expr>)
        .collect();

        let mut all_patterns = single_word_patterns;
        all_patterns.extend(multi_word_phrases);

        Self {
            expr: FirstMatchOf::new(all_patterns),
        }
    }
}

impl ExprLinter for FillerWords {
    type Unit = Chunk;

    fn expr(&self) -> &dyn Expr {
        &self.expr
    }

    fn match_to_lint(&self, toks: &[Token], _src: &[char]) -> Option<Lint> {
        Some(Lint {
            span: toks.span()?,
            lint_kind: LintKind::Readability,
            suggestions: vec![Suggestion::Remove],
            message: "Remove this unnecessary filler word for clearer writing.".to_owned(),
            priority: 31,
        })
    }

    fn description(&self) -> &str {
        "Removes filler words (uh, um, like, basically, you know, etc.) to make writing clearer."
    }
}

#[cfg(test)]
mod tests {
    use super::FillerWords;
    use crate::linting::tests::assert_suggestion_result;

    #[test]
    fn remove_uh() {
        assert_suggestion_result(
            "Let's remove all the uh filler words.",
            FillerWords::default(),
            "Let's remove all the filler words.",
        );
    }

    #[test]
    fn remove_um_at_start() {
        assert_suggestion_result(
            "Um but I'll just add some context for this.",
            FillerWords::default(),
            "but I'll just add some context for this.",
        );
    }

    #[test]
    fn remove_like() {
        assert_suggestion_result(
            "It was like really interesting.",
            FillerWords::default(),
            "It was really interesting.",
        );
    }

    #[test]
    fn remove_basically() {
        assert_suggestion_result(
            "Basically the whole point is moot.",
            FillerWords::default(),
            "the whole point is moot.",
        );
    }

    #[test]
    fn remove_you_know() {
        assert_suggestion_result(
            "It's, you know, a problem.",
            FillerWords::default(),
            "It's, a problem.",
        );
    }

    #[test]
    fn remove_sort_of() {
        assert_suggestion_result(
            "It was sort of interesting.",
            FillerWords::default(),
            "It was interesting.",
        );
    }

    #[test]
    fn remove_i_mean() {
        assert_suggestion_result(
            "I mean it was fine.",
            FillerWords::default(),
            "it was fine.",
        );
    }
}
