//! Multi-language detection module.
//!
//! This module provides both the original dictionary-based English detection
//! (for backward compatibility) and a new trigram-based language identifier
//! that can distinguish between ~20 languages.
//!
//! The trigram approach is based on the Cavnar-Trenkle N-Gram-Based Text
//! Categorization technique, used by CLD (Compact Language Detector).

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::spell::Dictionary;
use crate::{Document, Token, TokenKind};

/// Languages that Harper can detect.
///
/// Based on Grammarly's supported language set (18 languages) plus
/// additional common languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Language {
    Arabic,
    Chinese,
    Dutch,
    English,
    French,
    German,
    Hindi,
    Indonesian,
    Italian,
    Japanese,
    Korean,
    Polish,
    Portuguese,
    Russian,
    Spanish,
    Swedish,
    Turkish,
    Ukrainian,
    Vietnamese,
    /// Unable to determine the language.
    Unknown,
}

impl Language {
    /// All detectable languages (excluding Unknown).
    pub const ALL: &[Language] = &[
        Language::Arabic,
        Language::Chinese,
        Language::Dutch,
        Language::English,
        Language::French,
        Language::German,
        Language::Hindi,
        Language::Indonesian,
        Language::Italian,
        Language::Japanese,
        Language::Korean,
        Language::Polish,
        Language::Portuguese,
        Language::Russian,
        Language::Spanish,
        Language::Swedish,
        Language::Turkish,
        Language::Ukrainian,
        Language::Vietnamese,
    ];

    /// Human-readable name.
    pub fn name(&self) -> &'static str {
        match self {
            Language::Arabic => "Arabic",
            Language::Chinese => "Chinese",
            Language::Dutch => "Dutch",
            Language::English => "English",
            Language::French => "French",
            Language::German => "German",
            Language::Hindi => "Hindi",
            Language::Indonesian => "Indonesian",
            Language::Italian => "Italian",
            Language::Japanese => "Japanese",
            Language::Korean => "Korean",
            Language::Polish => "Polish",
            Language::Portuguese => "Portuguese",
            Language::Russian => "Russian",
            Language::Spanish => "Spanish",
            Language::Swedish => "Swedish",
            Language::Turkish => "Turkish",
            Language::Ukrainian => "Ukrainian",
            Language::Vietnamese => "Vietnamese",
            Language::Unknown => "Unknown",
        }
    }

    /// ISO 639-1 two-letter code.
    pub fn iso_code(&self) -> &'static str {
        match self {
            Language::Arabic => "ar",
            Language::Chinese => "zh",
            Language::Dutch => "nl",
            Language::English => "en",
            Language::French => "fr",
            Language::German => "de",
            Language::Hindi => "hi",
            Language::Indonesian => "id",
            Language::Italian => "it",
            Language::Japanese => "ja",
            Language::Korean => "ko",
            Language::Polish => "pl",
            Language::Portuguese => "pt",
            Language::Russian => "ru",
            Language::Spanish => "es",
            Language::Swedish => "sv",
            Language::Turkish => "tr",
            Language::Ukrainian => "uk",
            Language::Vietnamese => "vi",
            Language::Unknown => "",
        }
    }

    /// Estimated confidence threshold above which a detection is considered reliable.
    pub fn confidence_threshold(&self) -> f64 {
        0.15
    }
}

/// Result of language detection with a confidence score.
#[derive(Debug, Clone)]
pub struct LanguageDetection {
    pub language: Language,
    /// Confidence score (0.0 to 1.0, higher = more confident).
    pub confidence: f64,
}

// ---------------------------------------------------------------------------
// Original English-only detection (backward compatible)
// ---------------------------------------------------------------------------

/// Check if the contents of the document are likely intended to represent
/// English.
pub fn is_doc_likely_english(doc: &Document, dict: &impl Dictionary) -> bool {
    is_likely_english(doc.get_tokens(), doc.get_source(), dict)
}

