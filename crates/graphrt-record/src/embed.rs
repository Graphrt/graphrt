//! Embedding calls, recorded and replayed.
//!
//! The vectors are written as plain JSON numbers, each as the shortest text
//! that reads back as the same `f32`, so a replay returns exactly the vectors
//! the real provider did. A node that is recorded whole (`knowledge-retrieval`)
//! has its embedding calls inside its answer, so they are not recorded again.

use std::sync::Arc;
use std::time::Instant;

use futures::future::BoxFuture;
use graphrt_rag::{CountedFuture, Embedder, RagError};
use serde_json::{Number, Value as Json, json};

use crate::format::{Kind, millis};
use crate::scope;
use crate::session::{Lookup, Mode, Session};

/// Wrap `built`, the embedder a config entry made, so its calls are recorded
/// and replayed.
///
/// `target` names the embedder (its name in the knowledge config) and `model`
/// the model as the config says it. Both come from the config, so a replay that
/// cannot build the embedder (no API key, no model files) is matched the same.
/// A replay or an `auto` run whose embedder could not be built gets a stand-in
/// that serves recorded calls only. A `record` run needs the real one: its
/// error comes back.
///
/// @throws RagError - the embedder could not be built and the session cannot stand in for it.
pub fn instrument_embedder(
    target: &str,
    model: &str,
    built: Result<Arc<dyn Embedder>, RagError>,
    session: &Arc<Session>,
) -> Result<Arc<dyn Embedder>, RagError> {
    let inner = match built {
        Ok(inner) => Some(inner),
        Err(error) if session.mode() == Mode::Record => return Err(error),
        Err(_) => None,
    };
    Ok(Arc::new(RecordingEmbedder {
        target: target.to_owned(),
        model: model.to_owned(),
        inner,
        session: Arc::clone(session),
    }))
}

#[derive(Debug)]
struct RecordingEmbedder {
    target: String,
    model: String,
    /// `None` when this run could not build the embedder: only recorded calls are served.
    inner: Option<Arc<dyn Embedder>>,
    session: Arc<Session>,
}

type Counted<T> = (T, Option<u64>);

impl RecordingEmbedder {
    async fn call<T>(
        &self,
        input: Json,
        live: impl FnOnce(Arc<dyn Embedder>) -> BoxFuture<'static, Result<Counted<Vec<Vec<f32>>>, RagError>>,
        one: impl FnOnce(Counted<Vec<Vec<f32>>>) -> Result<Counted<T>, RagError>,
    ) -> Result<Counted<T>, RagError> {
        let inner_of_whole = scope::inside_recorded_node();
        let node = scope::current();
        let node = node.as_deref();
        let mode = self.session.mode();
        if !inner_of_whole && mode.serves() {
            match self.session.lookup(Kind::Embedding, &self.target, node, &input) {
                Lookup::Hit(entry) => return one(decode(entry.output.as_ref())?),
                Lookup::Miss(message) if mode == Mode::Replay => {
                    return Err(RagError::Config(self.session.miss(message)));
                }
                Lookup::Miss(_) => {}
            }
        }
        let Some(inner) = &self.inner else {
            return Err(RagError::Config(format!(
                "replay: embedder `{}` cannot be built in this run, so a call the recording does not have cannot be made",
                self.target
            )));
        };
        let started = Instant::now();
        let answer = live(Arc::clone(inner)).await?;
        if !inner_of_whole {
            self.session
                .record_timed(Kind::Embedding, &self.target, node, &input, Ok(&encode(&answer)), millis(started))
                .map_err(|e| RagError::Config(e.to_string()))?;
        }
        one(answer)
    }

    fn documents_input(&self, texts: &[String]) -> Json {
        json!({"model": self.model, "texts": texts})
    }

    fn query_input(&self, text: &str) -> Json {
        json!({"model": self.model, "text": text})
    }
}

impl Embedder for RecordingEmbedder {
    fn model(&self) -> &str {
        self.inner.as_ref().map_or(self.model.as_str(), |inner| inner.model())
    }

