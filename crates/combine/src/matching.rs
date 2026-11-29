//! Finding the same recording on another service.

use std::time::Duration;

use music::Track;

/// How far apart two lengths of one recording may be. Services trim silence differently.
const TOLERANCE: Duration = Duration::from_secs(3);

/// The id of the hit that is `wanted`: the one with its ISRC, else the closest in length among
/// those with its title and first artist.
pub fn best(wanted: &Track, hits: &[Track]) -> Option<String> {
    let playable = || hits.iter().filter(|hit| hit.playable);
    if let Some(isrc) = wanted.isrc.as_deref()
        && let Some(hit) = playable().find(|hit| {
            hit.isrc
                .as_deref()
                .is_some_and(|other| other.eq_ignore_ascii_case(isrc))
        })
    {
        return hit.id.clone();
    }
    let title = fold(base(&wanted.name));
    let artist = fold(wanted.artists.split(',').next().unwrap_or_default());
    playable()
        .filter(|hit| fold(base(&hit.name)) == title)
        .filter(|hit| fold(&hit.artists).contains(&artist))
        .filter(|hit| hit.duration.abs_diff(wanted.duration) <= TOLERANCE)
        .min_by_key(|hit| hit.duration.abs_diff(wanted.duration))
        .and_then(|hit| hit.id.clone())
}

/// A title without its bracketed or dashed afterthought ("(feat. …)", "- Remastered").
fn base(name: &str) -> &str {
    let end = name.find(['(', '[']).unwrap_or(name.len());
    let name = &name[..end];
    name.split(" - ").next().unwrap_or(name)
}

/// Lowercase letters and digits only, so punctuation and spacing never tell two titles apart.
fn fold(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
