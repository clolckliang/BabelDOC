//! Reconcile detector seams before spacing and paragraph grouping.
use super::*;

fn visible_text(p: &WorkingParagraph) -> bool {
    p.scope == RenderScope::PageMainStream
        && !p.direct_chars.is_empty()
        && p.direct_chars.iter().all(|c| {
            !*c.vertical()
                && c.formula_layout_id().is_none()
                && matches!(
                    c.payload(),
                    ParagraphFinderCharacterPayload::SourceGlyph {
                        decode: UnicodeDecodeStatus::Decoded { .. },
                        render_mode: babeldoc_ir::SourceRenderMode::Fill
                            | babeldoc_ir::SourceRenderMode::Stroke
                            | babeldoc_ir::SourceRenderMode::FillThenStroke,
                        ..
                    }
                )
        })
}

fn eligible(p: &WorkingParagraph) -> bool {
    matches!(
        p.raw_layout_label.as_str(),
        "plain text" | "text" | "paragraph_hybrid" | "fallback_line" | "title"
    ) && visible_text(p)
}

// Identify complete rows by source baseline even if boxes cut through titles,
// leaders or the page number. Require a second matching right margin.
fn entries(paras: &[WorkingParagraph]) -> Vec<std::ops::Range<usize>> {
    // Avoid allocating rows on pages that cannot contain two leaders.
    if paras
        .iter()
        .flat_map(|p| &p.direct_chars)
        .filter(|c| c.char_unicode_cow().as_deref() == Some("."))
        .take(20)
        .count()
        < 20
    {
        return vec![];
    }
    let mut candidates = Vec::new();
    let mut offset = 0;
    for group in paras.chunk_by(|a, b| eligible(a) == eligible(b)) {
        if eligible(&group[0]) {
            let cs: Vec<_> = group.iter().flat_map(|p| &p.direct_chars).collect();
            for row in cs.chunk_by(|a, b| {
                let (a, b) = (a.bounding_box(), b.bounding_box());
                (a.y - b.y).abs() < 0.5 && b.x >= a.x - 0.5
            }) {
                let start = offset;
                offset += row.len();
                if row.len() < 12 {
                    continue;
                }
                let mut text = String::new();
                for c in row {
                    if let Some(s) = c.char_unicode_cow() {
                        text.push_str(&s);
                    }
                }
                if toc_row_shape(&text) {
                    let b = row.last().unwrap().bounding_box();
                    candidates.push((start..offset, b.x2, b.y));
                }
            }
        } else {
            offset += group.iter().map(|p| p.direct_chars.len()).sum::<usize>();
        }
    }
    candidates
        .iter()
        .filter(|(_, x, y)| {
            candidates
                .iter()
                .any(|(_, r, t)| (r - x).abs() < 3. && (y - t).abs() > 5.)
        })
        .map(|(range, _, _)| range.clone())
        .collect()
}

fn restore_rows(
    ps: &mut Vec<WorkingParagraph>,
    ids: &mut dyn DebugIdSource,
) -> Result<(), StageError> {
    let ranges = entries(ps);
    if ranges.is_empty() {
        return Ok(());
    }
    let mut rows = ranges.into_iter().peekable();
    let mut out: Vec<WorkingParagraph> = Vec::new();
    let mut offset = 0;
    for mut p in ps.drain(..) {
        let cs = std::mem::take(&mut p.direct_chars);
        let end = offset + cs.len();
        let mut iter = cs.into_iter();
        let mut used = false;
        while offset < end {
            let row = rows.peek();
            let inside = row.is_some_and(|r| r.start <= offset);
            let stop = row.map_or(end, |r| end.min(if inside { r.end } else { r.start }));
            let slice = iter.by_ref().take(stop - offset);
            if inside && offset > row.unwrap().start {
                out.last_mut().unwrap().direct_chars.extend(slice);
            } else {
                let mut part = p.clone();
                if used {
                    part.debug_id = id(ids)?;
                }
                used = true;
                if inside {
                    part.raw_layout_label = "plain text".into();
                }
                part.direct_chars.extend(slice);
                out.push(part);
            }
            offset = stop;
            if inside && stop == row.unwrap().end {
                rows.next();
            }
        }
    }
    *ps = out;
    Ok(())
}