    fn dimensions(&self) -> Option<usize> {
        self.inner.as_ref().and_then(|inner| inner.dimensions())
    }

    /// A replay costs nothing. A run that makes the call for real is as paid as the embedder.
    fn is_paid(&self) -> bool {
        self.inner.as_ref().is_some_and(|inner| inner.is_paid())
    }

    fn embed_documents<'a>(&'a self, texts: &'a [String]) -> BoxFuture<'a, Result<Vec<Vec<f32>>, RagError>> {
        Box::pin(async move { Ok(self.embed_documents_counted(texts).await?.0) })
    }

    fn embed_query<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<Vec<f32>, RagError>> {
        Box::pin(async move { Ok(self.embed_query_counted(text).await?.0) })
    }

    fn embed_documents_counted<'a>(&'a self, texts: &'a [String]) -> CountedFuture<'a, Vec<Vec<f32>>> {
        let owned = texts.to_vec();
        Box::pin(self.call(
            self.documents_input(texts),
            move |inner| Box::pin(async move { inner.embed_documents_counted(&owned).await }),
            Ok,
        ))
    }

    fn embed_query_counted<'a>(&'a self, text: &'a str) -> CountedFuture<'a, Vec<f32>> {
        let owned = text.to_owned();
        Box::pin(self.call(
            self.query_input(text),
            move |inner| {
                Box::pin(async move {
                    let (vector, tokens) = inner.embed_query_counted(&owned).await?;
                    Ok((vec![vector], tokens))
                })
            },
            |(mut vectors, tokens)| match (vectors.pop(), vectors.is_empty()) {
                (Some(vector), true) => Ok((vector, tokens)),
                _ => Err(RagError::Decode("replay: a recorded query embedding must hold exactly one vector".into())),
            },
        ))
    }
}

fn encode((vectors, tokens): &Counted<Vec<Vec<f32>>>) -> Json {
    let vectors: Vec<Json> = vectors
        .iter()
        .map(|vector| {
            Json::Array(
                vector
                    .iter()
                    .map(|value| {
                        // The shortest text of the f32, so the file stays small and reads back exactly.
                        let short = value.to_string().parse::<f64>().ok().and_then(Number::from_f64);
                        short.map_or(Json::Null, Json::Number)
                    })
                    .collect(),
            )
        })
        .collect();
    json!({"vectors": vectors, "tokens": tokens})
}

fn decode(output: Option<&Json>) -> Result<Counted<Vec<Vec<f32>>>, RagError> {
    let malformed = |why: &str| RagError::Decode(format!("replay: a recorded embedding call is malformed: {why}"));
    let output = output.ok_or_else(|| malformed("it has no output"))?;
    let rows = output.get("vectors").and_then(Json::as_array).ok_or_else(|| malformed("it has no `vectors`"))?;
    let mut vectors = Vec::with_capacity(rows.len());
    for row in rows {
        let row = row.as_array().ok_or_else(|| malformed("a vector is not a list"))?;
        let mut vector = Vec::with_capacity(row.len());
        for value in row {
            let number = value.as_f64().ok_or_else(|| malformed("a vector holds something other than numbers"))?;
            #[allow(clippy::cast_possible_truncation)]
            vector.push(number as f32);
        }
        vectors.push(vector);
    }
    Ok((vectors, output.get("tokens").and_then(Json::as_u64)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn vectors_read_back_as_the_same_floats_in_short_text() {
        let vectors = vec![vec![0.1_f32, -0.333_333_34, 1.0e-7, 42.0], vec![]];
        let encoded = encode(&(vectors.clone(), Some(7)));
        assert_eq!(encoded["vectors"][0][0].to_string(), "0.1", "the shortest text of the f32");
        let (decoded, tokens) = decode(Some(&encoded)).unwrap();
        assert_eq!(decoded, vectors);
        assert_eq!(tokens, Some(7));
        assert!(decode(Some(&json!({"vectors": [["x"]]}))).is_err());
        assert!(decode(None).is_err());
    }
}
