//! Recover technical lists before line boundaries are discarded by translation.
use super::*;

// Histogram separators can vanish when italic glyphs or superscripts overlap.
// Only trust a baseline drop accompanied by a return to the left margin.
fn physical_rows(p: &WorkingParagraph) -> Vec<&[ParagraphFinderCharacter]> {
    let mut rows = Vec::new();
    for l in &p.lines {
        let cs = l.characters();
        let mut start = 0;
        let mut last: Option<&BoundingBox> = None;
        for (i, c) in cs.iter().enumerate() {
            if is_space(c) {
                continue;
            }
            let b = c.bounding_box();
            if let Some(prev) = last {
                let h = (prev.y2 - prev.y).max(b.y2 - b.y);
                if h > 0. && prev.y - b.y > 0.72 * h && prev.x2 - b.x > h {
                    rows.push(&cs[start..i]);
                    start = i;
                }
            }
            last = Some(b);
        }
        if start < cs.len() {
            rows.push(&cs[start..]);
        }
    }
    rows
}

static MARK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^\s*(?:(?<dash>[-–—•▪])\s+|(?<key>[A-Za-z][A-Za-z0-9_]*)\s*=\s*(?:0[xX][\da-fA-F]+|[0-9]+)\s*[:：]\s*|(?<term>[A-Za-z][A-Za-z0-9_./-]*)\s+(?:refers to|indicates|denotes|means)\s+|(?<number>[0-9]{1,3}[.)])\s+)"
).unwrap()
});

