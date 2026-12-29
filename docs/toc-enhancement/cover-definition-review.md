# Cover and Definition Layout Recovery: Offline Review Gate

## Status

- Experiment branch: `exp/cover-definition-layout`
- Base commit: `e32b15403538f31d3d3f9144b73de7e42bb1ad3f`
- Status: offline validation complete, awaiting human review
- Upstream impact: local experiment only. No push, no pull request, and no merge
- External services: no LLM API, no PP-OCR, and no cloud service was called. All translation checks used local dictionary fixtures

The experiment keeps ordinary page processing on the existing native pipeline. It adds source-geometry recovery for two structures that previously arrived at translation and typesetting as flattened text: cover header/title blocks and glossary or register definition lists.

## Implementation Summary

The change is limited to the Rust pipeline:

- `rust/ir/schema.dsl.rs` and generated `rust/ir/src/generated.rs`
  - Add `ParagraphLayoutRole::{FixedLabel, CoverHeading, SectionHeading, Definition}`.
  - Add `IneligibleReason::FixedLabel`.
- `rust/pipeline_stages/src/stages/paragraph_finder/structured.rs`
  - Detect right-aligned ST-style cover geometry on page 1 from horizontal rules, a left graphic, document code, header line, and title lines.
  - Detect definition lists with at least three aligned `label: definition` rows. Labels must be short identifier-like text with a real gutter. Continuation lines stay attached to the preceding definition.
  - Split numeric section prefixes from headings only when the heading text shares the definition label column.
  - Repair word fragments produced by layout splitting on recognized covers.
- `rust/pipeline_stages/src/stages/paragraph_finder.rs`
  - Run structured recovery after ambiguous TOC protection and persist the recovered role in paragraph origin.
- `rust/pipeline_stages/src/translation/paragraph_helpers.rs` and `rust/py_bridge/src/translation/ordinary.rs`
  - Preserve `FixedLabel` paragraphs without translation in both ordinary and LLM-only paths.
- `rust/pipeline_stages/src/translation/llm_only.rs`
  - Keep `SectionHeading` in the title-fact classification.
- `rust/pipeline_stages/src/stages/typesetting.rs`
  - Add an anchored renderer for `CoverHeading`, `SectionHeading`, and `Definition`.
  - Keep the original baseline and bounding box. Cover headings align to the right. Definition rows and section headings align to the left.
  - Retry scales from `1.0` down to `0.7`, reject identifier splits, avoid one-character or two-character orphan lines above `0.85`, and never expand outside the source slot.
  - If no scale fits, restore the complete source block. The renderer does not emit partial translations.

## Validation Setup

### Corpus and Page Selection

Source corpus: 56 STM32 application notes, 2,533 PDF pages in total.

The offline gate ran 649 selected pages across all 56 documents:

| Group | Pages |
| --- | ---: |
| All document covers | 56 |
| Pages tagged with a `+terms` glossary candidate | 199 |
| Other regression pages (`toc`, `fig`, `tab`, `illustrations`, `body`, `prose`, `tables`) | 394 |
| Total gate pages | 649 |

All 56 covers were included. The remaining 593 pages combine term-bearing candidates, TOC pages, table and figure pages, dense body pages, and prior regression selections. This is a targeted 649-page gate sample, not a claim that every one of the 2,533 source pages was individually translated and diffed.

### Reproducibility Controls

- Both baseline and candidate runs used the same frozen layout-detector output (`boxes/<doc>.json`) and the same deterministic offline dictionary.
- Candidate extension SHA-256:
  `D04398B07646BD055BE08F3725CFAD172F6B3B795F2AC1C321EC027C208A35B9`
- Baseline extension SHA-256:
  `69A8B6D19F915F3A5E86BA297184886A63C3E070ED692896AE54052736447AB8`
- An independent rebuild from `e32b154` had SHA-256
  `B7C88B8BD60D94066AC7A65DDDF765E33D7629F7FEEE35BF04355ED786E11181`
  and matched the original baseline on 32 pages from 3 manuals at 144 DPI.
- Pixel measurements below were taken at `144` DPI.

## Offline Gate Results

### Whole Selection Metrics

Final metrics from `output/pdf/gate.csv`:

| Metric | Result |
| --- | ---: |
| Gate rows | 649 |
| Layout-region changes vs baseline | 0 |
| Formula-serialization changes vs baseline | 0 |
| Replacement-character delta | 0 |
| Anchored render fallbacks | 0 |
| Fixed-label exact-clip pixel mismatches | 0 |
| Fixed-label and anchor box overlaps | 0 |
| Anchor alignment errors | 0 |
| Document-code text missing on covers | 0 |
| Text extracted inside logo clip | 0 |
| Pages with any pixel change | 57 |

The 57 pixel-changing pages are 55 covers plus `AN4899` page 7 and page 8. `AN5306` page 1 was structurally reorganized from 8 paragraphs to 6 while remaining visually identical to the baseline. Every other non-cover page in the 649-page selection remained pixel-identical to the baseline at 144 DPI.

### Recovered Structures

