//! Which of the albums a song is on is its own here.

use crate::art::Place;
use crate::text::{re, sub};

/// A playlist a song was ripped from.
#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
pub struct Playlist {
    pub id: String,
    pub title: String,
}

/// A name's words, each with a space either side, whatever its case and punctuation.
fn words(name: &str) -> String {
    format!(" {} ", sub(re!(r"[\W_]+"), &name.to_lowercase().replace(['’', '\''], ""), " ").trim())
}

/// The song's place, from every album it's on (best first): on the album it says, else one
/// its playlist's title names, else one of yours, else the best.
pub fn choose(places: &[Place], album: Option<&str>, playlist: &str, yours: &[String]) -> Option<Place> {
    let on = |album: &str| places.iter().find(|p| words(&p.album) == words(album)).cloned();
    let titled = || places.iter().rev().filter(|p| words(playlist).contains(&words(&p.album)));
    let place = match album {
        Some(album) => on(album).unwrap_or_else(|| Place { album: album.into(), ..Default::default() }),
        None => titled()
            .max_by_key(|p| p.album.len())
            .cloned()
            .or_else(|| yours.iter().find_map(|a| on(a)))
            .or_else(|| places.first().cloned())?,
    };
    let album = yours.iter().find(|a| words(a) == words(&place.album)).cloned().unwrap_or(place.album);
    Some(Place { album, ..place })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_album_said_wins_then_the_playlists_then_yours_then_the_best() {
        let on = |album: &str, n| Some(Place { album: album.into(), track_no: Some(n), ..Default::default() });
        let places = [on("First", 1), on("Don't Forget About Me, Demos", 6), on("Me", 2)].map(Option::unwrap);
        let yours = ["Don’t Forget About Me, Demos".to_string()];
        let playlist = "dominic fike - don’t forget about me, demos (full album)";
        assert_eq!(choose(&places, Some("FIRST"), playlist, &yours), on("First", 1));
        assert_eq!(choose(&places, None, playlist, &[]), on("Don't Forget About Me, Demos", 6));
        assert_eq!(choose(&places, None, "chill vibes", &yours), on("Don’t Forget About Me, Demos", 6));
        assert_eq!(choose(&places, None, "", &[]), on("First", 1));
        assert_eq!(choose(&[], Some("Mixtape"), "", &[]).unwrap().album, "Mixtape");
        assert_eq!(choose(&[], None, "Mixtape", &[]), None);
    }
}
