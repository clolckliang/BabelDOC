//! Recognize source-anchored text before styles flatten the original lines.
use super::*;
use babeldoc_ir::{ParagraphLayoutRole as Role, SourceRenderMode};

fn visible(p: &WorkingParagraph) -> bool {
    !p.vertical
        && p.scope == RenderScope::PageMainStream
        && p.direct_chars.is_empty()
        && !p.lines.is_empty()
        && p.lines.iter().flat_map(|l| l.characters()).all(|c| {
            !*c.vertical()
                && c.formula_layout_id().is_none()
                && matches!(
                    c.payload(),
                    ParagraphFinderCharacterPayload::SyntheticSpace { .. }
                        | ParagraphFinderCharacterPayload::SourceGlyph {
                            render_mode: SourceRenderMode::Fill
                                | SourceRenderMode::Stroke
                                | SourceRenderMode::FillThenStroke,
                            decode: UnicodeDecodeStatus::Decoded { .. },
                            ..
                        }
                )
        })
}

fn part(
    p: &WorkingParagraph,
    lines: Vec<ParagraphFinderLine>,
    role: Role,
    debug_id: String,
) -> WorkingParagraph {
    WorkingParagraph {
        structured_role: Some(role),
        debug_id,
        layout_id: p.layout_id,
        raw_layout_label: p.raw_layout_label.clone(),
        direct_chars: vec![],
        lines,
        bounding_box: None,
        scope: p.scope.clone(),
        unicode: None,
        vertical: false,
        first_line_indent: false,
        render_order: None,
    }
}

fn line(cs: &[ParagraphFinderCharacter]) -> Result<ParagraphFinderLine, StageError> {
    let bounds = cs.iter().map(char_visual).collect::<Result<Vec<_>, _>>()?;
    Ok(ParagraphFinderLine::new(union_boxes(&bounds)?, cs.to_vec()))
}

fn is_space(c: &ParagraphFinderCharacter) -> bool {
    c.char_unicode_cow().is_some_and(|s| space(&s))
}

// Require a short identifier, a colon, and a real gutter. A colon in running
// prose, a URL, or the tabs in a numeric table are insufficient evidence.
fn fields(cs: &[ParagraphFinderCharacter]) -> Option<(usize, usize)> {
    let colon = cs
        .iter()
        .take(33)
        .position(|c| matches!(c.char_unicode_cow().as_deref(), Some(":" | "：")))?;
    let name = text_chars(&cs[..colon]);
    if !name.starts_with(|c: char| c.is_ascii_alphabetic())
        || !name.chars().any(|c| c.is_ascii_uppercase())
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/'))
    {
        return None;
    }
    let start = colon + 1 + cs[colon + 1..].iter().position(|c| !is_space(c))?;
    let a = cs[colon].bounding_box();
    let b = cs[start].bounding_box();
    let em = b.y2 - b.y;
    (em > 0.
        && b.x - a.x2 >= 0.8 * em
        && (a.y - b.y).abs() < 0.3 * em
        && cs[start..].iter().any(|c| {
            c.char_unicode_cow()
                .is_some_and(|v| v.chars().any(char::is_alphabetic))
        }))
    .then_some((colon + 1, start))
}

// Each tuple indexes a label and its definition. An indented continuation
// belongs to the preceding definition, never to a new label.
fn rows(p: &WorkingParagraph) -> Option<Vec<(usize, usize, usize)>> {
    if p.lines.len() < 3
        || !matches!(
            p.raw_layout_label.as_str(),
            "plain text" | "text" | "paragraph_hybrid"
        )
        || !visible(p)
    {
        return None;
    }
    let mut rows = vec![];
    let mut anchors = None;
    for (i, l) in p.lines.iter().enumerate() {
        let cs = l.characters();
        let first = cs.first()?.bounding_box();
        if let Some((end, start)) = fields(cs) {
            let x = cs[start].bounding_box().x;
            let (left, right) = *anchors.get_or_insert((first.x, x));
            if (first.x - left).abs() > 2. || (x - right).abs() > 2. {
                return None;
            }
            rows.push((i, end, start));
        } else if (first.x - anchors?.1).abs() > 2. {
            return None;
        }
    }
    (rows.len() >= 3).then_some(rows)
}

