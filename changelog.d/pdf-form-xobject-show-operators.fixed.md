- Knowledge ingest and the document extractor also read the `'` and `"` text
  operators inside Form XObjects of a PDF, nested forms included. Before, text
  written that way inside a form was dropped. A PDF whose forms draw each other
  in a loop, or nest more than 16 deep, no longer overflows the stack and
  aborts the process: the drawing that would recurse is skipped. PDFs without
  these operators or loops extract as before.