/// Check if given tokens are likely intended to represent English.
pub fn is_likely_english(toks: &[Token], source: &[char], dict: &impl Dictionary) -> bool {
    let mut total_words = 0;
    let mut valid_words = 0;
    let mut punctuation = 0;
    let mut unlintable = 0;

    for token in toks {
        match token.kind {
            TokenKind::Word(_) => {
                total_words += 1;

                let word_content = token.get_ch(source);
                if dict.contains_word(word_content) {
                    valid_words += 1;
                }
            }
            TokenKind::Punctuation(_) => punctuation += 1,
            TokenKind::Unlintable => unlintable += 1,
            _ => (),
        }
    }

    if total_words <= 7 && total_words - valid_words > 0 {
        return false;
    }

    if unlintable > valid_words {
        return false;
    }

    if (punctuation as f32 * 1.25) > valid_words as f32 {
        return false;
    }

    if (valid_words as f64 / total_words as f64) < 0.7 {
        return false;
    }

    true
}

// ---------------------------------------------------------------------------
// Multi-language detection via trigram profiles
// ---------------------------------------------------------------------------

/// Detect the language of a document using trigram profiling.
///
/// Returns `Language::English` as a safe default when the text is too short
/// or no language can be determined with confidence.
pub fn detect_language(text: &str) -> LanguageDetection {
    let profile = build_trigram_profile(text);

    let mut best_lang = Language::English;
    let mut best_score = 0.0f64;

    for &lang in Language::ALL {
        let ref_profile = reference_trigrams(lang);
        let score = cosine_similarity(&profile, &ref_profile);

        if score > best_score {
            best_score = score;
            best_lang = lang;
        }
    }

    // Normalize confidence: typical cosine similarity for correct detection
    // is around 0.3-0.6. Scale to 0.0-1.0 range.
    let confidence = (best_score * 2.5).min(1.0);

    // If text is too short or confidence too low, default to English
    if text.chars().filter(|c| c.is_alphabetic()).count() < 8 || confidence < 0.12 {
        return LanguageDetection {
            language: Language::English,
            confidence,
        };
    }

    LanguageDetection {
        language: best_lang,
        confidence,
    }
}

/// Detect the language of a `Document` using trigram profiling.
pub fn detect_doc_language(doc: &Document) -> LanguageDetection {
    detect_language(&doc.get_full_string())
}

/// Build a trigram frequency map from text, ignoring case and non-alphabetic chars.
fn build_trigram_profile(text: &str) -> Vec<(String, f64)> {
    let cleaned: Vec<char> = text
        .chars()
        .filter(|c| c.is_alphabetic())
        .flat_map(|c| c.to_lowercase())
        .collect();

    if cleaned.len() < 3 {
        return Vec::new();
    }

    let mut trigram_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();

    for window in cleaned.windows(3) {
        let trigram: String = window.iter().collect();
        *trigram_counts.entry(trigram).or_default() += 1;
    }

    let total: usize = trigram_counts.values().sum();
    let total_f = total as f64;

    let mut profile: Vec<(String, f64)> = trigram_counts
        .into_iter()
        .map(|(k, v)| (k, v as f64 / total_f))
        .collect();

    profile.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
    profile.truncate(300);

    profile
}

/// Cosine similarity between two trigram profiles.
fn cosine_similarity(a: &[(String, f64)], b: &[(String, f64)]) -> f64 {
    let b_map: std::collections::HashMap<&str, f64> =
        b.iter().map(|(k, v)| (k.as_str(), *v)).collect();

    let mut dot = 0.0;
    let mut norm_a = 0.0;

    for (trigram, freq_a) in a {
        norm_a += freq_a * freq_a;
        if let Some(freq_b) = b_map.get(trigram.as_str()) {
            dot += freq_a * freq_b;
        }
    }

    let norm_b: f64 = b.iter().map(|(_, v)| v * v).sum();

    let denom = (norm_a * norm_b).sqrt();
    if denom < 1e-10 {
        return 0.0;
    }

    dot / denom
}

