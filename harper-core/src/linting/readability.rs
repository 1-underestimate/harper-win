//! Readability scoring module.
//!
//! Implements standard readability formulas to produce a document-level score
//! lint. Based on Grammarly's readability feature and industry-standard
//! metrics: Flesch-Kincaid, Gunning Fog, SMOG, and Automated Readability Index.

use super::{Lint, LintKind, Linter};
use crate::TokenStringExt;
use crate::{Document, Span};

/// Emits a document-level readability lint with computed scores.
#[derive(Debug, Clone, Copy, Default)]
pub struct Readability;

impl Readability {
    /// Estimate syllable count for an English word using a simple vowel-group heuristic.
    fn count_syllables(word: &str) -> usize {
        if word.is_empty() {
            return 0;
        }
        if word.len() <= 3 {
            return 1;
        }

        let chars: Vec<char> = word.to_lowercase().chars().collect();
        let vowels = ['a', 'e', 'i', 'o', 'u', 'y'];
        let mut count = 0;
        let mut prev_vowel = false;

        for &c in &chars {
            let is_vowel = vowels.contains(&c);
            if is_vowel && !prev_vowel {
                count += 1;
            }
            prev_vowel = is_vowel;
        }

        // Silent 'e' at end
        if chars.last() == Some(&'e') && count > 1 {
            count -= 1;
        }

        // -le ending adds a syllable (ta-ble, lit-tle)
        if chars.len() >= 3
            && chars[chars.len() - 2..] == ['l', 'e']
            && !vowels.contains(&chars[chars.len() - 3])
        {
            count += 1;
        }

        if count == 0 {
            count = 1;
        }

        count
    }

    /// Compute Flesch Reading Ease score.
    ///
    /// Score interpretation:
    /// - 90-100: Very Easy (5th grade)
    /// - 80-89: Easy (6th grade)
    /// - 70-79: Fairly Easy (7th grade)
    /// - 60-69: Standard (8th-9th grade)
    /// - 50-59: Fairly Difficult (10th-12th grade)
    /// - 30-49: Difficult (college)
    /// - 0-29: Very Difficult (college graduate)
    pub fn flesch_reading_ease(words: usize, sentences: usize, syllables: usize) -> f64 {
        if words == 0 || sentences == 0 {
            return 0.0;
        }
        206.835 - 1.015 * (words as f64 / sentences as f64)
            - 84.6 * (syllables as f64 / words as f64)
    }

    /// Compute Flesch-Kincaid Grade Level.
    ///
    /// Returns the US grade level required to understand the text.
    pub fn flesch_kincaid_grade(words: usize, sentences: usize, syllables: usize) -> f64 {
        if words == 0 || sentences == 0 {
            return 0.0;
        }
        0.39 * (words as f64 / sentences as f64)
            + 11.8 * (syllables as f64 / words as f64)
            - 15.59
    }

    /// Compute Gunning Fog Index.
    ///
    /// A `complex_word` is one with 3+ syllables (excluding proper nouns,
    /// compound words, and common suffixes).
    pub fn gunning_fog(words: usize, sentences: usize, complex_words: usize) -> f64 {
        if words == 0 || sentences == 0 {
            return 0.0;
        }
        0.4 * ((words as f64 / sentences as f64)
            + 100.0 * (complex_words as f64 / words as f64))
    }

    /// Compute SMOG (Simple Measure of Gobbledygook) grade.
    pub fn smog(sentences: usize, complex_words: usize) -> f64 {
        if sentences == 0 {
            return 0.0;
        }
        let cw = complex_words as f64;
        let st = sentences as f64;
        1.0430 * (cw * (30.0 / st).max(1.0)).sqrt() + 3.1291
    }

    /// Compute Automated Readability Index (ARI).
    pub fn automated_readability_index(chars: usize, words: usize, sentences: usize) -> f64 {
        if words == 0 || sentences == 0 {
            return 0.0;
        }
        4.71 * (chars as f64 / words as f64)
            + 0.5 * (words as f64 / sentences as f64)
            - 21.43
    }

