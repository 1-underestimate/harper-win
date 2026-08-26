//! Dev probe: print the ranked spelling suggestions for sample misspellings,
//! along with the `common`/`derived_from`/apostrophe metadata for the top
//! candidates so ranking-signal tuning can be checked against real dictionary
//! data instead of guesswork.
use harper_core::spell::Dictionary;

fn main() {
    let dict = harper_core::spell::FstDictionary::curated();
    for word in [
        "didd", "dosnt", "beleive", "teh", "wroking", "helo", "im", "dont", "woudl", "thier",
    ] {
        let s = harper_core::spell::suggest_correct_spelling_str(word, 200, 2, &dict);
        println!("{word:>8} -> {:?}", &s[..s.len().min(6)]);

        let fuzzy = dict.fuzzy_match_str(word, 2, 200);
        for cand in s.iter().take(6) {
            let meta = dict.get_word_metadata_str(cand);
            let dist = fuzzy
                .iter()
                .find(|f| f.word.iter().collect::<String>().eq_ignore_ascii_case(cand))
                .map(|f| f.edit_distance);
            match meta {
                Some(m) => println!(
                    "         {cand:>10}: dist={dist:?} common={} derived_from={} apostrophized={} proper_noun={} pos_tag={:?}",
                    m.common,
                    m.derived_from.is_some(),
                    m.is_apostrophized(),
                    m.is_proper_noun(),
                    m.pos_tag
                ),
                None => println!("         {cand:>10}: dist={dist:?} <no metadata>"),
            }
        }
    }
}
