//! **A performer's portrait, as the person page and the two windows that grow out of it share it**: the
//! rect it is handed over by, its large version, who it is of for the photo service, and its drawing.

use plx_data::person::Person;
use plx_plex::plex::mray::photos::Who;
use plx_ui::widgets::{self, Art};
use plx_ui::{theme, Painter, Rect};
use std::os::raw::c_int;

/// The size the header draws the portrait at, so the window opens with a picture that is there.
pub(crate) const PORTRAIT_RES: (c_int, c_int) = (300, 300);

/// The rect a page handed over in an argument, bit-preserving.
pub(crate) fn from_bits(bits: [u32; 4]) -> Rect {
    let [x, y, w, h] = bits.map(f32::from_bits);
    Rect::new(x, y, w, h)
}

/// Who the photo service is asked for.
pub(crate) fn who(p: &Person) -> Who {
    Who { tmdb: p.tmdb, name: p.name.clone(), born: p.born.clone() }
}

/// The portrait's address in a size worth a large frame: TMDB's come in fixed sizes, a server's
/// portrait has one address.
pub(crate) fn large(portrait: &str) -> String {
    portrait.replace("/t/p/h632/", "/t/p/w780/")
}

/// The portrait in `r`, sharp once its large version lands, the header's own picture until then.
pub(crate) fn draw_portrait(p: Painter, sid: u16, portrait: &str, big: &str, r: Rect, rad: f32, res: (c_int, c_int), f: f32) {
    let small = Art::Person { sid, key: portrait, res: PORTRAIT_RES };
    let image = widgets::resolve_card_art(p, r, &Art::Person { sid, key: big, res });
    if image.tex == 0 || image.shown < 1.0 {
        widgets::card(p, r, small, rad, false, 1.0, f);
    }
    if image.tex != 0 {
        p.alpha(image.shown).tex_carded(image.tex, widgets::art_uv(&small, image.w, image.h, r), r, rad, theme::TINT_WHITE, f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_large_portrait_is_asked_for_in_a_size_that_exists() {
        assert_eq!(large("https://image.tmdb.org/t/p/h632/a.jpg"), "https://image.tmdb.org/t/p/w780/a.jpg");
        assert_eq!(large("https://metadata-static.plex.tv/a/people/1.jpg"), "https://metadata-static.plex.tv/a/people/1.jpg");
    }
}