fn definitions(
    paras: &mut Vec<WorkingParagraph>,
    ids: &mut dyn DebugIdSource,
) -> Result<(), StageError> {
    let mut out = Vec::with_capacity(paras.len());
    for p in paras.drain(..) {
        let Some(entries) = rows(&p) else {
            out.push(p);
            continue;
        };
        for (j, &(i, end, start)) in entries.iter().enumerate() {
            let cs = p.lines[i].characters();
            let label = if j == 0 { p.debug_id.clone() } else { id(ids)? };
            out.push(part(&p, vec![line(&cs[..end])?], Role::FixedLabel, label));
            let mut description = vec![line(&cs[start..])?];
            let next = entries.get(j + 1).map_or(p.lines.len(), |e| e.0);
            description.extend_from_slice(&p.lines[i + 1..next]);
            out.push(part(
                &p,
                description,
                Role::Definition {
                    baseline: cs[start].bounding_box().y,
                },
                id(ids)?,
            ));
        }
    }
    *paras = out;
    Ok(())
}

fn contiguous(a: &ParagraphFinderCharacter, b: &ParagraphFinderCharacter) -> bool {
    a.style() == b.style()
        && (a.bounding_box().x2 - b.bounding_box().x).abs() < 0.25
        && (a.bounding_box().y - b.bounding_box().y).abs() < 0.1
}

// Look for a stacked identifier and document kind beside a graphic, then
// a right-aligned title below the horizontal rule. Boxes can span the rule
// or the detector may already have separated every physical line.
fn cover(
    paras: &mut Vec<WorkingParagraph>,
    page: &LayoutParserIrPage,
    ids: &mut dyn DebugIdSource,
) -> Result<bool, StageError> {
    if page.page_number().0 != 0 {
        return Ok(false);
    }
    let crop = page.cropbox();
    let width = crop.x2 - crop.x;
    let height = crop.y2 - crop.y;
    let top = crop.y2;
    let mut rules = page
        .curves()
        .iter()
        .filter(|c| *c.scope() == RenderScope::PageMainStream)
        .map(|c| c.bounding_box())
        .filter(|b| b.y > top - height * 0.2 && b.x2 - b.x > 0.6 * width && b.y2 - b.y <= 1.5)
        .collect::<Vec<_>>();
    rules.sort_by(|a, b| b.y.total_cmp(&a.y));
    for rule in rules {
        let mid = rule.y;
        if !page.curves().iter().any(|c| {
            let b = c.bounding_box();
            b.y > mid
                && b.x2 < rule.x + width * 0.48
                && b.x2 - b.x > width * 0.05
                && b.y2 - b.y > height * 0.012
        }) {
            continue;
        }
        let mut lines: Vec<(usize, ParagraphFinderLine)> = vec![];
        let mut indices = vec![];
        for (i, p) in paras.iter().enumerate() {
            let Some(b) = p.bounding_box else { continue };
            if b.y2 < mid - height * 0.045
                || b.y < mid - height * 0.08
                || b.x < rule.x - 2.
                || b.x2 > rule.x2 + 2.
            {
                continue;
            }
            if !matches!(
                p.raw_layout_label.as_str(),
                "abandon" | "title" | "fallback_line" | "plain text" | "text"
            ) || !visible(p)
            {
                continue;
            }
            // A layout box may contain only a prefix or suffix of
            // a title. Keep this tentative until the entire cover matches.
            if p.lines.len() == 1
                && let Some((prev, left)) = lines.last_mut()
                && matches!(p.raw_layout_label.as_str(), "fallback_line" | "title")
                && matches!(
                    paras[*prev].raw_layout_label.as_str(),
                    "fallback_line" | "title"
                )
                && let (Some(a), Some(b)) =
                    (left.characters().last(), p.lines[0].characters().first())
                && a.style() == b.style()
                && (a.bounding_box().y - b.bounding_box().y).abs() < 0.1
                && let gap = b.bounding_box().x - a.bounding_box().x2
                && let em = a.bounding_box().y2 - a.bounding_box().y
                && (contiguous(a, b) || (0.16 * em..=0.5 * em).contains(&gap))
            {
                let mut cs = left.characters().to_vec();
                if gap >= 0.25 {
                    let mut space = *a.bounding_box();
                    space.x = space.x2;
                    space.x2 = b.bounding_box().x;
                    cs.push(dummy(a, space));
                }
                cs.extend_from_slice(p.lines[0].characters());
                *left = line(&cs)?;
            } else {
                lines.extend(p.lines.iter().cloned().map(|l| (i, l)));
            }
            indices.push(i);
        }
        lines.sort_by(|a, b| b.1.bounding_box().y2.total_cmp(&a.1.bounding_box().y2));
        if !(2..=5).contains(&lines.len()) {
            continue;
        }
        let bounds: Vec<_> = lines.iter().map(|(_, l)| *l.bounding_box()).collect();
        if !cover_shape(&bounds, rule, &text_chars(lines[0].1.characters())) {
            continue;
        }
        let title_start = bounds.partition_point(|b| b.y > rule.y);
        let mut rebuilt = vec![];
        for (i, (source, l)) in lines.iter().take(title_start + 1).enumerate() {
            let p = &paras[*source];
            let debug_id = if lines[..i].iter().any(|q| q.0 == *source) {
                id(ids)?
            } else {
                p.debug_id.clone()
            };
            let role = if i == 0 {
                Role::FixedLabel
            } else {
                Role::CoverHeading {
                    baseline: l.characters()[0].bounding_box().y,
                }
            };
            let group = if i == title_start {
                lines[title_start..].iter().map(|q| q.1.clone()).collect()
            } else {
                vec![(*l).clone()]
            };
            rebuilt.push(part(p, group, role, debug_id));
        }
        let anchor = indices[0];
        for i in indices.into_iter().rev() {
            paras.remove(i);
        }
        paras.splice(anchor..anchor, rebuilt);
        return Ok(true);
    }
    Ok(false)
}