fn seam(a: &WorkingParagraph, b: &WorkingParagraph, continuing: bool) -> bool {
    if !matches!(
        a.raw_layout_label.as_str(),
        "fallback_line" | "plain text" | "text" | "figure_caption" | "table_caption"
    ) || !matches!(
        b.raw_layout_label.as_str(),
        "fallback_line" | "plain text" | "text" | "figure_caption" | "table_caption"
    ) || (!continuing
        && a.raw_layout_label != "fallback_line"
        && b.raw_layout_label != "fallback_line")
        || !visible_text(a)
        || !visible_text(b)
    {
        return false;
    }
    // A detector can mark prose next to a graphic as a caption. Never
    // cross from that region into an independent caption or body block.
    if a.raw_layout_label != "fallback_line"
        && b.raw_layout_label != "fallback_line"
        && (a.raw_layout_label != b.raw_layout_label || a.layout_id != b.layout_id)
    {
        return false;
    }
    let l = a.direct_chars.last().unwrap();
    let r = &b.direct_chars[0];
    let (x, y) = (l.bounding_box(), r.bounding_box());
    let gap = y.x - x.x2;
    let h = x.y2 - x.y;
    l.style() == r.style()
        && (x.y - y.y).abs() < 0.25
        && gap >= -0.4
        && gap <= 0.38 * h
        && !lh::is_bullet_point(l)
        && !lh::is_bullet_point(r)
}

// A narrow detector can clip the same margin on successive wrapped
// lines. Only restore wraps belonging to that same body region.
fn wraps(a: &WorkingParagraph, b: &WorkingParagraph) -> bool {
    if a.layout_id != b.layout_id
        || a.raw_layout_label != b.raw_layout_label
        || !matches!(
            a.raw_layout_label.as_str(),
            "plain text" | "text" | "figure_caption" | "table_caption"
        )
    {
        return false;
    }
    let first = a.direct_chars[0].bounding_box();
    let last = a
        .direct_chars
        .iter()
        .rev()
        .find(|c| !space(c.char_unicode_cow().as_deref().unwrap_or("")))
        .unwrap_or(&a.direct_chars[0]);
    let next = b.direct_chars[0].bounding_box();
    let end = last.bounding_box();
    let h = end.y2 - end.y;
    let dy = end.y - next.y;
    (first.x - next.x).abs() < 2.
        && end.x2 - first.x > 12. * h
        && dy >= h
        && dy < 1.45 * h
        && h > 0.
        && !lh::is_bullet_point(&b.direct_chars[0])
        && last
            .char_unicode_cow()
            .is_some_and(|s| s.ends_with(|c: char| c.is_ascii_alphabetic() || c == ','))
}

pub(super) fn repair(
    ps: &mut Vec<WorkingParagraph>,
    ids: &mut dyn DebugIdSource,
) -> Result<(), StageError> {
    restore_rows(ps, ids)?;
    let mut out: Vec<WorkingParagraph> = Vec::with_capacity(ps.len());
    let mut repaired = Vec::with_capacity(ps.len());
    for mut p in ps.drain(..) {
        if let Some(prev) = out.last_mut()
            && seam(prev, &p, repaired.last() == Some(&true))
        {
            if prev.raw_layout_label == "fallback_line" {
                prev.layout_id = p.layout_id;
                prev.raw_layout_label = p.raw_layout_label;
            }
            prev.direct_chars.append(&mut p.direct_chars);
            *repaired.last_mut().unwrap() = true;
        } else {
            repaired.push(false);
            out.push(p);
        }
    }
    let mut previous_repaired = false;
    for (mut p, joined) in out.into_iter().zip(repaired) {
        if let Some(prev) = ps.last_mut()
            && previous_repaired
            && joined
            && wraps(prev, &p)
        {
            prev.direct_chars.append(&mut p.direct_chars);
        } else {
            ps.push(p);
        }
        previous_repaired = joined;
    }
    Ok(())
}

