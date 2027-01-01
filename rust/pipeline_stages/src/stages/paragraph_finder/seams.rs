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