fn marker(s: &str) -> Option<(&str, usize)> {
    let m = MARK.captures(s)?;
    let end = m.get(0)?.end();
    if s[end..].trim().is_empty() {
        return None;
    }
    if let Some(k) = m.name("key") {
        return Some((k.as_str(), end));
    }
    if let Some(k) = m.name("term") {
        if !k
            .as_str()
            .contains(['_', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9'])
        {
            return None;
        }
        return Some(("@term", s.len() - s[k.end()..].trim_start().len()));
    }
    Some((
        if m.name("dash").is_some() {
            "@dash"
        } else {
            "@number"
        },
        end,
    ))
}

fn boundary(cs: &[ParagraphFinderCharacter], bytes: usize) -> Option<usize> {
    let mut len = 0;
    for (i, c) in cs.iter().enumerate() {
        len += c.char_unicode_cow()?.len();
        if len == bytes && i + 1 < cs.len() {
            return Some(i + 1);
        }
        if len > bytes {
            return None;
        }
    }
    None
}

pub(super) fn split(
    paras: &mut Vec<WorkingParagraph>,
    ids: &mut dyn DebugIdSource,
) -> Result<(), StageError> {
    let mut result = Vec::with_capacity(paras.len());
    for p in paras.drain(..) {
        if p.structured_role.is_some()
            || !matches!(
                p.raw_layout_label.as_str(),
                "plain text" | "text" | "paragraph_hybrid"
            )
            || !visible(&p)
        {
            result.push(p);
            continue;
        }
        // Borrow source glyphs. Clone only when a list is confirmed.
        let rows = physical_rows(&p);
        if rows.len() < 2 {
            result.push(p);
            continue;
        }
        let texts: Vec<_> = rows.iter().map(|r| text_chars(r)).collect();
        let marks: Vec<_> = texts.iter().map(|s| marker(s)).collect();
        // Two aligned markers of the same family, on distinct baselines.
        let mut seen = HashMap::new();
        let mut confirmed = vec![false; rows.len()];
        for (i, m) in marks.iter().enumerate() {
            if let Some((kind, _)) = m {
                let b = rows[i][0].bounding_box();
                if let Some((x, y, j)) = seen.insert(kind, (b.x, b.y, i)) {
                    if (b.x - x).abs() < 3. && y > b.y + 1. {
                        confirmed[j] = true;
                        confirmed[i] = true;
                    }
                }
            }
        }
        if !confirmed.contains(&true) {
            result.push(p);
            continue;
        }
        // Keep isolated lookalikes in running text. A parent bullet may
        // introduce a confirmed, more deeply indented list.
        let marks: Vec<_> = marks
            .into_iter()
            .enumerate()
            .map(|(i, m)| {
                m.filter(|(kind, _)| {
                    confirmed[i]
                        || (*kind == "@dash"
                            && confirmed.get(i + 1) == Some(&true)
                            && rows[i + 1][0].bounding_box().x > rows[i][0].bounding_box().x + 3.)
                })
            })
            .collect();
        let mut first = true;
        let mut i = 0;
        while i < rows.len() {
            let mut stop = i + 1;
            while stop < rows.len() && marks[stop].is_none() {
                // An example following a definition starts its own block.
                if stop == i + 1
                    && matches!(marks[i], Some(("@dash" | "@term", _)))
                    && ["Example:", "For example,"]
                        .iter()
                        .any(|prefix| texts[stop].trim_start().starts_with(*prefix))
                {
                    break;
                }
                // A new left-aligned paragraph after a value list is not a continuation.
                if let Some((kind, _)) = marks[i] {
                    if !kind.starts_with('@')
                        && rows[stop][0].bounding_box().x <= rows[i][0].bounding_box().x + 2.
                    {
                        break;
                    }
                }
                stop += 1;
            }
            let mut body = rows[i..stop]
                .iter()
                .map(|r| line(r))
                .collect::<Result<Vec<_>, _>>()?;
            let cs = rows[i];
            let mut debug = if first { p.debug_id.clone() } else { id(ids)? };
            first = false;
            if let Some((_, bytes)) = marks[i]
                && bytes > 0
                && let Some(start) = boundary(cs, bytes)
            {
                let end = cs[..start].iter().rposition(|c| !is_space(c)).unwrap() + 1;
                result.push(part(&p, vec![line(&cs[..end])?], Role::FixedLabel, debug));
                debug = id(ids)?;
                body[0] = line(&cs[start..])?;
            }
            // A styled trailing blank otherwise becomes a protected span
            // that can have a much larger advance than a normal space.
            if let Some(last) = body.last_mut() {
                let glyphs = last.characters();
                if let Some(end) = glyphs.iter().rposition(|c| !is_space(c))
                    && end + 1 < glyphs.len()
                {
                    *last = line(&glyphs[..=end])?;
                }
            }
            let baseline = body[0].characters()[0].bounding_box().y;
            result.push(part(&p, body, Role::Definition { baseline }, debug));
            i = stop;
        }
    }
    *paras = result;
    Ok(())
}

// Keep the bullet and the lowered variable in the source font. A wrapped
// translation then has its own slot, independent of the bullet's gutter.
fn variable_end(cs: &[ParagraphFinderCharacter]) -> Option<usize> {
    if cs.first()?.char_unicode_cow()?.as_ref() != "•" {
        return None;
    }
    let start = cs[1..].iter().position(|c| !is_space(c))? + 1;
    let base = cs[start].bounding_box();
    let h = base.y2 - base.y;
    if base.x - cs[0].bounding_box().x2 < h
        || !cs[start]
            .char_unicode_cow()?
            .chars()
            .all(|c| c.is_ascii_alphabetic())
    {
        return None;
    }
    let end = cs[start + 1..].iter().position(is_space)? + start + 1;
    if !(1..=5).contains(&(end - start - 1))
        || !cs[start + 1..end].iter().all(|c| {
            let b = c.bounding_box();
            b.y < base.y - 0.08 * h
                && b.y2 - b.y < h * 0.95
                && c.char_unicode_cow()
                    .is_some_and(|s| s.chars().all(|c| c.is_ascii_alphanumeric()))
        })
    {
        return None;
    }
    let tail = text_chars(&cs[end..]);
    let tail = tail.trim_start();
    if !tail.starts_with("is ") && !tail.starts_with("= ") {
        return None;
    }
    Some(end)
}

// Retain a typeset assignment as source glyphs, including its subscripts.
// A following "where:" belongs to prose and must remain translatable.
fn equation_end(cs: &[ParagraphFinderCharacter]) -> Option<usize> {
    let base = cs.first()?.bounding_box();
    let height = base.y2 - base.y;
    if height <= 0.
        || !cs
            .iter()
            .any(|c| c.char_unicode_cow().as_deref() == Some("="))
    {
        return None;
    }
    let text = text_chars(cs);
    static EQUATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^([A-Za-zΑ-ω][A-Za-zΑ-ω0-9]{0,6}\s*=\s*[A-Za-zΑ-ω0-9]{1,7}(?:\s*[+*/×÷−-]\s*[A-Za-zΑ-ω0-9]{1,7})+)(?:([,;])\s*(?i:where)\s*[:：]?)?\s*$"
    ).unwrap()
    });
    let m = EQUATION.captures(&text)?;
    let end = match m.get(2) {
        Some(separator) => boundary(cs, separator.end())?,
        None => cs.len(),
    };
    cs[..end]
        .iter()
        .any(|c| {
            let b = c.bounding_box();
            b.y < base.y - 0.08 * height
                && b.y2 - b.y < height * 0.95
                && c.char_unicode_cow()
                    .is_some_and(|s| s.chars().any(char::is_alphanumeric))
        })
        .then_some(end)
}