// Two nearly identical body detections can alternate in the middle of a
// word. Require evidence from both the region geometry and the source run.
fn duplicate_body(a: &BoundingBox, b: &BoundingBox) -> bool {
    let width = (a.x2 - a.x).max(b.x2 - b.x);
    width > 0.
        && a.x2.min(b.x2) - a.x.max(b.x) >= 0.8 * width
        && (a.y - b.y).abs() <= 2.
        && (a.y2 - b.y2).abs() <= 2.
}

fn splits_word(a: &WorkingParagraph, b: &WorkingParagraph) -> bool {
    let Some(l) = a.direct_chars.last() else {
        return false;
    };
    let Some(r) = b.direct_chars.first() else {
        return false;
    };
    let (x, y) = (l.bounding_box(), r.bounding_box());
    l.style() == r.style()
        && (x.y - y.y).abs() < 0.2
        && (x.x2 - y.x).abs() < 0.3
        && l.char_unicode_cow()
            .is_some_and(|s| s.ends_with(|c: char| c.is_ascii_lowercase()))
        && r.char_unicode_cow()
            .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_lowercase()))
}

// Restrict continuation to a ruled cell. Two adjacent lines with a common
// center alone could just as easily be entries in separate rows.
fn same_cell(a: &WorkingParagraph, b: &WorkingParagraph, rules: &[BoundingBox]) -> bool {
    let first = &a.direct_chars[0];
    let second = &b.direct_chars[0];
    let (x, y) = (first.bounding_box(), second.bounding_box());
    let h = x.y2 - x.y;
    if first.style() != second.style()
        || h <= 0.
        || !(0.95..1.45).contains(&((x.y - y.y) / h))
        || !second
            .char_unicode_cow()
            .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_lowercase()))
        || !text_chars(&a.direct_chars)
            .trim_end()
            .ends_with(|c: char| c.is_ascii_alphabetic())
    {
        return false;
    }
    let left = x.x.min(y.x);
    let right = a
        .direct_chars
        .last()
        .unwrap()
        .bounding_box()
        .x2
        .max(b.direct_chars.last().unwrap().bounding_box().x2);
    let mut edges = [false; 4];
    for r in rules {
        if r.y2 - r.y <= 1.
            && r.y > y.y + 0.1 * h
            && r.y < x.y + 0.75 * h
            && r.x < right
            && r.x2 > left
        {
            return false;
        }
        if r.y2 - r.y <= 1. && r.x <= left + 0.5 && r.x2 >= right - 0.5 {
            if r.y > x.y + 2. * h || r.y < y.y - h {
                continue;
            }
            if r.y >= x.y + 0.75 * h {
                edges[0] = true;
            } else if r.y <= y.y + 0.1 * h {
                edges[1] = true;
            } else {
                return false;
            }
        }
        if r.x2 - r.x <= 1. && r.y <= y.y + 0.1 * h && r.y2 >= x.y + 0.75 * h {
            if r.x <= left && r.x >= left - 3. * h {
                edges[2] = true;
            } else if r.x >= right && r.x <= right + 3. * h {
                edges[3] = true;
            } else if r.x > left && r.x < right {
                return false;
            }
        }
    }
    edges == [true; 4]
}

