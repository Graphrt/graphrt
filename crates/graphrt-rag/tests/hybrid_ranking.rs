//! Hybrid ranking regressions from real questions (graphrt-builder-desktop "Test retrieval").
//!
//! `fixtures/hybrid_ranking.json` holds the 23 passages of two fictional catering
//! documents (Indonesian and English) and, per question, the cosine similarity
//! between the question and every passage as measured once with OpenAI
//! `text-embedding-3-small`. Each case rebuilds vectors with exactly those cosines
//! (passage `i` = `c_i * q + sqrt(1 - c_i^2) * e_i`, all orthogonal to each other),
//! so the tests run offline while keyword search sees the real texts.
//!
//! Before keyword scores were shares of the question, the best keyword hit always
//! got the full keyword weight: a passage sharing only "the", "is" or "tidak" with
//! the question outranked the passage that answers it in the other language.
//!
//! `fixtures/hybrid_ranking_headings.json` holds the same two documents cut at
//! their plain-text headings (graphrt#203): 17 passages, one per section, so the
//! sections differ a lot in length. There a short passage sharing one word of a
//! longer question ("event" of "Can I get my money back if I call off the event a
//! week before?") outranked the section that answers it, until hybrid search
//! weighed keyword shares by how much of the question a passage contains
//! ([`graphrt_rag::KeywordScoring::Coordinated`]).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use futures::future::BoxFuture;
use graphrt_rag::{
    Embedder, HybridWeights, MemoryStore, RagError, RetrievalRequest, Retriever, StoreRetriever, StoredChunk,
    VectorStore,
};
use serde_json::Value;

const DATASET: &str = "catering";
/// The blend graphrt-builder-desktop uses for OpenAI embeddings.
const WEIGHTS: HybridWeights = HybridWeights { vector: 0.7, keyword: 0.3 };
/// "Passages per answer" by default.
const TOP_K: usize = 4;

/// Passages cut by size, as before graphrt#203.
const BY_SIZE: &str = include_str!("fixtures/hybrid_ranking.json");
/// Passages cut at headings, one per section.
const BY_HEADING: &str = include_str!("fixtures/hybrid_ranking_headings.json");

fn fixture(source: &str) -> Value {
    serde_json::from_str(source).unwrap()
}

/// Always returns the question's unit vector (axis 0).
#[derive(Debug)]
struct QuestionAxis {
    dimensions: usize,
}

impl QuestionAxis {
    fn vector(&self) -> Vec<f32> {
        let mut vector = vec![0.0; self.dimensions];
        vector[0] = 1.0;
        vector
    }
}

impl Embedder for QuestionAxis {
    fn model(&self) -> &str {
        "fixed-cosines"
    }

    fn embed_documents<'a>(&'a self, texts: &'a [String]) -> BoxFuture<'a, Result<Vec<Vec<f32>>, RagError>> {
        Box::pin(async move { Ok(texts.iter().map(|_| self.vector()).collect()) })
    }
}

struct Case {
    name: String,
    query: String,
    expected: Option<String>,
    retriever: StoreRetriever,
    texts: Vec<String>,
    cosines: Vec<f32>,
}

async fn case(name: &str) -> Case {
    case_in(BY_SIZE, name).await
}

fn case_names(source: &str) -> Vec<String> {
    fixture(source)["cases"].as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap().to_owned()).collect()
}

