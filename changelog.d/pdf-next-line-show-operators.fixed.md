- Knowledge ingest and the document extractor read every line of PDFs that
  move to the next line with the `'` and `"` text operators (Ghostscript's
  `ps2pdf` writes all lines but the first that way). Before, only the first
  line of each page was kept. PDFs without these operators extract as before.