| Role | Count | Outcome |
| --- | ---: | --- |
| `CoverHeading` | 111 paragraphs across 56 covers | 99 fitted, 12 passthrough because the offline dictionary left the source title unchanged, 0 fallback |
| `Definition` | 33 (`AN4899` p.7: 26, p.8: 7) | 33 fitted, 0 fallback |
| `SectionHeading` | 3 on `AN4899` p.7 | 3 fitted, 0 fallback |
| `FixedLabel` | 92 across 58 pages | 92 passthrough-preserved, 0 pixel mismatch |

`FixedLabel` consists of 56 cover document codes plus 36 labels or section numbers on `AN4899` pages 7 and 8.

### Cover Logo and Header Protection

The baseline damaged the top-left logo clip on 7 covers:

| Document | Baseline vs source pixels | Maximum channel delta |
| --- | ---: | ---: |
| `AN2606` | 1,997 | 255 |
| `AN4286` | 2,504 | 255 |
| `AN4566` | 1,843 | 255 |
| `AN4635` | 3,785 | 255 |
| `AN4750` | 114 | 255 |
| `AN4776` | 3,436 | 255 |
| `AN4899` | 2,989 | 255 |

The experiment restored the source logo region on all 7 covers. Six were pixel-exact. `AN4750` differed by 15 pixels with maximum channel delta 3. Across all 56 covers, the experiment had zero significant logo damage, and 8 covers had only 1 to 15 antialiased pixels of difference with maximum channel delta at most 7.

No translated text was extracted from any cover logo clip, and no cover document code was missing.

### Complete Chinese Title Fixture

A separate local fixture supplied complete Chinese titles for all 56 covers. This is not an LLM translation run. It exercises the right-aligned cover renderer with longer real titles than the partial dictionary produces.

Results:

- 111 of 111 `CoverHeading` paragraphs fitted, with 0 passthrough and 0 fallback.
- 56 of 56 `FixedLabel` document codes had 0 pixel difference in the exact label clip.
- All expected Chinese title characters were present on every cover.
- No bounding-box overlap, out-of-page placement, or alignment error was found.
- A 56-cover contact sheet and individual full-page renders were inspected visually.

### LLM-Only and Oversize-Text Checks

- The LLM-only fixture path on `AN4899` pages 1, 7, and 8 produced the same recovered layout: 26 definitions and 7 definitions fitted, section headings fitted, and all fixed labels preserved.
- An oversize-translation fixture forced one `CoverHeading` on page 1 and one `Definition` on page 7 to `ExhaustedNoFit`. Both restored the complete source block. The other 31 definition rows still fitted normally. No partial translated block was emitted.

## Verification Commands

All commands ran in the experiment worktree:

- `cargo test --locked --offline -p babeldoc-pipeline-stages`
  - 25 passed, 0 failed.
- `cargo test --locked --offline --workspace`
  - 25 passed, 0 failed across the workspace.
- `cargo +stable clippy --locked --offline --workspace --all-targets`
  - Completed with the same 110 existing warning lines as the baseline. No new warnings were introduced.
- `uv run ruff check .`
  - Passed.
- `uv run python -m compileall babeldoc`
  - Passed.
- `git diff --check`
  - Passed.
- `rustfmt --edition 2024 --check rust/pipeline_stages/src/stages/paragraph_finder/structured.rs`
  - Passed. The full repository is not currently rustfmt-clean at the baseline commit.

## Review Artifacts

Local comparison PDFs are in `output/pdf/cover-definition-layout/`:

- `focus.pdf`: 6 pages. `AN4899` cover, glossary, and register comparison plus three full improved pages.
- `covers.pdf`: 56 pages. All 56 covers with full Chinese title fixtures in three columns: source, baseline `e32b154`, and candidate.
- `all.pdf`: 649 pages. Full offline gate selection in three columns.

Intermediate captures, the frozen detector boxes, offline scripts, and validation logs remain under the ignored `.tmp/` directory and are not part of the commit.

## Known Limitations

- The cover recognizer is intentionally shaped around the STM32 application-note cover layout. It requires a top rule, a left graphic, a right-aligned document code, header line, and title lines. Non-matching covers remain on the existing pipeline.
- Definition-list detection requires at least three aligned colon rows with identifier-like labels and a real gutter. Prose, numeric tables, formula rows, and unaligned columns are rejected by design. Other glossary layouts may remain unrecognized.
- The offline dictionary leaves unmatched English text in place. It validates structure and placement, not translation semantics.
- The 649-page gate is a targeted sample over the full 56-document corpus. It does not claim page-by-page translation verification of the remaining unselected pages.
- `cargo fmt --all -- --check` is not clean at the base commit across unrelated files.

## Human Review Gate

Open questions for the human reviewer:

1. Should the ST-style cover heuristic remain narrowly geometric, or should it be generalized to another documented cover family?
2. Should the definition-list threshold remain at three aligned colon rows?
3. Should this remain an opt-in experiment behind a configuration switch before any upstream proposal?
4. After review, decide whether to refine, revert, or prepare a separate upstream pull request. No upstream action has been taken in this phase.
