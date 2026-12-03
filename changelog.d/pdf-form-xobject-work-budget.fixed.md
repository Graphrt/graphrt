- Knowledge ingest and the document extractor no longer burn CPU on a PDF
  whose Form XObjects draw each other many times over (a wide tree of forms,
  each drawing the next one several times, runs the last form billions of
  times). Per page, the content of forms the extractor runs is capped. A page
  past the cap runs each form once, where it is first drawn, and skips the
  later drawings of it. Pages under the cap, which is every ordinary PDF,
  extract as before.
