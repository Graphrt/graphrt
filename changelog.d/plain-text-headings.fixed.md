- Knowledge chunking finds headings in PDFs and plain text. "Start a new chunk
  at each heading" (`markdown: true`, on by default) only knew Markdown `#`
  headings, which PDFs never have, so numbered sections were packed together and
  a heading line such as `2. Alergen` ended the previous chunk instead of
  starting its own. Text without Markdown headings is now also cut before
  one-line paragraphs like `7. Keluhan`, `2.1 Payment terms`, `IV. Penutup`,
  `Pasal 3 Pengiriman` or `Section 4 Fees` that introduce a longer paragraph,
  and chunks record them as their heading. Lines ending like a sentence, years
  and numbered lists of short items are left alone, and Markdown documents are
  unchanged. Documents already indexed keep their chunks until they are indexed
  again.