pub(super) fn repair_regions(
    ps: &mut Vec<WorkingParagraph>,
    layouts: &[ParagraphFinderLayoutRegion],
    page: &LayoutParserIrPage,
) {
    let body: HashMap<_, _> = layouts
        .iter()
        .filter(|l| l.class_name() == "plain text")
        .map(|l| (*l.id(), l.bounding_box()))
        .collect();
    let tables: Vec<_> = layouts
        .iter()
        .filter(|l| l.class_name() == "table")
        .map(|l| l.bounding_box())
        .collect();
    let mut pairs = HashSet::new();
    for pair in ps.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if a.layout_id != b.layout_id
            && let (Some(x), Some(y)) = (body.get(&a.layout_id), body.get(&b.layout_id))
            && duplicate_body(x, y)
            && splits_word(a, b)
            && visible_text(a)
            && visible_text(b)
        {
            pairs.insert((a.layout_id, b.layout_id));
            pairs.insert((b.layout_id, a.layout_id));
        }
    }
    if pairs.is_empty() && tables.is_empty() {
        return;
    }
    let rules: Vec<_> = if tables.is_empty() {
        vec![]
    } else {
        page.curves()
            .iter()
            .filter(|c| *c.scope() == RenderScope::PageMainStream)
            .map(|c| *c.bounding_box())
            .filter(|b| b.x2 - b.x <= 1. || b.y2 - b.y <= 1.)
            .collect()
    };
    let mut out: Vec<WorkingParagraph> = Vec::with_capacity(ps.len());
    let mut previous = None;
    for mut p in ps.drain(..) {
        let current = p.layout_id;
        if let Some(prev) = out.last_mut()
            && visible_text(prev)
            && visible_text(&p)
            && (previous.is_some_and(|id| pairs.contains(&(id, current)))
                || (prev.raw_layout_label == "fallback_line"
                    && p.raw_layout_label == "fallback_line"
                    && tables.iter().any(|t| {
                        [
                            prev.direct_chars[0].bounding_box(),
                            p.direct_chars[0].bounding_box(),
                        ]
                        .iter()
                        .all(|c| c.x >= t.x && c.x < t.x2 && c.y >= t.y && c.y < t.y2)
                    })
                    && same_cell(prev, &p, &rules)))
        {
            prev.direct_chars.append(&mut p.direct_chars);
        } else {
            out.push(p);
        }
        previous = Some(current);
    }
    *ps = out;
}

#[cfg(test)]
mod tests {
    use super::super::toc_fragment_tests::raw_piece;
    use super::*;

    fn rect(x: f64, y: f64, x2: f64, y2: f64) -> BoundingBox {
        BoundingBox { x, y, x2, y2 }
    }

    #[test]
    fn only_matching_body_boxes_and_contiguous_letters_prove_a_word_split() {
        let outer = rect(97., 437., 550., 462.);
        assert!(duplicate_body(&outer, &rect(146., 437., 541., 461.)));
        assert!(!duplicate_body(&outer, &rect(146., 437., 541., 449.)));
        assert!(!duplicate_body(&outer, &rect(300., 437., 541., 461.)));
        let a = raw_piece("a", "microco", 0., 50.);
        assert!(splits_word(&a, &raw_piece("b", "ntroller", 28., 50.)));
        assert!(!splits_word(&a, &raw_piece("b", "ntroller", 31., 50.)));
        assert!(!splits_word(&a, &raw_piece("b", "ntroller", 28., 38.)));
    }

    #[test]
    fn require_enclosing_cell_and_reject_row_or_column_rules() {
        let a = raw_piece("a", "self-recovery", 4., 52.);
        let b = raw_piece("b", "after disturbance", 2., 40.);
        let edges = [
            rect(0., 63., 75., 63.),
            rect(0., 38., 75., 38.),
            rect(0., 38., 0., 63.),
            rect(75., 38., 75., 63.),
        ];
        assert!(same_cell(&a, &b, &edges));
        assert!(!same_cell(&a, &b, &edges[..3]));
        for divider in [rect(0., 51., 75., 51.), rect(36., 38., 36., 63.)] {
            let mut rules = edges.to_vec();
            rules.push(divider);
            assert!(!same_cell(&a, &b, &rules));
        }
    }
}