pub(super) fn symbols(
    ps: &mut Vec<WorkingParagraph>,
    ids: &mut dyn DebugIdSource,
) -> Result<(), StageError> {
    let mut out = Vec::with_capacity(ps.len());
    for mut p in ps.drain(..) {
        if p.structured_role.is_none()
            && p.raw_layout_label == "plain text"
            && visible(&p)
            && let Some(cs) = p.lines.first().map(|l| l.characters())
            && let Some(end) = variable_end(cs).or_else(|| {
                if p.lines.len() == 1 {
                    equation_end(cs)
                } else {
                    None
                }
            })
        {
            let Some(start) = cs[end..].iter().position(|c| !is_space(c)).map(|n| n + end) else {
                p.structured_role = Some(Role::FixedLabel);
                out.push(p);
                continue;
            };
            let baseline = cs[start].bounding_box().y;
            let label = line(&cs[..end])?;
            let body = line(&cs[start..])?;
            out.push(part(&p, vec![label], Role::FixedLabel, p.debug_id.clone()));
            p.lines[0] = body;
            p.debug_id = id(ids)?;
            p.structured_role = Some(Role::Definition { baseline });
            p.raw_layout_label = "hanging_definition".into();
        }
        out.push(p);
    }
    *ps = out;
    Ok(())
}

fn acronym_list(s: &str) -> bool {
    let s = s.trim_end_matches(['.', ',', '…', ' ']);
    s.contains(',')
        && s.split(',').all(|part| {
            let part = part.trim();
            (2..=12).contains(&part.len())
                && part
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                && part.bytes().any(|b| b.is_ascii_uppercase())
        })
}

pub(in crate::stages::paragraph_finder) fn diagram_labels(
    ps: &mut [WorkingParagraph],
    layouts: &[ParagraphFinderLayoutRegion],
) -> Result<(), StageError> {
    let figures: Vec<_> = layouts
        .iter()
        .filter(|l| l.class_name() == "figure")
        .map(|l| l.bounding_box())
        .collect();
    for p in ps {
        if p.raw_layout_label == "hanging_definition" {
            if let Some(b) = &mut p.bounding_box {
                b.x = p.lines[0].bounding_box().x;
            }
            p.first_line_indent = false;
        }
        if p.raw_layout_label != "fallback_line"
            || p.scope != RenderScope::PageMainStream
            || p.structured_role.is_some()
        {
            continue;
        }
        let Some(b) = p.bounding_box else {
            continue;
        };
        if !figures
            .iter()
            .any(|f| b.x >= f.x && b.y >= f.y && b.x2 <= f.x2 && b.y2 <= f.y2)
        {
            continue;
        }
        if !p.vertical {
            if visible(p) && acronym_list(&working_text(p)) {
                p.structured_role = Some(Role::FixedLabel);
            }
            continue;
        }
        // Only a single bottom-to-top Latin word, never drawing IDs or equations.
        let mut cs: Vec<_> = p
            .lines
            .iter()
            .flat_map(|l| l.characters())
            .filter(|c| !is_space(c))
            .cloned()
            .collect();
        if !(3..=32).contains(&cs.len()) {
            continue;
        }
        cs.sort_by(|a, b| a.bounding_box().y.total_cmp(&b.bounding_box().y));
        let first = cs[0].bounding_box();
        if !cs.iter().all(|c| {
            *c.vertical()
                && c.style() == cs[0].style()
                && c.formula_layout_id().is_none()
                && (c.bounding_box().x - first.x).abs() < 0.25
                && c.char_unicode_cow()
                    .is_some_and(|s| s.chars().all(|c| c.is_ascii_alphabetic()))
        }) || !cs
            .windows(2)
            .all(|w| (w[0].bounding_box().y2 - w[1].bounding_box().y).abs() < 0.6)
        {
            continue;
        }
        let text = text_chars(&cs);
        if !text.bytes().any(|b| b.is_ascii_lowercase()) {
            continue;
        }
        p.bounding_box = Some(union_boxes(
            &cs.iter().map(|c| *c.bounding_box()).collect::<Vec<_>>(),
        )?);
        p.lines = vec![line(&cs)?];
        p.unicode = Some(text);
        p.vertical = false;
        p.raw_layout_label = "rotated_figure_label".into();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn preserve_only_identifier_lists() {
        for s in ["ADC, SPI, USART,", "TIM, DAC...", "I2C, SPI"] {
            assert!(super::acronym_list(s));
        }
        for s in ["DMA", "ADC, timer", "1, 2", "AHB peripherals:"] {
            assert!(!super::acronym_list(s));
        }
    }
}
