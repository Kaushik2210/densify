//! iPhone Live Photos: a still (HEIC or JPEG) and a short MOV. Photos links
//! them by a content identifier that both carry: in the still's Apple
//! MakerNote, and in the MOV's `com.apple.quicktime.content.identifier`.
//!
//! Pairing is plain Rust so the browser can do it before anything uploads.

use densify_image::exif::apple_content_identifier;

use crate::heif::{self, Heif};
use crate::quicktime;

/// The content identifier of a still: HEIC, JPEG or JPEG XL (an output).
pub fn still_identifier(data: &[u8]) -> Option<String> {
    if heif::is_heic(data) {
        let exif = Heif::parse(data).ok()?.exif()?;
        apple_content_identifier(&exif)
    } else if data.starts_with(&[0xFF, 0xD8]) {
        let r = densify_image::jpeg::exif_range(data)?;
        apple_content_identifier(&data[r])
    } else {
        let (_, exif) = densify_image::jxl_boxes(data)
            .into_iter()
            .find(|(k, _)| k == b"Exif")?;
        apple_content_identifier(exif.get(4..)?)
    }
}

/// The content identifier of a Live Photo's video.
pub fn video_identifier(data: &[u8]) -> Option<String> {
    quicktime::content_identifier(data).ok().flatten()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Still,
    Video,
}

/// A file that could be half of a Live Photo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Path as given (any separators); pairing by name compares folder and stem.
    pub name: String,
    pub role: Role,
    pub content_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    /// Indexes into the candidates.
    pub still: usize,
    pub video: usize,
    /// Set when both halves carry the same identifier.
    pub content_id: Option<String>,
}

fn folder_and_stem(name: &str) -> (String, String) {
    let name = name.replace('\\', "/").to_lowercase();
    let (dir, file) = name.rsplit_once('/').unwrap_or(("", &name));
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    (dir.to_string(), stem.to_string())
}

/// Pair stills with videos: by content identifier first, then by the same
/// name in the same folder when the identifiers don't contradict it. Anything
/// ambiguous stays unpaired.
pub fn pair(candidates: &[Candidate]) -> Vec<Pair> {
    let mut used = vec![false; candidates.len()];
    let mut pairs = Vec::new();
    let of = |role: Role| -> Vec<usize> {
        (0..candidates.len())
            .filter(|&i| candidates[i].role == role)
            .collect()
    };
    let (stills, videos) = (of(Role::Still), of(Role::Video));
    for &s in &stills {
        let Some(id) = &candidates[s].content_id else {
            continue;
        };
        let same_still: Vec<usize> = stills
            .iter()
            .copied()
            .filter(|&o| candidates[o].content_id.as_ref() == Some(id))
            .collect();
        let same_video: Vec<usize> = videos
            .iter()
            .copied()
            .filter(|&v| candidates[v].content_id.as_ref() == Some(id))
            .collect();
        if let ([_], [v]) = (&same_still[..], &same_video[..]) {
            used[s] = true;
            used[*v] = true;
            pairs.push(Pair {
                still: s,
                video: *v,
                content_id: Some(id.clone()),
            });
        }
    }
    for &s in &stills {
        if used[s] {
            continue;
        }
        let key = folder_and_stem(&candidates[s].name);
        let compatible = |a: &Option<String>, b: &Option<String>| match (a, b) {
            (Some(x), Some(y)) => x == y,
            _ => true,
        };
        let same_name_stills = stills
            .iter()
            .filter(|&&o| !used[o] && folder_and_stem(&candidates[o].name) == key)
            .count();
        let matches: Vec<usize> = videos
            .iter()
            .copied()
            .filter(|&v| !used[v] && folder_and_stem(&candidates[v].name) == key)
            .collect();
        if let [v] = matches[..]
            && same_name_stills == 1
            && compatible(&candidates[s].content_id, &candidates[v].content_id)
        {
            used[s] = true;
            used[v] = true;
            let content_id = match (&candidates[s].content_id, &candidates[v].content_id) {
                (Some(a), Some(b)) if a == b => Some(a.clone()),
                _ => None,
            };
            pairs.push(Pair {
                still: s,
                video: v,
                content_id,
            });
        }
    }
    pairs.sort_by_key(|p| p.still);
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str, role: Role, id: Option<&str>) -> Candidate {
        Candidate {
            name: name.into(),
            role,
            content_id: id.map(Into::into),
        }
    }

    #[test]
    fn pairs_by_identifier_then_by_name() {
        let files = [
            c("trip/IMG_0001.HEIC", Role::Still, Some("A")),
            c("trip/renamed.MOV", Role::Video, Some("A")),
            c("trip/IMG_0002.JPG", Role::Still, None),
            c("trip/IMG_0002.MOV", Role::Video, None),
            // Same name but different identifiers: not a pair.
            c("trip/IMG_0003.HEIC", Role::Still, Some("B")),
            c("trip/IMG_0003.MOV", Role::Video, Some("C")),
            // Same name, other folder: not a pair.
            c("a/IMG_0004.HEIC", Role::Still, None),
            c("b/IMG_0004.MOV", Role::Video, None),
            // A video on its own.
            c("trip/IMG_0005.MOV", Role::Video, Some("D")),
        ];
        let pairs = pair(&files);
        assert_eq!(
            pairs,
            vec![
                Pair {
                    still: 0,
                    video: 1,
                    content_id: Some("A".into())
                },
                Pair {
                    still: 2,
                    video: 3,
                    content_id: None
                },
            ]
        );
    }

    #[test]
    fn ambiguous_names_stay_unpaired_but_duplicates_fall_back_to_names() {
        let files = [
            c("IMG_1.HEIC", Role::Still, Some("X")),
            c("IMG_1 copy.HEIC", Role::Still, Some("X")),
            c("IMG_1.MOV", Role::Video, Some("X")),
            c("x\\IMG_2.heic", Role::Still, None),
            c("x/IMG_2.JPG", Role::Still, None),
            c("x/IMG_2.mov", Role::Video, None),
        ];
        // Two stills claim "X", so the identifier alone can't decide; the
        // names can. Two stills named IMG_2 can't be told apart at all.
        assert_eq!(
            pair(&files),
            vec![Pair {
                still: 0,
                video: 2,
                content_id: Some("X".into())
            }]
        );
    }
}
