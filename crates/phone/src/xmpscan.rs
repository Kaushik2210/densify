//! Just enough XMP reading to find named properties and patch numbers in
//! place. Prefixes are resolved through their namespaces, since files may bind
//! any prefix.

use std::ops::Range;

/// Prefixes bound to `namespace` in the packet.
pub fn prefixes(xmp: &str, namespace: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = xmp;
    while let Some(at) = rest.find("xmlns:") {
        rest = &rest[at + 6..];
        let Some(eq) = rest.find('=') else { break };
        let prefix = rest[..eq].trim().to_string();
        let value = rest[eq + 1..].trim_start();
        let Some(q) = value.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            continue;
        };
        if value[1..].split(q).next() == Some(namespace) && !found.contains(&prefix) {
            found.push(prefix);
        }
    }
    found
}

/// A property's value and where it is in the packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Value {
    pub text: String,
    pub range: Range<usize>,
}

/// The value of attribute `name` (qualified, e.g. "GCamera:MotionPhoto")
/// within `xmp[within]`.
pub fn attribute(xmp: &str, within: Range<usize>, name: &str) -> Option<Value> {
    let hay = &xmp[within.clone()];
    let mut from = 0;
    while let Some(i) = hay[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        let before_ok = at == 0 || hay.as_bytes()[at - 1].is_ascii_whitespace();
        let rest = &hay[at + name.len()..];
        let trimmed = rest.trim_start();
        if !before_ok || !trimmed.starts_with('=') {
            continue;
        }
        let v = trimmed[1..].trim_start();
        let Some(q) = v.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            continue;
        };
        let start = within.start + (hay.len() - v.len()) + 1;
        let len = v[1..].find(q)?;
        return Some(Value {
            text: xmp[start..start + len].to_string(),
            range: start..start + len,
        });
    }
    None
}

/// The text of element `<name>…</name>` within `xmp[within]`.
pub fn element(xmp: &str, within: Range<usize>, name: &str) -> Option<Value> {
    let hay = &xmp[within.clone()];
    let open = format!("<{name}>");
    let at = hay.find(&open)? + open.len();
    let len = hay[at..].find(&format!("</{name}>"))?;
    let start = within.start + at;
    Some(Value {
        text: xmp[start..start + len].trim().to_string(),
        range: start..start + len,
    })
}

/// A property given either as an attribute or as an element, with any of the
/// prefixes bound to `namespace`.
pub fn property(xmp: &str, namespace: &str, local: &str) -> Option<Value> {
    prefixes(xmp, namespace).into_iter().find_map(|p| {
        let name = format!("{p}:{local}");
        attribute(xmp, 0..xmp.len(), &name).or_else(|| element(xmp, 0..xmp.len(), &name))
    })
}

/// The ranges of every `<prefix:local …>` start tag (up to and including '>').
pub fn tags(xmp: &str, prefix: &str, local: &str) -> Vec<Range<usize>> {
    let open = format!("<{prefix}:{local}");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = xmp[from..].find(&open) {
        let at = from + i;
        let after = xmp.as_bytes().get(at + open.len()).copied().unwrap_or(b'>');
        from = at + open.len();
        if !(after.is_ascii_whitespace() || after == b'>' || after == b'/') {
            continue;
        }
        let Some(end) = xmp[at..].find('>') else {
            break;
        };
        out.push(at..at + end + 1);
        from = at + end + 1;
    }
    out
}

/// Replace values (ranges into `xmp`) with new text, then add or remove
/// whitespace between tags so the packet keeps its length. `None` if the
/// difference can't be absorbed.
pub fn patch_same_length(xmp: &[u8], edits: &[(Range<usize>, String)]) -> Option<Vec<u8>> {
    let mut edits = edits.to_vec();
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = xmp.to_vec();
    for (r, text) in &edits {
        out.splice(r.clone(), text.bytes());
    }
    let target = xmp.len();
    if out.len() < target {
        // Pad where XMP writers leave room: before the packet trailer, else
        // before the closing meta tag.
        let s = String::from_utf8_lossy(&out);
        let at = s
            .find("<?xpacket end")
            .or_else(|| s.find("</x:xmpmeta>"))
            .unwrap_or(out.len());
        let pad = target - out.len();
        out.splice(at..at, std::iter::repeat_n(b' ', pad));
    } else if out.len() > target {
        let mut excess = out.len() - target;
        // Take whitespace from runs between tags ("> … <"), longest first.
        let mut runs = whitespace_between_tags(&out);
        runs.sort_by_key(|r| std::cmp::Reverse(r.len()));
        let mut cuts = Vec::new();
        for r in runs {
            if excess == 0 {
                break;
            }
            let take = r.len().min(excess);
            cuts.push(r.start..r.start + take);
            excess -= take;
        }
        if excess > 0 {
            return None;
        }
        cuts.sort_by_key(|r| std::cmp::Reverse(r.start));
        for c in cuts {
            out.drain(c);
        }
    }
    (out.len() == target).then_some(out)
}

fn whitespace_between_tags(x: &[u8]) -> Vec<Range<usize>> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < x.len() {
        if x[i] == b'>' {
            let start = i + 1;
            let mut j = start;
            while j < x.len() && x[j].is_ascii_whitespace() {
                j += 1;
            }
            if j > start && (j == x.len() || x[j] == b'<') {
                runs.push(start..j);
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    const X: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:Description xmlns:G="http://ns.google.com/photos/1.0/camera/" G:MotionPhoto="1"
      G:MicroVideoOffset = '1234'><G:Other>42</G:Other></rdf:Description>
      </x:xmpmeta>"#;
    const NS: &str = "http://ns.google.com/photos/1.0/camera/";

    #[test]
    fn finds_attributes_and_elements_by_namespace() {
        assert_eq!(prefixes(X, NS), vec!["G".to_string()]);
        assert_eq!(property(X, NS, "MotionPhoto").unwrap().text, "1");
        let off = property(X, NS, "MicroVideoOffset").unwrap();
        assert_eq!(off.text, "1234");
        assert_eq!(&X[off.range], "1234");
        assert_eq!(property(X, NS, "Other").unwrap().text, "42");
        assert_eq!(property(X, NS, "Missing"), None);
        assert_eq!(property(X, "urn:other", "MotionPhoto"), None);
        assert_eq!(tags(X, "G", "Other").len(), 1);
    }

    #[test]
    fn patches_keep_the_packet_length() {
        let off = property(X, NS, "MicroVideoOffset").unwrap();
        let shorter = patch_same_length(X.as_bytes(), &[(off.range.clone(), "99".into())]).unwrap();
        assert_eq!(shorter.len(), X.len());
        let s = String::from_utf8(shorter).unwrap();
        assert_eq!(property(&s, NS, "MicroVideoOffset").unwrap().text, "99");

        let longer =
            patch_same_length(X.as_bytes(), &[(off.range.clone(), "123456".into())]).unwrap();
        assert_eq!(longer.len(), X.len());
        let s = String::from_utf8(longer).unwrap();
        assert_eq!(property(&s, NS, "MicroVideoOffset").unwrap().text, "123456");
        assert!(s.ends_with("</x:xmpmeta>"));

        // No room to absorb growth.
        let tight = r#"<a b="1"/>"#;
        assert_eq!(
            patch_same_length(tight.as_bytes(), &[(6..7, "12".into())]),
            None
        );
    }
}
