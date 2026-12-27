# STM32G4 application-note layout comparison

[Summary PDF](STM32G4-layout-audit.pdf) · [By manual](toc-by-manual.csv) · [Page counts](page-counts.csv) · [Paired results](pairs.csv)

## Scope

The sample contains 436 distinct pages from 56 notes. Each page went through four native builds. The original 2,533 pages were screened for selection, not translated as entire manuals. The corpus uses related templates, and the independent unit of replication is closer to a manual than a row.

- release is v0.8.2 (9db85ba).
- pr665 is v0.8.2 with PR #665 (66df0db).
- pr639 uses the Rust changes from PR #639 (696a7ca) on v0.8.2.
- both adds both Rust changes to v0.8.2. No JSON protocol experiment was included.

Each source batch has up to 14 pages, with links and annotations omitted. Each build used the same input and ONNX detections. The compressed layout-stage hashes matched across builds in all 32 batches. A fixed English-to-Chinese glossary supplied the batch callback locally with one worker, term extraction off, cache bypassed, and mono output. Titles outside the vocabulary can stay in English. The separate single-page AN4759 example uses a different glossary.

## Reading the measurements

- toc, tab and fig are chapter contents, lists of tables and lists of figures. Selection requires a standalone heading and at least one five-dot run. Reference rows come from the source text at the two known ST page-number columns. Three known undotted source rows are also included. A complete contiguous label must appear within 5 pt vertically and 2 pt horizontally of the source. Split and overlap flags are targeted label checks. No general collision or semantic score is implied.
- The two main comparisons add #665 to release or to pr639. Gains and losses are calculated on the same reference rows, including rows where the output page number is missing. The CJK signal checks the row band for Han characters. It cannot prove a correct translation.
- Controls comprise 56 dense or formula-heavy pages, 56 pages with table captions, 54 with figure captions and 56 prose pages. Selection used source text, before inspecting translated results. Pages are unique. RGB pixels were compared at 144 dpi using PyMuPDF. Body checks exclude the top 90 and bottom 55 pt. The pixel bounds in control-checks.csv use top-left page coordinates in points.
- regions.csv covers ONNX table, figure and isolate_formula boxes at confidence 0.5 or higher in controls. Boxes can overlap. Formula equality compares the entire serialized typesetting-stage formula list per page, including any non-mathematical content tagged by the engine.
- headers.csv separates 56 stacked running headers from 42 other contents headers. The strict check requires the label in one span below the ID, both original sizes within 0.1 pt and right edges within 1 pt. fallbacks.csv lists every ExhaustedNoFit paragraph. Four control pages lost translated terms in the header. The same four recur in the combined build.

Only counts, identifiers and measurements are included here. The raw PDF corpus, extracted text, model captures and per-page comparison books stay local.