fn cover_shape(lines: &[BoundingBox], rule: &BoundingBox, code: &str) -> bool {
    let split = lines.partition_point(|b| b.y > rule.y);
    let (header, titles) = lines.split_at(split);
    if !(1..=2).contains(&header.len()) || !(1..=3).contains(&titles.len()) {
        return false;
    }
    let center = (rule.x + rule.x2) * 0.5;
    (3..=20).contains(&code.len())
        && code.chars().any(|c| c.is_ascii_digit())
        && code.chars().any(|c| c.is_ascii_uppercase())
        && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && header.iter().all(|b| b.x > center)
        && titles[0].y2 < rule.y + 1.
        && lines
            .iter()
            .all(|b| (b.x2 - rule.x2).abs() < 6. && b.y2 - b.y >= 8.)
        && lines.windows(2).all(|p| p[0].y >= p[1].y2 - 1.)
}

// A detector box may end inside a word. Only join a tiny fallback suffix
// with its exact same-style, same-baseline and contiguous source run.
fn repair_suffixes(paras: &mut Vec<WorkingParagraph>) -> Result<(), StageError> {
    let mut i = 1;
    while i < paras.len() {
        let (a, b) = (&paras[i - 1], &paras[i]);
        if a.raw_layout_label == "plain text"
            && matches!(b.raw_layout_label.as_str(), "fallback_line" | "plain text")
            && a.structured_role.is_none()
            && b.structured_role.is_none()
            && b.lines.len() == 1
            && visible(b)
            && visible(a)
            && let Some(last) = a.lines.last().and_then(|l| l.characters().last())
            && let Some(first) = b.lines[0].characters().first()
            && contiguous(last, first)
            && last
                .char_unicode_cow()
                .is_some_and(|s| s.ends_with(|c: char| c.is_ascii_lowercase()))
            && let suffix = working_text(b)
            && (1..=3).contains(&suffix.len())
            && suffix.chars().all(|c| c.is_ascii_lowercase())
        {
            let tail = paras.remove(i);
            let last = paras[i - 1].lines.last_mut().unwrap();
            let mut cs = last.characters().to_vec();
            cs.extend_from_slice(tail.lines[0].characters());
            *last = line(&cs)?;
        } else {
            i += 1;
        }
    }
    Ok(())
}

