//! Stopwords: words too common to say anything about a question ("the", "is",
//! "yang", "tidak"). Keyword search drops them from the query, so a passage is
//! not ranked up for sharing only such words with the question.
//!
//! Only queries are filtered: the index keeps every word, so adding a language
//! or a word here needs no re-indexing. Lists are lower case, as produced by
//! [`crate::tokenize`]. To add a language, add a list and name it in
//! [`LANGUAGES`].

use crate::memory::tokenize;

/// English function words.
pub const ENGLISH: &[&str] = &[
    "a", "about", "after", "again", "all", "also", "am", "an", "and", "any", "are", "as", "at", "be", "been", "before",
    "being", "between", "both", "but", "by", "can", "could", "did", "do", "does", "doing", "down", "during", "each",
    "few", "for", "from", "further", "had", "has", "have", "having", "he", "her", "here", "hers", "him", "his", "how",
    "i", "if", "in", "into", "is", "it", "its", "just", "me", "more", "most", "my", "no", "nor", "not", "now", "of",
    "off", "on", "once", "only", "or", "other", "our", "ours", "out", "over", "own", "same", "she", "should", "so",
    "some", "such", "than", "that", "the", "their", "theirs", "them", "then", "there", "these", "they", "this",
    "those", "through", "to", "too", "under", "until", "up", "us", "very", "was", "we", "were", "what", "when",
    "where", "which", "while", "who", "whom", "why", "will", "with", "would", "you", "your", "yours",
];

/// Indonesian function words.
#[rustfmt::skip]
pub const INDONESIAN: &[&str] = &[
    "ada", "adalah", "agar", "akan", "aku", "anda", "apa", "apakah", "atau", "bagaimana", "bagi", "bahwa",
    "beberapa", "belum", "berapa", "bila", "bisa", "bisakah", "boleh", "bukan", "dalam", "dan", "dari", "dengan",
    "di", "dia", "dong", "harus", "hanya", "ini", "itu", "jadi", "jika", "juga", "kalau", "kami", "kamu", "kan",
    "kapan", "ke", "kenapa", "ketika", "kita", "lagi", "lah", "maka", "mana", "masih", "mau", "mengapa", "mereka",
    "nya", "oleh", "pada", "para", "saat", "saja", "sama", "sangat", "saya", "sebelum", "sedang", "sesudah",
    "setelah", "siapa", "sudah", "supaya", "tapi", "tetapi", "tidak", "untuk", "yang", "ya",
];

/// The lists [`is_stopword`] consults.
pub const LANGUAGES: &[&[&str]] = &[ENGLISH, INDONESIAN];

/// Whether a lower-case token is a stopword in any of [`LANGUAGES`].
pub fn is_stopword(term: &str) -> bool {
    LANGUAGES.iter().any(|list| list.contains(&term))
}

/// The terms keyword search looks up for `query`: its tokens without stopwords.
/// A question made only of stopwords keeps them all, so it still finds something.
pub fn keyword_terms(query: &str) -> Vec<String> {
    let tokens = tokenize(query);
    let meaningful: Vec<String> = tokens.iter().filter(|term| !is_stopword(term)).cloned().collect();
    if meaningful.is_empty() { tokens } else { meaningful }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_english_and_indonesian_function_words() {
        assert_eq!(keyword_terms("Is the food permissible for Muslims?"), vec!["food", "permissible", "muslims"]);
        assert_eq!(keyword_terms("Bagaimana kalau rasanya tidak enak?"), vec!["rasanya", "enak"]);
    }

    #[test]
    fn a_question_of_only_stopwords_keeps_them() {
        assert_eq!(keyword_terms("What is it?"), vec!["what", "is", "it"]);
        assert!(keyword_terms("").is_empty());
    }

    #[test]
    fn lists_are_lower_case_and_free_of_duplicates() {
        for list in LANGUAGES {
            let mut seen = std::collections::HashSet::new();
            for word in *list {
                assert_eq!(*word, word.to_lowercase(), "{word}");
                assert_eq!(tokenize(word), vec![(*word).to_owned()], "{word} is one token");
                assert!(seen.insert(word), "{word} listed twice");
            }
        }
    }
}