    /// Human-readable interpretation of Flesch Reading Ease.
    fn ease_label(score: f64) -> &'static str {
        if score >= 90.0 { "very easy" }
        else if score >= 80.0 { "easy" }
        else if score >= 70.0 { "fairly easy" }
        else if score >= 60.0 { "standard" }
        else if score >= 50.0 { "fairly difficult" }
        else if score >= 30.0 { "difficult" }
        else { "very difficult" }
    }
}

impl Linter for Readability {
    fn lint(&mut self, document: &Document) -> Vec<Lint> {
        let mut total_words = 0;
        let mut total_sentences = 0;
        let mut total_syllables = 0;
        let mut total_chars = 0;
        let mut complex_words = 0;

        for sentence in document.iter_sentences() {
            total_sentences += 1;
            for word in sentence.iter_words() {
                let word_str = word.span.get_content_string(document.get_source());
                total_words += 1;
                total_chars += word_str.chars().count();
                let syl = Self::count_syllables(&word_str);
                total_syllables += syl;
                if syl >= 3 {
                    complex_words += 1;
                }
            }
        }

        if total_words < 10 || total_sentences == 0 {
            return Vec::new();
        }

        let ease = Self::flesch_reading_ease(total_words, total_sentences, total_syllables);
        let grade = Self::flesch_kincaid_grade(total_words, total_sentences, total_syllables);
        let fog = Self::gunning_fog(total_words, total_sentences, complex_words);
        let label = Self::ease_label(ease);

        let message = format!(
            "Readability: {label} (Flesch Reading Ease: {ease:.0}, \
             Flesch-Kincaid Grade Level: {grade:.1}, \
             Gunning Fog Index: {fog:.1})",
        );

        // Span the entire document
        let source_len = document.get_source().len();
        vec![Lint {
            span: Span::new(0, source_len),
            lint_kind: LintKind::Readability,
            suggestions: Vec::new(),
            message,
            priority: 255, // Lowest priority (informational)
        }]
    }

    fn description(&self) -> &'static str {
        "Computes document readability scores (Flesch-Kincaid, Gunning Fog)."
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::linting::tests::assert_lint_count;

    #[test]
    fn syllable_count_simple() {
        assert_eq!(Readability::count_syllables("cat"), 1);
        assert_eq!(Readability::count_syllables("table"), 2);
        assert_eq!(Readability::count_syllables("beautiful"), 3);
        assert_eq!(Readability::count_syllables("computer"), 3);
        assert_eq!(Readability::count_syllables("incomprehensible"), 6);
    }

    #[test]
    fn syllable_count_edge_cases() {
        assert_eq!(Readability::count_syllables("the"), 1);
        assert_eq!(Readability::count_syllables("cake"), 1);
        assert_eq!(Readability::count_syllables("little"), 2);
        assert_eq!(Readability::count_syllables("smile"), 1);
    }

    #[test]
    fn flesch_easy_text() {
        let ease = Readability::flesch_reading_ease(100, 10, 120);
        // 206.835 - 1.015*10 - 84.6*1.2 = 206.835 - 10.15 - 101.52 = 95.165
        assert!(ease > 85.0, "got {ease}");
    }

    #[test]
    fn flesch_hard_text() {
        let ease = Readability::flesch_reading_ease(200, 5, 400);
        // 206.835 - 1.015*40 - 84.6*2.0 = 206.835 - 40.6 - 169.2 = -2.965
        assert!(ease < 10.0, "got {ease}");
    }

    #[test]
    fn produces_lint() {
        use crate::Document;
        use crate::spell::FstDictionary;

        let dict = FstDictionary::curated();
        let doc = Document::new_plain_english(
            "This is a simple document. It has two sentences. The readability should be fairly easy here.",
            &dict,
        );
        let mut linter = Readability;
        let lints = linter.lint(&doc);
        assert_eq!(lints.len(), 1);
        assert!(lints[0].message.contains("Flesch"), "got: {}", lints[0].message);
    }
}