pub(super) fn recover(
    paras: &mut Vec<WorkingParagraph>,
    page: &LayoutParserIrPage,
    ids: &mut dyn DebugIdSource,
) -> Result<(), StageError> {
    cover(paras, page, ids)?;
    repair_suffixes(paras)?;
    definitions(paras, ids)?;
    // Prefer a measured glossary column, otherwise require a wide title gutter.
    let label_x = paras.windows(2).find_map(|pair| {
        matches!(pair[1].structured_role, Some(Role::Definition { .. }))
            .then(|| pair[0].lines[0].characters()[0].bounding_box().x)
    });
    {
        // Numbered titles in manuals also use a wide gutter outside glossaries.
        for i in (0..paras.len()).rev() {
            let p = &paras[i];
            if p.raw_layout_label != "title"
                || p.structured_role.is_some()
                || p.lines.len() != 1
                || !visible(p)
            {
                continue;
            }
            let cs = p.lines[0].characters();
            let Some((end, start)) = heading(cs, label_x) else {
                continue;
            };
            let number = part(
                p,
                vec![line(&cs[..end])?],
                Role::FixedLabel,
                p.debug_id.clone(),
            );
            let title = part(
                p,
                vec![line(&cs[start..])?],
                Role::SectionHeading {
                    baseline: cs[start].bounding_box().y,
                },
                id(ids)?,
            );
            paras.splice(i..=i, [number, title]);
        }
    }
    technical::symbols(paras, ids)?;
    technical::split(paras, ids)
}

mod technical;
pub(super) use technical::diagram_labels;

