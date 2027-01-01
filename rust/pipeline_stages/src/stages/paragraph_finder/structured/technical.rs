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
