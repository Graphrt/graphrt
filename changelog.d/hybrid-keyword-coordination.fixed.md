- Hybrid knowledge search no longer lets one shared word of a short passage
  outrank the passage that answers the question. With passages cut at headings,
  "Can I get my money back if I call off the event a week before?" ranked the
  short `6. Payment` section above `1. Pembatalan dan pengembalian dana`
  because both share "event", although by meaning the cancellation section was
  clearly first. The keyword part of a hybrid score is now its share of the
  question times the IDF share of the question's terms the passage contains (a
  coordination factor): a passage containing every term keeps its full share,
  one containing a sixth of the question keeps a sixth of it. Keyword-only
  search ranks as before. **Rust API (internal crate `graphrt-rag`):**
  `KeywordQuery` has a new field `scoring` (`KeywordScoring::Share`, the
  previous scores, or `KeywordScoring::Coordinated`).