fn heading(cs: &[ParagraphFinderCharacter], column: Option<f64>) -> Option<(usize, usize)> {
    let end = cs.iter().position(is_space)?;
    let start = end + cs[end..].iter().position(|c| !is_space(c))?;
    let text = text_chars(&cs[..end]);
    let left = cs.get(end.checked_sub(1)?)?.bounding_box();
    let right = cs[start].bounding_box();
    (text
        .split('.')
        .all(|s| !s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit()))
        && match column {
            Some(x) => (right.x - x).abs() <= 2.,
            None => {
                right.x - left.x2 >= 1.5 * (right.y2 - right.y)
                    && text_chars(&cs[start..]).chars().any(char::is_alphabetic)
            }
        }
        && right.x - left.x2 > right.y2 - right.y
        && (right.y - left.y).abs() < 1.)
        .then_some((end, start))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::stages::paragraph_finder_inputs::RandomDebugIdSource;
    use babeldoc_ir::{SourceVisibilitySignals, StyleId};

    fn area(x: f64, y: f64, x2: f64) -> BoundingBox {
        BoundingBox {
            x,
            y,
            x2,
            y2: y + 10.,
        }
    }
    fn glyph(text: &str, b: BoundingBox) -> ParagraphFinderCharacter {
        ParagraphFinderCharacter::new(
            StyleId(0),
            b,
            RenderOrder::Original { order: 0, sub: 0 },
            b.x2 - b.x,
            false,
            None,
            false,
            None,
            ParagraphFinderCharacterPayload::SourceGlyph {
                cid: 0,
                decode: UnicodeDecodeStatus::Decoded { text: text.into() },
                visual_bbox: b,
                scope: RenderScope::PageMainStream,
                render_mode: SourceRenderMode::Fill,
                visibility: SourceVisibilitySignals::default(),
            },
        )
    }
    fn row(key: &str, x: f64, y: f64) -> ParagraphFinderLine {
        line(&[
            glyph(key, area(10., y, 30.)),
            glyph(":", area(30., y, 32.)),
            glyph(" ", area(32., y, 35.)),
            glyph("meaning", area(x, y, x + 40.)),
        ])
        .unwrap()
    }
    fn block() -> WorkingParagraph {
        WorkingParagraph {
            structured_role: None,
            debug_id: "ABCDE".into(),
            layout_id: LayoutId(0),
            raw_layout_label: "plain text".into(),
            lines: vec![
                row("GPIO", 60., 80.),
                row("VDD", 60., 60.),
                row("GPIOx_MODER", 60., 40.),
            ],
            direct_chars: vec![],
            bounding_box: None,
            scope: RenderScope::PageMainStream,
            unicode: None,
            vertical: false,
            first_line_indent: false,
            render_order: None,
        }
    }

    #[test]
    fn split_labels_preserves_continuations_and_input_order() {
        let mut p = block();
        p.lines
            .insert(2, line(&[glyph("continued", area(60., 48., 90.))]).unwrap());
        let mut paras = vec![p];
        definitions(&mut paras, &mut RandomDebugIdSource).unwrap();
        assert_eq!(paras.len(), 6);
        assert_eq!(working_text(&paras[4]), "GPIOx_MODER:");
        assert_eq!(paras[3].lines.len(), 2);
        assert_eq!(working_text(&paras[3]), "meaningcontinued");
        for pair in paras.as_chunks::<2>().0 {
            assert_eq!(pair[0].structured_role, Some(Role::FixedLabel));
            assert!(matches!(
                pair[1].structured_role,
                Some(Role::Definition { .. })
            ));
        }
    }

    #[test]
    fn prose_tables_formulas_and_unaligned_columns_are_not_lists() {
        let mut p = block();
        p.raw_layout_label = "table_text".into();
        assert!(rows(&p).is_none());
        let mut p = block();
        p.lines[1] = row("Note", 35., 60.);
        assert!(rows(&p).is_none());
        p.lines[1] = row("GPIO", 70., 60.);
        assert!(rows(&p).is_none());
        p.lines[1] = row("GPIO", 60., 60.);
        p.lines[1].characters_mut()[0].set_formula_layout_id(Some(LayoutId(2)));
        assert!(rows(&p).is_none());
        p.lines.remove(1);
        assert!(rows(&p).is_none());
    }

    #[test]
    fn require_rule_code_and_common_right_edge() {
        let rule = area(10., 700., 500.);
        let mut boxes = [
            area(430., 730., 500.),
            area(350., 710., 499.),
            area(85., 680., 500.),
        ];
        assert!(cover_shape(&boxes, &rule, "AB123"));
        assert!(cover_shape(&[boxes[0], boxes[2]], &rule, "AB123"));
        assert!(!cover_shape(&boxes, &rule, "Overview"));
        assert!(!cover_shape(&boxes, &area(10., 670., 500.), "AB123"));
        boxes[1].x2 = 480.;
        assert!(!cover_shape(&boxes, &rule, "AB123"));
    }

    #[test]
    fn heading_needs_numeric_prefix_and_matching_column() {
        let cs = [
            glyph("2.1", area(10., 40., 24.)),
            glyph(" ", area(24., 40., 27.)),
            glyph("Terms", area(60., 40., 90.)),
        ];
        assert_eq!(heading(&cs, Some(60.)), Some((1, 2)));
        assert_eq!(heading(&cs, None), Some((1, 2)));
        assert!(heading(&cs, Some(45.)).is_none());
    }

    #[test]
    fn join_only_contiguous_lowercase_suffix() {
        let mut a = block();
        a.lines = vec![line(&[glyph("manu", area(10., 30., 30.))]).unwrap()];
        let mut b = block();
        b.raw_layout_label = "fallback_line".into();
        b.lines = vec![line(&[glyph("al", area(30., 30., 36.))]).unwrap()];
        let mut ps = vec![a.clone(), b.clone()];
        repair_suffixes(&mut ps).unwrap();
        assert_eq!(ps.len(), 1);
        assert_eq!(working_text(&ps[0]), "manual");
        b.lines = vec![line(&[glyph("al", area(34., 30., 40.))]).unwrap()];
        let mut ps = vec![a, b];
        repair_suffixes(&mut ps).unwrap();
        assert_eq!(ps.len(), 2);
    }

    fn technical_rows(values: &[(&str, f64)]) -> WorkingParagraph {
        let mut p = block();
        p.lines = values
            .iter()
            .enumerate()
            .map(|(i, (value, x))| {
                let y = 100. - i as f64 * 11.;
                let cs: Vec<_> = value
                    .chars()
                    .enumerate()
                    .map(|(j, c)| {
                        let left = x + j as f64 * 4.;
                        glyph(&c.to_string(), area(left, y, left + 4.))
                    })
                    .collect();
                line(&cs).unwrap()
            })
            .collect();
        p
    }

    #[test]
    fn nested_bullets_and_wrapped_lines_keep_their_order() {
        let mut ps = vec![technical_rows(&[
            ("• References", 10.),
            ("– AN123: ABC", 25.),
            ("continued", 33.),
            ("– AN456: XYZ", 25.),
        ])];
        technical::split(&mut ps, &mut RandomDebugIdSource).unwrap();
        assert_eq!(
            ps.iter().map(working_text).collect::<Vec<_>>(),
            [
                "•",
                "References",
                "–",
                "AN123: ABCcontinued",
                "–",
                "AN456: XYZ"
            ]
        );
        assert_eq!(ps[3].lines.len(), 2);
    }

    #[test]
    fn preserve_technical_ids_even_when_the_detector_joins_rows() {
        let mut p = technical_rows(&[
            ("BL_CAN_Loop refers to CAN", 10.),
            ("BL_SPI_Loop refers to SPI", 10.),
        ]);
        let cs: Vec<_> = p
            .lines
            .iter()
            .flat_map(|l| l.characters().iter().cloned())
            .collect();
        p.lines = vec![line(&cs).unwrap()];
        let mut ps = vec![p];
        technical::split(&mut ps, &mut RandomDebugIdSource).unwrap();
        assert_eq!(
            ps.iter().map(working_text).collect::<Vec<_>>(),
            [
                "BL_CAN_Loop",
                "refers to CAN",
                "BL_SPI_Loop",
                "refers to SPI"
            ]
        );
        for pair in ps.chunks_exact(2) {
            assert_eq!(pair[0].structured_role, Some(Role::FixedLabel));
            assert!(matches!(
                pair[1].structured_role,
                Some(Role::Definition { .. })
            ));
        }
    }

    #[test]
    fn aligned_values_do_not_absorb_following_prose() {
        let mut ps = vec![technical_rows(&[
            ("X = 1: USART", 10.),
            ("X = 2: SPI", 10.),
            ("Example: read the ID", 10.),
        ])];
        technical::split(&mut ps, &mut RandomDebugIdSource).unwrap();
        assert_eq!(
            ps.iter().map(working_text).collect::<Vec<_>>(),
            ["X = 1:", "USART", "X = 2:", "SPI", "Example: read the ID"]
        );
    }

    #[test]
    fn technical_lists_exclude_tables_equations_and_isolated_markers() {
        let mut table = technical_rows(&[("X = 1: USART", 10.), ("X = 2: SPI", 10.)]);
        let mut formula = table.clone();
        table.raw_layout_label = "table_text".into();
        formula.lines[0].characters_mut()[0].set_formula_layout_id(Some(LayoutId(3)));
        let mut ps = vec![
            table,
            formula,
            technical_rows(&[("X = 1: USART", 10.), ("X = 2: SPI", 25.)]),
            technical_rows(&[("This means a", 10.), ("value of 1.", 10.)]),
            technical_rows(&[("X = 1", 10.), ("X = 2", 10.)]),
        ];
        technical::split(&mut ps, &mut RandomDebugIdSource).unwrap();
        assert_eq!(ps.len(), 5);
        assert!(ps.iter().all(|p| p.structured_role.is_none()));
    }

    #[test]
    fn split_lowered_variable_only_at_a_real_bullet_gutter() {
        let mut p = block();
        let mut chars = vec![
            glyph("•", area(0., 40., 4.)),
            glyph(" ", area(4., 40., 24.)),
            glyph("t", area(24., 40., 27.)),
            glyph(
                "A",
                BoundingBox {
                    x: 27.,
                    y: 38.,
                    x2: 32.,
                    y2: 46.,
                },
            ),
            glyph(" ", area(32., 40., 35.)),
            glyph("is the time", area(35., 40., 89.)),
        ];
        p.lines = vec![line(&chars).unwrap()];
        let mut ps = vec![p.clone()];
        technical::symbols(&mut ps, &mut RandomDebugIdSource).unwrap();
        assert_eq!(ps.len(), 2);
        assert_eq!(ps[0].structured_role, Some(Role::FixedLabel));
        assert_eq!(working_text(&ps[1]), "is the time");
        chars[3] = glyph("A", area(27., 40., 32.));
        p.lines = vec![line(&chars).unwrap()];
        let mut ps = vec![p];
        technical::symbols(&mut ps, &mut RandomDebugIdSource).unwrap();
        assert_eq!(ps.len(), 1);
    }

    #[test]
    fn rotated_label_requires_a_figure_and_preserves_original_glyph_direction() {
        let mut p = block();
        p.raw_layout_label = "fallback_line".into();
        let rows: Vec<_> = ["Bus", "Mat", "rix"]
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let b = area(20., 20. + i as f64 * 10., 28.);
                let c = glyph(s, b);
                line(&[ParagraphFinderCharacter::new(
                    *c.style(),
                    b,
                    c.render_order().clone(),
                    10.,
                    true,
                    None,
                    false,
                    None,
                    c.payload().clone(),
                )])
                .unwrap()
            })
            .rev()
            .collect();
        p.lines = rows;
        p.update(true).unwrap();
        let mut ps = vec![p];
        diagram_labels(&mut ps, &[]).unwrap();
        assert!(ps[0].vertical);
        let figure = ParagraphFinderLayoutRegion::new(
            LayoutId(3),
            BoundingBox {
                x: 0.,
                y: 0.,
                x2: 60.,
                y2: 60.,
            },
            "figure".into(),
        );
        diagram_labels(&mut ps, &[figure]).unwrap();
        assert_eq!(ps[0].unicode.as_deref(), Some("BusMatrix"));
        assert!(ps[0].all_chars().iter().all(|c| *c.vertical()));
        assert!(!ps[0].vertical);
    }

    #[test]
    fn preserve_lowered_equation_but_translate_its_introduction() {
        let mut p = block();
        let mut cs = vec![
            glyph("t", area(0., 40., 4.)),
            glyph(
                "TS",
                BoundingBox {
                    x: 4.,
                    y: 38.,
                    x2: 12.,
                    y2: 46.,
                },
            ),
            glyph(" ", area(12., 40., 15.)),
            glyph("=", area(15., 40., 20.)),
            glyph(" tA + tAck", area(20., 40., 62.)),
            glyph(",", area(62., 40., 64.)),
            glyph(" ", area(64., 40., 67.)),
            glyph("where:", area(67., 40., 95.)),
        ];
        for (len, count) in [(8, 2), (5, 1)] {
            p.lines = vec![line(&cs[..len]).unwrap()];
            let mut ps = vec![p.clone()];
            technical::symbols(&mut ps, &mut RandomDebugIdSource).unwrap();
            assert_eq!(ps.len(), count);
            assert_eq!(ps[0].structured_role, Some(Role::FixedLabel));
            assert_eq!(ps[0].lines[0].characters()[1].bounding_box().y, 38.);
            if count == 2 {
                assert_eq!(working_text(&ps[1]), "where:");
            }
        }
        cs[7] = glyph("please see below", area(67., 40., 140.));
        p.lines = vec![line(&cs).unwrap()];
        let mut ps = vec![p];
        technical::symbols(&mut ps, &mut RandomDebugIdSource).unwrap();
        assert!(ps[0].structured_role.is_none());
    }
}
