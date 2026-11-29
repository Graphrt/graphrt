- Hybrid knowledge search ranks by meaning first when the question's words are
  not in a passage. The keyword part of a hybrid score is now the share of the
  question a passage matches: its BM25 score divided by the sum of the query
  terms' IDF. Before, it was divided by the best keyword hit, which therefore
  always got the full keyword weight. A passage sharing only one word with a
  long question now adds little, so an English question finds the Indonesian
  passage that answers it instead of an English one that only shares "the" or
  "food". Keyword queries also drop English and Indonesian stopwords
  (`graphrt_rag::stopwords`, with one list per language and `keyword_terms` to
  use them). A question made only of stopwords keeps them. Keyword-only search
  still scores its best hit 1, so its order and thresholds stay the same apart
  from the stopwords. **Rust API:** `VectorStore::keyword_search` scores are
  documented as shares of the question, and `merge_weighted` adds them
  unscaled, clamped to 1; the new `normalize_by_best` gives the old scaling.
