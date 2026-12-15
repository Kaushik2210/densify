//! XMP packets: finding GPS properties and blanking them out. Removed text is
//! replaced by spaces (legal XML whitespace), so packets keep their size and
//! nothing that points past them moves.

/// Namespaces whose `GPS…` properties hold a location.
const GPS_NAMESPACES: [&str; 2] = ["http://ns.adobe.com/exif/1.0/", "http://cipa.jp/exif/1.0/"];

/// Prefixes the packet binds to the EXIF namespaces.
fn gps_prefixes(xmp: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = xmp;
    while let Some(at) = rest.find("xmlns:") {
        rest = &rest[at + 6..];
        let Some(eq) = rest.find('=') else { break };
        let prefix = rest[..eq].trim();
        let value = rest[eq + 1..].trim_start();
        let Some(quote) = value.chars().next().filter(|c| *c == '"' || *c == '\'') else {
            continue;
        };
        let Some(end) = value[1..].find(quote) else {
            continue;
        };
        if GPS_NAMESPACES.contains(&&value[1..1 + end])
            && !prefix.is_empty()
            && !found.iter().any(|p| p == prefix)
        {
            found.push(prefix.to_string());
        }
    }
    found
}

/// Byte ranges of every GPS property: attributes (`exif:GPSLatitude="…"`,
/// with the whitespace before them) and elements (`<exif:GPSLatitude>…</…>`).
fn gps_ranges(xmp: &str) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    for prefix in gps_prefixes(xmp) {
        let needle = format!("{prefix}:GPS");
        let mut from = 0;
        while let Some(rel) = xmp[from..].find(&needle) {
            let at = from + rel;
            from = at + needle.len();
            let name_end = xmp[at..]
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == ':' || c == '_' || c == '-'))
                .map_or(xmp.len(), |n| at + n);
            let name = &xmp[at..name_end];
            if at > 0 && xmp.as_bytes()[at - 1] == b'<' {
                // Element: up to "/>" if self-closing, else the matching end tag.
                let open_end = match xmp[name_end..].find('>') {
                    Some(n) => name_end + n + 1,
                    None => continue,
                };
                let end = if xmp[..open_end].ends_with("/>") {
                    open_end
                } else {
                    let close = format!("</{name}>");
                    match xmp[open_end..].find(&close) {
                        Some(n) => open_end + n + close.len(),
                        None => continue,
                    }
                };
                ranges.push(at - 1..end);
                from = end;
            } else if at > 0 && xmp.as_bytes()[at - 1].is_ascii_whitespace() {
                // Attribute: name, '=', quoted value.
                let after = &xmp[name_end..];
                let trimmed = after.trim_start();
                let Some(value) = trimmed.strip_prefix('=') else {
                    continue;
                };
                let value = value.trim_start();
                let Some(quote) = value.chars().next().filter(|c| *c == '"' || *c == '\'') else {
                    continue;
                };
                let value_start = xmp.len() - value.len();
                let Some(close) = xmp[value_start + 1..].find(quote) else {
                    continue;
                };
                let end = value_start + 1 + close + 1;
                ranges.push(at - 1..end);
                from = end;
            }
        }
    }
    ranges
}

/// Whether the packet holds any GPS property.
pub fn has_gps(xmp: &[u8]) -> bool {
    std::str::from_utf8(xmp).is_ok_and(|s| !gps_ranges(s).is_empty())
}

/// Blank out every GPS property in place. Returns whether anything changed.
/// Packets that aren't UTF-8 are left alone (and [`has_gps`] reports false for
/// them, so callers checking the result can tell).
pub fn strip_gps(xmp: &mut [u8]) -> bool {
    let ranges = match std::str::from_utf8(xmp) {
        Ok(s) => gps_ranges(s),
        Err(_) => return false,
    };
    for r in &ranges {
        xmp[r.clone()].fill(b' ');
    }
    !ranges.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACKET: &str = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="" xmlns:exif="http://ns.adobe.com/exif/1.0/"
    xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:GCamera="http://ns.google.com/photos/1.0/camera/"
    exif:GPSLatitude="37,46.499N" exif:ExposureTime="1/100"
    exif:GPSLongitude = '122,25.164W' GCamera:MotionPhoto="1">
   <exif:GPSAltitude>12/1</exif:GPSAltitude>
   <exif:GPSVersionID/>
   <exif:GPSTimeStamp rdf:parseType="Resource"><xmp:x>1</xmp:x></exif:GPSTimeStamp>
   <xmp:CreateDate>2024-06-01T12:00:00</xmp:CreateDate>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#;

    #[test]
    fn blanks_attributes_and_elements_in_place() {
        let mut x = PACKET.as_bytes().to_vec();
        assert!(has_gps(&x));
        assert!(strip_gps(&mut x));
        assert_eq!(x.len(), PACKET.len());
        let s = String::from_utf8(x.clone()).unwrap();
        assert!(!s.contains("GPS"), "{s}");
        assert!(!s.contains("37,46"));
        for kept in [
            r#"exif:ExposureTime="1/100""#,
            r#"GCamera:MotionPhoto="1""#,
            "<xmp:CreateDate>2024-06-01T12:00:00</xmp:CreateDate>",
            "</rdf:Description>",
        ] {
            assert!(s.contains(kept), "lost {kept}");
        }
        assert!(!has_gps(&x));
        assert!(!strip_gps(&mut x));
    }

    #[test]
    fn follows_the_namespace_not_the_prefix() {
        let other = r#"<rdf:Description xmlns:e="http://ns.adobe.com/exif/1.0/" xmlns:exif="urn:not-exif"
            e:GPSLatitude="1" exif:GPSLatitude="kept"/>"#;
        let mut x = other.as_bytes().to_vec();
        assert!(strip_gps(&mut x));
        let s = String::from_utf8(x).unwrap();
        assert!(!s.contains(r#"e:GPSLatitude="1""#));
        assert!(s.contains(r#"exif:GPSLatitude="kept""#));
        assert!(!has_gps(PACKET.replace("GPS", "Gps").as_bytes()));
    }
}