async fn case_in(source: &str, name: &str) -> Case {
    let fixture = fixture(source);
    let passages = fixture["passages"].as_array().unwrap();
    let case = fixture["cases"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap();
    let cosines: Vec<f32> = case["cosines"].as_array().unwrap().iter().map(|c| c.as_f64().unwrap() as f32).collect();
    let dimensions = passages.len() + 1;
    let store = Arc::new(MemoryStore::new());
    let mut chunks = Vec::new();
    let mut texts = Vec::new();
    for (index, (passage, cosine)) in passages.iter().zip(&cosines).enumerate() {
        let mut vector = vec![0.0; dimensions];
        vector[0] = *cosine;
        vector[index + 1] = (1.0 - cosine * cosine).max(0.0).sqrt();
        let text = passage["text"].as_str().unwrap().to_owned();
        texts.push(text.clone());
        chunks.push(StoredChunk {
            id: passage["id"].as_str().unwrap().to_owned(),
            dataset_id: DATASET.into(),
            document_id: format!("doc-{index}"),
            title: String::new(),
            content_hash: graphrt_rag::content_hash(DATASET, &text),
            text,
            metadata: serde_json::Map::new(),
            vector,
        });
    }
    store.upsert(chunks).await.unwrap();
    let retriever = StoreRetriever::new(store, Arc::new(QuestionAxis { dimensions }));
    Case {
        name: name.to_owned(),
        query: case["query"].as_str().unwrap().to_owned(),
        expected: case["expected_text"].as_str().map(str::to_owned),
        retriever,
        texts,
        cosines,
    }
}

impl Case {
    async fn ranked(&self, weights: HybridWeights) -> Vec<usize> {
        let request = RetrievalRequest::new(self.query.clone(), vec![DATASET.into()]).top_k(TOP_K).weights(weights);
        let hits = self.retriever.retrieve(&request).await.unwrap();
        hits.iter().map(|hit| hit.id.trim_start_matches('p').parse().unwrap()).collect()
    }

    fn best_by_meaning(&self) -> usize {
        (0..self.cosines.len()).max_by(|&a, &b| self.cosines[a].total_cmp(&self.cosines[b])).unwrap()
    }

    fn contains(&self, index: usize, text: &str) -> bool {
        self.texts[index].contains(text)
    }

    /// Whether the passage at `index` answers the question: it holds the expected
    /// text or, for questions without one, it is the best passage by meaning.
    fn answers(&self, index: usize) -> bool {
        match &self.expected {
            Some(text) => self.contains(index, text),
            None => index == self.best_by_meaning(),
        }
    }

    fn shown(&self, ranked: &[usize]) -> Vec<String> {
        ranked.iter().map(|&i| self.texts[i].chars().take(40).collect()).collect()
    }
}

async fn assert_first(name: &str, answer: &str) {
    let case = case(name).await;
    let ranked = case.ranked(WEIGHTS).await;
    let shown: Vec<String> = ranked.iter().map(|&i| case.texts[i].chars().take(60).collect()).collect();
    assert!(case.contains(ranked[0], answer), "{name}: expected the passage with {answer:?} first, got {shown:#?}");
}

#[tokio::test]
async fn english_question_finds_the_indonesian_cancellation_rules() {
    assert_first("cancellation_en", "Pembatalan dan pengembalian dana").await;
}

#[tokio::test]
async fn english_question_finds_the_indonesian_halal_certificate() {
    assert_first("halal_en", "sertifikat halal").await;
}

#[tokio::test]
async fn a_shared_tidak_gives_no_keyword_boost() {
    // "Bagaimana kalau rasanya tidak enak?": after stopwords only "rasanya enak" is
    // looked up, which no passage contains, so the order is the order by meaning.
    let case = case("complaint_id").await;
    let ranked = case.ranked(WEIGHTS).await;
    let by_meaning = case.ranked(HybridWeights { vector: 1.0, keyword: 0.0 }).await;
    assert_eq!(ranked, by_meaning);
    assert_eq!(ranked[0], case.best_by_meaning());
}

#[tokio::test]
async fn questions_that_already_worked_still_rank_the_answer_first() {
    assert_first("allergy_id", "kacang").await;
    assert_first("arrival_id", "tiba paling lambat 30 menit").await;
    assert_first("privacy_en", "phone numbers").await;
}

#[tokio::test]
async fn exact_words_still_lift_a_passage_that_matches_them() {
    // Keyword-only search keeps finding the passage that names the allergens.
    let case = case("allergy_id").await;
    let ranked = case.ranked(HybridWeights { vector: 0.0, keyword: 1.0 }).await;
    assert!(case.contains(ranked[0], "kacang"), "{}", case.texts[ranked[0]]);
}

#[tokio::test]
async fn one_shared_word_of_a_short_section_does_not_outrank_the_answer() {
    // "event" is the only question word in "6. Payment" (37 words, the sections
    // average 66). As a plain share it added 0.044 to that section, as much as
    // the 0.063 cosine lead of "1. Pembatalan dan pengembalian dana" was worth.
    let case = case_in(BY_HEADING, "cancellation_en").await;
    let ranked = case.ranked(WEIGHTS).await;
    assert!(case.contains(ranked[0], "1. Pembatalan dan pengembalian dana"), "{:#?}", case.shown(&ranked));
}

#[tokio::test]
async fn every_question_on_heading_sections_ranks_its_answer_first() {
    for name in case_names(BY_HEADING) {
        let case = case_in(BY_HEADING, &name).await;
        let ranked = case.ranked(WEIGHTS).await;
        assert!(case.answers(ranked[0]), "{}: {:?} got {:#?}", case.name, case.expected, case.shown(&ranked));
    }
}

#[tokio::test]
async fn hybrid_never_ranks_the_answer_below_where_meaning_alone_puts_it() {
    for source in [BY_SIZE, BY_HEADING] {
        for name in case_names(source) {
            let case = case_in(source, &name).await;
            let Some(by_meaning) =
                case.ranked(HybridWeights { vector: 1.0, keyword: 0.0 }).await.iter().position(|&i| case.answers(i))
            else {
                continue;
            };
            let ranked = case.ranked(WEIGHTS).await;
            let hybrid = ranked.iter().position(|&i| case.answers(i));
            assert!(
                hybrid.is_some_and(|rank| rank <= by_meaning),
                "{}: by meaning #{}, hybrid {:#?}",
                case.name,
                by_meaning + 1,
                case.shown(&ranked)
            );
        }
    }
}

#[tokio::test]
async fn keyword_only_search_on_heading_sections_is_unchanged() {
    // Keyword-only search ranks by the plain share: the section naming "kacang"
    // first, and the delivery section, which only shares "makan", after it.
    let case = case_in(BY_HEADING, "allergy_id").await;
    let ranked = case.ranked(HybridWeights { vector: 0.0, keyword: 1.0 }).await;
    let shown = case.shown(&ranked);
    assert!(case.contains(ranked[0], "Pasal 6 Alergi"), "{shown:#?}");
    assert!(case.contains(ranked[1], "Pasal 3 Pengiriman"), "{shown:#?}");
}