/// Highly distinctive character trigrams for each language.
///
/// These are selected based on high frequency in typical texts of each language.
fn reference_trigrams(lang: Language) -> Vec<(String, f64)> {
    let raw = match lang {
        Language::English => &[
            ("the", 3.5), ("ing", 1.8), ("and", 1.6), ("ion", 1.5), ("tio", 1.3),
            ("ent", 1.3), ("hat", 1.2), ("tha", 1.2), ("ere", 1.1), ("for", 1.1),
            ("her", 1.0), ("ter", 1.0), ("ver", 0.9), ("ati", 0.9), ("thi", 0.9),
            ("one", 0.9), ("all", 0.9), ("out", 0.8), ("pro", 0.8), ("rea", 0.8),
            ("ith", 0.8), ("ome", 0.8), ("ave", 0.8), ("ess", 0.8), ("men", 0.8),
            ("ure", 0.8), ("you", 0.8), ("not", 0.7), ("are", 0.7), ("can", 0.7),
        ][..],
        Language::Spanish => &[
            ("que", 3.5), ("ent", 2.5), ("ion", 2.4), ("ela", 2.2), ("del", 2.1),
            ("los", 2.0), ("est", 1.9), ("ado", 1.8), ("aci", 1.8), ("ien", 1.7),
            ("nte", 1.7), ("las", 1.6), ("ara", 1.6), ("por", 1.6), ("con", 1.6),
            ("res", 1.5), ("sta", 1.5), ("dad", 1.5), ("com", 1.5), ("par", 1.4),
            ("una", 1.4), ("des", 1.4), ("men", 1.4), ("ica", 1.3), ("nte", 1.3),
            ("ida", 1.3), ("pre", 1.3), ("odo", 1.2), ("tra", 1.2), ("ant", 1.2),
        ][..],
        Language::French => &[
            ("ent", 3.8), ("les", 2.5), ("ion", 2.3), ("des", 2.2), ("que", 2.1),
            ("tio", 2.0), ("men", 1.9), ("our", 1.8), ("ant", 1.8), ("eme", 1.7),
            ("lle", 1.6), ("dai", 1.5), ("ans", 1.5), ("res", 1.5), ("ati", 1.5),
            ("son", 1.4), ("eur", 1.4), ("ais", 1.4), ("con", 1.3), ("dan", 1.3),
            ("par", 1.3), ("tre", 1.3), ("tou", 1.2), ("est", 1.2), ("com", 1.2),
            ("nou", 1.2), ("ell", 1.2), ("eta", 1.1), ("ont", 1.1), ("sur", 1.1),
        ][..],
        Language::German => &[
            ("sch", 3.5), ("ein", 3.0), ("der", 2.8), ("ich", 2.5), ("und", 2.3),
            ("che", 2.3), ("die", 2.2), ("ung", 2.1), ("den", 2.0), ("ten", 1.9),
            ("cht", 1.9), ("gen", 1.8), ("mit", 1.7), ("hen", 1.6), ("lic", 1.5),
            ("ver", 1.5), ("auf", 1.5), ("das", 1.5), ("ist", 1.4), ("nen", 1.4),
            ("eit", 1.4), ("ach", 1.3), ("ter", 1.3), ("ber", 1.3), ("ers", 1.2),
            ("ann", 1.2), ("aus", 1.2), ("ben", 1.1), ("rei", 1.1), ("wie", 1.1),
        ][..],
        Language::Italian => &[
            ("che", 3.0), ("ion", 2.8), ("ent", 2.5), ("del", 2.3), ("ell", 2.2),
            ("one", 2.1), ("son", 2.0), ("are", 1.9), ("per", 1.9), ("ere", 1.8),
            ("ato", 1.8), ("con", 1.7), ("men", 1.7), ("ita", 1.6), ("ant", 1.6),
            ("ire", 1.5), ("est", 1.5), ("raz", 1.4), ("ico", 1.4), ("sta", 1.4),
            ("all", 1.3), ("azi", 1.3), ("end", 1.3), ("tra", 1.2), ("pre", 1.2),
            ("com", 1.2), ("nos", 1.2), ("ria", 1.1), ("qua", 1.1), ("dis", 1.1),
        ][..],
        Language::Portuguese => &[
            ("ent", 3.0), ("que", 2.8), ("ao", 2.5), ("com", 2.3), ("nte", 2.2),
            ("ado", 2.1), ("ara", 2.0), ("sta", 1.9), ("oes", 1.9), ("men", 1.8),
            ("dos", 1.8), ("con", 1.7), ("ndo", 1.7), ("est", 1.6), ("des", 1.6),
            ("res", 1.5), ("par", 1.5), ("nao", 1.4), ("por", 1.4), ("ida", 1.4),
            ("ica", 1.3), ("pre", 1.3), ("enh", 1.3), ("uma", 1.2), ("ass", 1.2),
            ("ist", 1.2), ("cia", 1.2), ("tra", 1.1), ("ver", 1.1), ("ade", 1.1),
        ][..],
        Language::Dutch => &[
            ("en", 4.5), ("de", 3.2), ("het", 2.8), ("een", 2.5), ("van", 2.3),
            ("aan", 2.0), ("den", 1.9), ("niet", 1.8), ("oor", 1.8), ("ede", 1.7),
            ("ijn", 1.6), ("met", 1.6), ("gen", 1.5), ("ver", 1.5), ("ten", 1.4),
            ("lee", 1.4), ("eid", 1.4), ("ing", 1.4), ("ste", 1.3), ("erl", 1.3),
            ("der", 1.3), ("dat", 1.3), ("aar", 1.2), ("ken", 1.2), ("maa", 1.2),
            ("ech", 1.2), ("and", 1.1), ("die", 1.1), ("men", 1.1), ("ond", 1.1),
        ][..],
        Language::Russian => &[
            ("ого", 2.5), ("ств", 2.3), ("ние", 2.2), ("ост", 2.1), ("при", 2.0),
            ("что", 1.9), ("это", 1.8), ("ени", 1.8), ("ски", 1.7), ("ает", 1.6),
            ("про", 1.6), ("ние", 1.5), ("ето", 1.5), ("вно", 1.4), ("али", 1.4),
            ("тор", 1.4), ("ени", 1.3), ("его", 1.3), ("льн", 1.3), ("еск", 1.2),
            ("ест", 1.2), ("пол", 1.2), ("тов", 1.2), ("ком", 1.1), ("ние", 1.1),
            ("ани", 1.1), ("тел", 1.1), ("сть", 1.0), ("для", 1.0), ("раз", 1.0),
        ][..],
        Language::Polish => &[
            ("nie", 3.5), ("prz", 2.8), ("ego", 2.5), ("ani", 2.3), ("pow", 2.1),
            ("owi", 2.0), ("rzy", 1.9), ("eni", 1.9), ("stw", 1.8), ("iej", 1.8),
            ("czn", 1.7), ("owa", 1.7), ("est", 1.6), ("ieg", 1.5), ("ska", 1.5),
            ("czy", 1.4), ("rze", 1.4), ("ega", 1.3), ("ość", 1.3), ("zym", 1.3),
            ("któ", 1.2), ("szy", 1.2), ("acz", 1.2), ("ien", 1.1), ("now", 1.1),
            ("szc", 1.1), ("ods", 1.1), ("ego", 1.0), ("ywa", 1.0), ("nej", 1.0),
        ][..],
        Language::Japanese => &[
            ("ます", 3.0), ("です", 2.8), ("した", 2.5), ("こと", 2.3), ("して", 2.2),
            ("いう", 2.0), ("ない", 1.9), ("いる", 1.8), ("ある", 1.8), ("この", 1.7),
            ("られ", 1.6), ("もの", 1.6), ("よう", 1.5), ("から", 1.5), ("ため", 1.4),
            ("それ", 1.4), ("など", 1.3), ("まで", 1.3), ("これ", 1.2), ("でも", 1.2),
            ("った", 1.2), ("って", 1.1), ("たら", 1.1), ("日本", 1.0), ("人", 0.9),
            ("一", 0.9), ("思", 0.8), ("時", 0.8), ("今", 0.8), ("方", 0.8),
        ][..],
        Language::Korean => &[
            ("니다", 3.5), ("있습", 3.0), ("하는", 2.8), ("그리", 2.5), ("이에", 2.3),
            ("에서", 2.1), ("으로", 2.0), ("것입", 1.9), ("사람", 1.8), ("모든", 1.7),
            ("을수", 1.6), ("한국", 1.6), ("때문", 1.5), ("들이", 1.5), ("있다", 1.4),
            ("하지", 1.4), ("그것", 1.3), ("않습", 1.3), ("들은", 1.2), ("었습", 1.2),
            ("자신", 1.1), ("했습", 1.1), ("서울", 1.0), ("아니", 1.0), ("우리", 0.9),
            ("시작", 0.9), ("생각", 0.9), ("대해", 0.8), ("하고", 0.8), ("런데", 0.8),
        ][..],
        Language::Chinese => &[
            ("我们", 3.2), ("一个", 2.8), ("不是", 2.5), ("可以", 2.3), ("什么", 2.2),
            ("他们", 2.0), ("自己", 1.9), ("没有", 1.9), ("问题", 1.8), ("这个", 1.7),
            ("工作", 1.6), ("这样", 1.6), ("如何", 1.5), ("公司", 1.5), ("因为", 1.4),
            ("所以", 1.4), ("而且", 1.3), ("如果", 1.3), ("已经", 1.2), ("还是", 1.2),
            ("时间", 1.2), ("可能", 1.1), ("发展", 1.1), ("使用", 1.1), ("管理", 1.0),
            ("通过", 1.0), ("系统", 0.9), ("产品", 0.9), ("中国", 0.9), ("需要", 0.9),
        ][..],
        Language::Turkish => &[
            ("bir", 3.5), ("ler", 3.2), ("ara", 2.8), ("erl", 2.5), ("ari", 2.3),
            ("ma", 2.5), ("ana", 2.1), ("ili", 2.0), ("tar", 1.9), ("mes", 1.8),
            ("tir", 1.7), ("ede", 1.7), ("ind", 1.6), ("lma", 1.6), ("nma", 1.5),
            ("yan", 1.5), ("lik", 1.4), ("sun", 1.4), ("ece", 1.3), ("ici", 1.3),
            ("yor", 1.2), ("dur", 1.2), ("ama", 1.2), ("kan", 1.1), ("mek", 1.1),
            ("ilm", 1.1), ("edi", 1.0), ("eye", 1.0), ("aca", 0.9), ("mad", 0.9),
        ][..],
        Language::Vietnamese => &[
            ("ngư", 3.5), ("của", 3.2), ("nhữ", 3.0), ("khô", 2.8), ("đượ", 2.5),
            ("một", 2.3), ("với", 2.1), ("các", 2.0), ("nhâ", 1.9), ("hoặ", 1.8),
            ("qua", 1.7), ("này", 1.7), ("trê", 1.6), ("việ", 1.6), ("gì", 1.5),
            ("ều", 1.5), ("vào", 1.4), ("phá", 1.3), ("tron", 1.3), ("thàn", 1.2),
            ("thể", 1.2), ("đến", 1.1), ("tại", 1.1), ("cũn", 1.1), ("làm", 1.0),
            ("sau", 1.0), ("như", 0.9), ("sinh", 0.9), ("thự", 0.9), ("xã", 0.8),
        ][..],
        Language::Swedish => &[
            ("en", 4.0), ("ar", 3.2), ("att", 3.0), ("det", 2.8), ("om", 2.5),
            ("med", 2.3), ("and", 2.1), ("era", 2.0), ("för", 2.0), ("har", 1.9),
            ("lig", 1.8), ("nde", 1.8), ("ett", 1.7), ("ska", 1.7), ("ing", 1.6),
            ("nte", 1.6), ("men", 1.5), ("till", 1.5), ("ade", 1.4), ("het", 1.4),
            ("som", 1.4), ("ten", 1.3), ("öra", 1.3), ("nan", 1.2), ("lla", 1.2),
            ("gen", 1.2), ("ste", 1.1), ("åde", 1.1), ("ten", 1.0), ("fra", 1.0),
        ][..],
        Language::Indonesian => &[
            ("ang", 4.0), ("men", 3.5), ("kan", 3.2), ("yan", 3.0), ("eng", 2.5),
            ("dan", 2.3), ("per", 2.1), ("ata", 2.0), ("ber", 1.9), ("nan", 1.8),
            ("era", 1.7), ("ada", 1.7), ("aha", 1.6), ("nda", 1.6), ("deng", 1.5),
            ("eng", 1.5), ("sia", 1.4), ("tid", 1.4), ("dal", 1.3), ("mem", 1.3),
            ("pen", 1.2), ("aka", 1.2), ("atu", 1.1), ("mas", 1.1), ("san", 1.1),
            ("lah", 1.0), ("ari", 1.0), ("era", 1.0), ("tan", 0.9), ("ind", 0.9),
        ][..],
        Language::Arabic => &[
            ("ال", 3.5), ("ية", 2.5), ("وال", 2.3), ("الم", 2.1), ("اني", 2.0),
            ("مما", 1.9), ("لكن", 1.8), ("قنا", 1.7), ("أن", 1.6), ("هذا", 1.6),
            ("تنا", 1.5), ("علي", 1.4), ("نفس", 1.4), ("طري", 1.3), ("قدر", 1.3),
            ("وقت", 1.2), ("مرة", 1.2), ("سنة", 1.1), ("كيف", 1.1), ("امة", 1.0),
            ("اكت", 0.9), ("جتم", 0.9), ("عمل", 0.9), ("امة", 0.8), ("قوا", 0.8),
            ("رفه", 0.8), ("مكن", 0.7), ("كنا", 0.7), ("الا", 0.7), ("ونة", 0.7),
        ][..],
        Language::Hindi => &[
            ("हैं", 3.0), ("कार", 2.5), ("ोंक", 2.3), ("में", 2.1), ("रना", 2.0),
            ("है", 1.9), ("ेकी", 1.8), ("और", 1.7), ("यों", 1.7), ("ता", 1.6),
            ("वार", 1.5), ("िका", 1.5), ("प्र", 1.4), ("िया", 1.4), ("सरे", 1.3),
            ("रीक", 1.3), ("ाओं", 1.2), ("्य", 1.2), ("काम", 1.1), ("लोग", 1.1),
            ("पनी", 1.1), ("किस", 1.0), ("भी", 1.0), ("सबस", 0.9), ("और", 0.9),
            ("ने", 0.8), ("ारत", 0.8), ("जाए", 0.7), ("होत", 0.7), ("नही", 0.7),
        ][..],
        Language::Ukrainian => &[
            ("ого", 2.5), ("ост", 2.3), ("іст", 2.2), ("ати", 2.1), ("них", 2.0),
            ("що", 1.9), ("аєт", 1.8), ("про", 1.8), ("льн", 1.7), ("ним", 1.6),
            ("ено", 1.6), ("ати", 1.5), ("аці", 1.5), ("ізн", 1.4), ("льс", 1.4),
            ("их", 1.3), ("ого", 1.3), ("існ", 1.3), ("ком", 1.2), ("ент", 1.2),
            ("еле", 1.2), ("кож", 1.1), ("ійс", 1.1), ("ого", 1.1), ("аль", 1.0),
            ("ної", 1.0), ("себ", 1.0), ("яки", 0.9), ("сел", 0.9), ("аль", 0.9),
        ][..],
        Language::Unknown => &[],
    };

    let total: f64 = raw.iter().map(|(_, v)| v).sum();
    raw.iter()
        .map(|(k, v)| (k.to_string(), v / total))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Document;
    use crate::spell::FstDictionary;

    // --- Original English-only tests ---

    fn assert_not_english(source: &'static str) {
        let dict = FstDictionary::curated();
        let doc = Document::new_plain_english(source, &dict);
        let is_likely_english = is_doc_likely_english(&doc, &dict);
        dbg!(source);
        assert!(!is_likely_english);
    }

    fn assert_english(source: &'static str) {
        let dict = FstDictionary::curated();
        let doc = Document::new_plain_english(source, &dict);
        let is_likely_english = is_doc_likely_english(&doc, &dict);
        dbg!(source);
        assert!(is_likely_english);
    }

    #[test]
    fn detects_spanish() {
        assert_not_english("Esto es español. Harper no debería marcarlo como inglés.");
    }

    #[test]
    fn detects_french() {
        assert_not_english(
            "C'est du français. Il ne devrait pas être marqué comme anglais par Harper.",
        );
    }

    #[test]
    fn detects_shebang() {
        assert_not_english("#! /bin/bash");
        assert_not_english("#! /usr/bin/fish");
    }

    #[test]
    fn detects_short_english() {
        assert_english("This is English!");
    }

    #[test]
    fn detects_english() {
        assert_english("This is perfectly valid English, evn if it has a cople typos.")
    }

    #[test]
    fn detects_expressive_english() {
        assert_english("Look above! That is real English! So is this: bippity bop!")
    }

    #[test]
    fn detects_python_fib() {
        assert_not_english(
            r"
def fibIter(n):
    if n < 2:
        return n
    fibPrev = 1
    fib = 1
    for _ in range(2, n):
        fibPrev, fib = fib, fib + fibPrev
    return fib
        ",
        );
    }

    #[test]
    fn mixed_french_english_park() {
        assert_not_english("Je voudrais promener au the park a huit heures with ma voisine");
    }

    #[test]
    fn mixed_french_english_drunk() {
        assert_not_english("Je ne suis pas drunk, je suis only ivre by you");
    }

    #[test]
    fn mixed_french_english_dress() {
        assert_not_english(
            "Je buy une robe nouveau chaque Tuesday, mais aujourd'hui, je don't have temps",
        );
    }

    #[test]
    fn english_motto() {
        assert_english("I have a simple motto in life");
    }

    // --- Multi-language detection tests ---

    #[test]
    fn detect_english_text() {
        let result = detect_language(
            "The quick brown fox jumps over the lazy dog. This is a simple English sentence.",
        );
        assert_eq!(result.language, Language::English);
        assert!(result.confidence > 0.1);
    }

    #[test]
    fn detect_spanish_text() {
        let result = detect_language(
            "El rápido zorro marrón salta sobre el perro perezoso. Esta es una frase en español.",
        );
        assert_eq!(result.language, Language::Spanish);
    }

    #[test]
    fn detect_french_text() {
        let result = detect_language(
            "Le renard brun rapide saute par-dessus le chien paresseux. C'est une phrase en français.",
        );
        assert_eq!(result.language, Language::French);
    }

    #[test]
    fn detect_german_text() {
        let result = detect_language(
            "Der schnelle braune Fuchs springt über den faulen Hund. Dies ist ein deutscher Satz.",
        );
        assert_eq!(result.language, Language::German);
    }

    #[test]
    fn detect_italian_text() {
        let result = detect_language(
            "La volpe marrone veloce salta sopra il cane pigro. Questa è una frase italiana.",
        );
        assert_eq!(result.language, Language::Italian);
    }

    #[test]
    fn detect_portuguese_text() {
        let result = detect_language(
            "A rápida raposa marrom salta sobre o cão preguiçoso. Esta é uma frase em português.",
        );
        assert_eq!(result.language, Language::Portuguese);
    }

    #[test]
    fn detect_dutch_text() {
        let result = detect_language(
            "De snelle bruine vos springt over de luie hond heen. Dit is een Nederlandse zin.",
        );
        assert_eq!(result.language, Language::Dutch);
    }

    #[test]
    fn detect_japanese_text() {
        let result = detect_language(
            "素早い茶色の狐が怠け者の犬を飛び越えます。これは日本語の文章です。今日はいい天気ですね。",
        );
        assert_eq!(result.language, Language::Japanese);
    }

    #[test]
    fn detect_korean_text() {
        let result = detect_language(
            "빠른 갈색 여우가 게으른 개를 뛰어넘습니다. 이것은 한국어 문장입니다. 오늘은 날씨가 좋습니다.",
        );
        assert_eq!(result.language, Language::Korean);
    }

    #[test]
    fn detect_chinese_text() {
        let result = detect_language(
            "快速的棕色狐狸跳过懒狗。这是一个中文句子。今天天气很好，我们一起去公园散步吧。",
        );
        assert_eq!(result.language, Language::Chinese);
    }

    #[test]
    fn detect_short_english() {
        let result = detect_language("Hello world! How are you today?");
        assert_eq!(result.language, Language::English);
    }

    #[test]
    fn detect_code_as_english() {
        // Very short code-like text should default to English
        let result = detect_language("#! /bin/bash");
        assert_eq!(result.language, Language::English);
    }
}
