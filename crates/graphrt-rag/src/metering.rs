//! What the embedding calls of one node cost: priced at the providers file's
//! `input_per_million` of the embedding model, checked against the run's cost
//! budget before each call, and reported as the node's `usage.cost_micros`.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use futures::future::BoxFuture;
use graphrt_core::event::Usage;
use graphrt_core::node::{NodeContext, NodeError, NodeOutput};

use crate::error::RagError;
use crate::types::Embedder;

/// The price of an embedding model per million input tokens, in the price
/// unit of the providers file: `(provider, model)` to its `input_per_million`,
/// `None` when it has no price.
pub type EmbeddingPriceFn = dyn Fn(&str, &str) -> Option<f64> + Send + Sync;

/// The embedding prices a [`crate::KnowledgeBase`] charges with (see
/// [`crate::KnowledgeBase::set_embedding_prices`]).
#[derive(Clone)]
pub struct EmbeddingPrices(Arc<EmbeddingPriceFn>);

impl EmbeddingPrices {
    pub fn new(price: impl Fn(&str, &str) -> Option<f64> + Send + Sync + 'static) -> Self {
        Self(Arc::new(price))
    }

    /// The `input_per_million` price of `model` at `provider`.
    pub fn price(&self, provider: &str, model: &str) -> Option<f64> {
        (self.0)(provider, model)
    }
}

impl fmt::Debug for EmbeddingPrices {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EmbeddingPrices")
    }
}

/// What a node's embedding calls used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmbeddingUsage {
    /// Input tokens, as the provider counted them, else estimated at four
    /// characters a token.
    pub tokens: u64,
    /// Their cost in micro units of the providers file's price unit.
    pub cost_micros: u64,
}

/// Counts the embedding calls of one node and refuses a call the run's cost
/// budget does not afford.
#[derive(Debug)]
pub struct EmbeddingMeter {
    /// What the run's cost budget left when the node started, `None` without one.
    remaining_micros: Option<u64>,
    used: Mutex<EmbeddingUsage>,
}

impl EmbeddingMeter {
    /// A meter for a node whose run's cost budget leaves `remaining_micros`.
    pub fn new(remaining_micros: Option<u64>) -> Arc<Self> {
        Arc::new(Self { remaining_micros, used: Mutex::new(EmbeddingUsage::default()) })
    }

    /// Whether the run has a cost budget (an embedder without a price is then refused).
    pub fn is_limited(&self) -> bool {
        self.remaining_micros.is_some()
    }

    /// What the calls so far used.
    pub fn usage(&self) -> EmbeddingUsage {
        *self.used.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// @throws `RagError::LimitExceeded` when `cost` on top of what was used passes the budget.
    fn check(&self, cost: u64, model: &str) -> Result<(), RagError> {
        let Some(left) = self.remaining_micros else { return Ok(()) };
        let used = self.usage().cost_micros;
        let left = left.saturating_sub(used);
        if cost > left {
            return Err(RagError::LimitExceeded(format!(
                "the run's cost budget does not afford embedding with `{model}`: it costs about {cost} micro units \
                 and {left} are left"
            )));
        }
        Ok(())
    }

    fn add(&self, tokens: u64, cost_micros: u64) {
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        used.tokens = used.tokens.saturating_add(tokens);
        used.cost_micros = used.cost_micros.saturating_add(cost_micros);
    }
}

/// About how many tokens embedding `texts` takes: four characters a token, at
/// least one a text (providers such as Gemini do not report them).
pub(crate) fn estimate_tokens<'a>(texts: impl IntoIterator<Item = &'a str>) -> u64 {
    texts.into_iter().map(|text| u64::try_from(text.chars().count().div_ceil(4).max(1)).unwrap_or(u64::MAX)).sum()
}

/// The cost of `tokens` at `per_million` (the price unit per million tokens is
/// a micro unit per token).
fn cost_of(tokens: u64, per_million: f64) -> u64 {
    #[allow(clippy::cast_precision_loss)]
    let micros = tokens as f64 * per_million;
    if micros.is_finite() && micros > 0.0 {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let micros = micros.round().min(u64::MAX as f64) as u64;
        micros
    } else {
        0
    }
}

/// An embedder whose calls a meter counts at a price.
#[derive(Debug)]
pub(crate) struct MeteredEmbedder {
    inner: Arc<dyn Embedder>,
    per_million: f64,
    meter: Arc<EmbeddingMeter>,
}

