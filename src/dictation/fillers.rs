//! The rules follow Handy's filler removal (github.com/cjpais/Handy, src-tauri/src/audio_toolkit/text.rs, MIT):
//! a hesitation goes with its own comma or full stop, and a sentence start it held moves to the next word.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// Hesitations with any number of repeated letters: uh, uhm, um, erm, ehm, hm, mmm. Not "er", which is
/// also the ER, nor "mm", which is also millimetres, nor "ah" or "oh", which often carry meaning.
static FILLER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:u+h+m*|u+m+|e+r+m+|e+h+m+|h+m+|m{3,})\b").expect("valid pattern"));

/// Second words of spoken pairs that mean something: "uh huh", "uh oh", "mm hmm".
const PAIRED: [&str; 4] = ["huh", "oh", "mm", "mhm"];

pub fn remove(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text.to_owned();
    while let Some(m) = FILLER.find_iter(&rest).map(|m| m.range()).find(|r| is_hesitation(&rest, r.clone())) {
        out.push_str(&rest[..m.start]);
        out.truncate(out.trim_end().len());
        let after = &rest[m.end..];
        let punct = &after[..after.find(|c| !matches!(c, ',' | '.' | '!' | '?' | '…')).unwrap_or(after.len())];
        // "going to, um." keeps its sentence end: "going to."
        if !out.is_empty() && ends_sentence(punct) && !ends_sentence(&out) {
            out.truncate(out.trim_end_matches([',', ';', ':']).len());
            out.push_str(punct);
        }
        let mut next = after[punct.len()..].trim_start().to_owned();
        if !next.is_empty() {
            if out.is_empty() || ends_sentence(&out) {
                capitalize(&mut next);
            }
            if !out.is_empty() {
                out.push(' ');
            }
        }
        rest = next;
    }
    out.push_str(&rest);
    out
}

/// A match is a hesitation unless it is an acronym (all capitals), part of a hyphenated or quoted word
/// ("uh-oh", "mm-hmm"), or half of a spoken pair ("uh huh", "mm hmm").
fn is_hesitation(text: &str, m: Range<usize>) -> bool {
    let (before, word, after) = (&text[..m.start], &text[m.clone()], &text[m.end..]);
    let joined = |c: Option<char>| matches!(c, Some('-' | '\'' | '’'));
    let paired = |w: Option<&str>| {
        w.is_some_and(|w| PAIRED.contains(&w.trim_matches(|c: char| !c.is_alphabetic()).to_lowercase().as_str()))
    };
    !word.chars().all(char::is_uppercase)
        && !joined(before.chars().next_back())
        && !joined(after.chars().next())
        && !(after.starts_with(char::is_whitespace) && paired(after.split_whitespace().next()))
        && !(before.ends_with(char::is_whitespace) && paired(before.split_whitespace().next_back()))
}

/// Not an ellipsis, after which a sentence goes on.
fn ends_sentence(s: &str) -> bool {
    s.ends_with(['!', '?']) || (s.ends_with('.') && !s.ends_with(".."))
}

/// Capitalises the first word, unless it already has a capital ("iPhone").
fn capitalize(s: &mut String) {
    let word = s.split(|c: char| !c.is_alphabetic()).next().unwrap_or_default();
    if let Some(first) = word.chars().next().filter(|_| !word.chars().any(char::is_uppercase)) {
        s.replace_range(..first.len_utf8(), &first.to_uppercase().to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::remove;

    fn cleans(cases: &[(&str, &str)]) {
        for (input, output) in cases {
            assert_eq!(remove(input), *output, "input: {input}");
        }
    }

    fn keeps(cases: &[&str]) {
        for c in cases {
            assert_eq!(remove(c), *c);
        }
    }

    #[test]
    fn real_dictations() {
        cleans(&[
            ("Uh, is there a better model to use", "Is there a better model to use"),
            ("with Vipe Typer, uh, like the moment", "with Vipe Typer, like the moment"),
            ("Hey, is this working? Um, is this the way to go?", "Hey, is this working? Is this the way to go?"),
            ("Um. Okay. Back to the design.", "Okay. Back to the design."),
            ("the latest version? Uh, if there is no reason not to.", "the latest version? If there is no reason not to."),
        ]);
    }

    #[test]
    fn a_hesitation_takes_its_own_comma_and_leaves_the_one_before() {
        cleans(&[
            ("So uhm I was thinking uh about this", "So I was thinking about this"),
            ("He said, um, not today.", "He said, not today."),
            ("um I think um this is good", "I think this is good"),
            ("I think... uh... yes", "I think... yes"),
        ]);
    }

    #[test]
    fn a_sentence_keeps_its_end() {
        cleans(&[
            ("I was going to, um.", "I was going to."),
            ("Did it work, uh?", "Did it work?"),
            ("That works. Um, let me check.", "That works. Let me check."),
            ("That works. Um. Let me check.", "That works. Let me check."),
            ("Well, uh, I think, uh. That's right", "Well, I think. That's right"),
        ]);
    }

    #[test]
    fn the_next_word_is_capitalised_only_at_a_sentence_start() {
        cleans(&[
            ("Um, so I think we should ship it.", "So I think we should ship it."),
            ("uh, the build works", "The build works"),
            ("Uh, iPhone sales are up.", "iPhone sales are up."),
            ("Uh, 3 tests failed.", "3 tests failed."),
            ("It works, um, mostly.", "It works, mostly."),
        ]);
    }

    #[test]
    fn every_spelling_of_a_hesitation_is_removed() {
        cleans(&[
            ("Ummm, uhh, hmm, erm, ehm, mmm, okay.", "Okay."),
            ("Uhm, Hmmm, UHm, fine", "Fine"),
            ("Um.", ""),
            ("uh, um", ""),
        ]);
    }

    #[test]
    fn words_containing_a_hesitation_are_kept() {
        keeps(&["The umbrella, the human and the drum hummed.", "Hummus for Uhura and Ahmed, the hmong umpire."]);
    }

    #[test]
    fn acronyms_and_units_are_kept() {
        keeps(&["Take him to the ER now.", "UM won the game.", "The HMM model fits.", "The screw is 5 mm long."]);
    }

    #[test]
    fn meaningful_interjections_are_kept() {
        keeps(&["Uh-oh, that broke.", "Uh-huh, sure.", "Mm-hmm, right.", "Uh huh, sure.", "Uh oh, again.", "Mm hmm, yes."]);
        keeps(&["Ah, okay. Oh, I see. Er, no."]);
    }

    #[test]
    fn other_languages_are_kept_and_only_the_english_hesitation_goes() {
        keeps(&["Καλημέρα σας, τι θα κάνουμε σήμερα;"]);
        cleans(&[("Ναι, um, εντάξει.", "Ναι, εντάξει.")]);
    }
}