impl MeteredEmbedder {
    pub(crate) fn new(inner: Arc<dyn Embedder>, per_million: f64, meter: Arc<EmbeddingMeter>) -> Self {
        Self { inner, per_million, meter }
    }

    /// Check the estimate of `texts` before the call, count what the call used after it.
    async fn metered<T>(&self, estimate: u64, call: crate::types::CountedFuture<'_, T>) -> Result<T, RagError> {
        self.meter.check(cost_of(estimate, self.per_million), self.inner.model())?;
        let (vectors, counted) = call.await?;
        let tokens = counted.unwrap_or(estimate);
        self.meter.add(tokens, cost_of(tokens, self.per_million));
        Ok(vectors)
    }
}

impl Embedder for MeteredEmbedder {
    fn model(&self) -> &str {
        self.inner.model()
    }

    fn dimensions(&self) -> Option<usize> {
        self.inner.dimensions()
    }

    fn embed_documents<'a>(&'a self, texts: &'a [String]) -> BoxFuture<'a, Result<Vec<Vec<f32>>, RagError>> {
        let estimate = estimate_tokens(texts.iter().map(String::as_str));
        Box::pin(self.metered(estimate, self.inner.embed_documents_counted(texts)))
    }

    fn embed_query<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<Vec<f32>, RagError>> {
        let estimate = estimate_tokens([text]);
        Box::pin(self.metered(estimate, self.inner.embed_query_counted(text)))
    }
}

/// The error of a node whose embedding failed: what it embedded before is
/// charged all the same, and a call the budget refused stops the run.
pub(crate) fn node_error(ctx: &NodeContext, meter: &EmbeddingMeter, error: RagError) -> NodeError {
    let spent = meter.usage().cost_micros;
    if spent > 0 {
        // A charge past the limit stops the run with its own error.
        let _limit_reached = ctx.charge(&Usage::default(), spent).is_err();
    }
    match (&error, ctx.budget()) {
        (RagError::LimitExceeded(why), Some(budget)) => budget.refuse(why.clone()),
        _ => NodeError::from(error),
    }
}

/// `output` with what the node's embedding cost as its usage (charged to the
/// run's budget when the node completes) and its tokens as `embedding_tokens`.
pub(crate) fn with_usage(mut output: NodeOutput, meter: &EmbeddingMeter) -> NodeOutput {
    let used = meter.usage();
    if used.tokens > 0 {
        output = output.meta("embedding_tokens", i64::try_from(used.tokens).unwrap_or(i64::MAX));
    }
    if used.cost_micros > 0 {
        output.usage = Some(Usage { cost_micros: used.cost_micros, ..Usage::default() });
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::HashEmbedder;

    #[test]
    fn tokens_are_estimated_at_four_characters() {
        assert_eq!(estimate_tokens(["abcd", "abcde", ""]), 1 + 2 + 1);
        assert_eq!(cost_of(1_000, 0.15), 150);
        assert_eq!(cost_of(3, 0.15), 0, "below half a micro unit");
        assert_eq!(cost_of(10, f64::NAN), 0);
    }

    #[tokio::test]
    async fn calls_are_counted_and_a_call_past_the_budget_is_refused() {
        let meter = EmbeddingMeter::new(Some(1_000));
        let embedder = MeteredEmbedder::new(Arc::new(HashEmbedder::new(8)), 100.0, Arc::clone(&meter));
        embedder.embed_documents(&["a".repeat(16), "b".repeat(8)]).await.unwrap();
        assert_eq!(meter.usage(), EmbeddingUsage { tokens: 6, cost_micros: 600 });
        embedder.embed_query("abcd").await.unwrap();
        assert_eq!(meter.usage(), EmbeddingUsage { tokens: 7, cost_micros: 700 });
        // 4 tokens cost 400, 300 are left.
        let err = embedder.embed_query(&"x".repeat(16)).await.unwrap_err();
        assert!(matches!(err, RagError::LimitExceeded(_)), "{err}");
        assert_eq!(meter.usage().cost_micros, 700, "a refused call costs nothing");

        let free = EmbeddingMeter::new(None);
        let embedder = MeteredEmbedder::new(Arc::new(HashEmbedder::new(8)), 100.0, Arc::clone(&free));
        embedder.embed_query(&"x".repeat(400)).await.unwrap();
        assert_eq!(free.usage(), EmbeddingUsage { tokens: 100, cost_micros: 10_000 });
    }
}
