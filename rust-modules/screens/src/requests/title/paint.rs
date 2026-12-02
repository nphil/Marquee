use super::super::about::{self, line};
use super::{facts, Ready, Sent};
use facts::{Act, Tone};
use plx_machine::machine::Measure;
use plx_platform::i18n::msg;
use plx_ui::consts::{MARGIN_X, SCR_W};
use plx_ui::text_view::TextView;
use plx_ui::theme::{self, hero, size, space};
use plx_ui::widgets::{self, Button, ControlGround, ControlStyle};
use plx_ui::{Crop, Env, Painter, Rect, View};

pub(super) const HERO_H: f32 = 760.0;
/// The side scrim's ceiling over a playing trailer.
const TRAILER_SCRIM_MAX: f32 = 0.85;
const ACTION_H: f32 = space::XL;
const ACTION_Y: f32 = HERO_H - space::LG - ACTION_H;

pub(super) fn pills<'a>(actions: &'a [facts::Action], top: f32, measure: &'a dyn Measure) -> impl Iterator<Item = (&'a facts::Action, Rect)> {
    let mut x = MARGIN_X;
    actions.iter().map(move |action| {
        let w = match action.act {
            Act::Details => ACTION_H,
            _ => Button::pill_w_measured(action.label, size::BODY, true, None, measure).max(hero::PLAY_MIN_W),
        };
        let r = Rect::new(x, top + ACTION_Y, w, ACTION_H);
        // The details segment is joined to the end of the pill it explains.
        x += w + if action.act == Act::Flight { 0.0 } else { space::SM };
        (action, r)
    })
}

/// The Download button while its title is in flight: one capsule that is the progress bar. The accent
/// fills from the left as far as `fill`, the label in dark ink over it and in light ink beside it, so
/// no letter is split by the edge's own colour. A problem is the warning tint, unfilled. `whole` is the
/// capsule with the details segment, when one is joined to it.
fn flight_pill(p: Painter, action: &facts::Action, main: Rect, whole: Rect, fill: f32, measure: &dyn Measure) {
    let style = if action.tone == Tone::Warn { ControlStyle::Danger } else { ControlStyle::Accent };
    Button::new(c"".as_ptr(), size::BODY, whole).style(style).draw(&Env::inert(), p);
    let reach = if action.tone == Tone::Fill { main.w * fill.clamp(0.0, 1.0) } else { 0.0 };
    let (rest_ink, fill_ink) = match action.tone {
        Tone::Warn => (theme::CONTROL_DANGER_IDLE_INK, theme::CONTROL_DANGER_IDLE_INK),
        _ => (theme::CONTROL_IDLE_INK, theme::ACCENT_INK),
    };
    // `Painter::clipped` only narrows a value; the scissor is what cuts the capsule.
    let within = |r: Rect, draw: &dyn Fn()| {
        p.clip(r);
        draw();
        p.clip_clear();
    };
    if reach > 0.0 {
        within(Rect::new(main.x, main.y, reach, main.h), &|| {
            widgets::draw_control_face(p, whole, theme::ACCENT, false, ControlGround::Keyed);
        });
    }
    let label = |ink: [f32; 4]| {
        let sz = size::BODY;
        let box_w = sz as f32 * 1.15;
        let tw = measure.width(action.label, sz, true);
        let x = main.cx() - (box_w + 12.0 + tw) * 0.5;
        plx_ui::icons::draw(p, action.icon, Rect::new(x, main.cy() - box_w * 0.5, box_w, box_w), ink);
        p.text(action.label.as_ptr(), x + box_w + 12.0, plx_gfx::text::text_vcenter_y(sz, 1, main.cy()), sz, ink, 0, 1);
    };
    within(Rect::new(main.x + reach, main.y, main.w - reach, main.h), &|| label(rest_ink));
    if reach > 0.0 {
        within(Rect::new(main.x, main.y, reach, main.h), &|| label(fill_ink));
    }
}

/// The info segment: joined to a flight pill (`whole` is the capsule it shares, a hairline divides
/// them) or a capsule of its own. Focus lights the segment alone.
fn details_segment(p: Painter, seg: Rect, whole: Option<Rect>, hot: bool) {
    let plate = |q: Painter, r: Rect| Button::new(c"".as_ptr(), size::BODY, r).focused(hot).draw(&Env::inert(), q);
    match whole {
        Some(whole) => {
            if hot {
                p.clip(seg);
                plate(p, whole);
                p.clip_clear();
            }
            let ink = theme::with_a(theme::TEXT_PRIMARY, 0.30);
            p.rect(Rect::new(seg.x, seg.y + seg.h * 0.25, 1.0, seg.h * 0.5), 0.0, ink, ink, 0.0);
        }
        None => plate(p, seg),
    }
    let g = size::BODY as f32 * 1.15;
    let ink = if hot { theme::ACCENT_INK } else { theme::CONTROL_IDLE_INK };
    plx_ui::icons::draw(p, plx_ui::icons::Icon::Info, Rect::new(seg.cx() - g * 0.5, seg.cy() - g * 0.5, g, g), ink);
}

pub(super) fn hero(p: Painter, top: f32, ready: &Ready, hot: Option<u32>, sent: Sent, trailer_failed: bool,
    look: super::hero_trailer::Look, fill: f32, progress: Option<&super::super::progress_text::Lines>, measure: &dyn Measure) {
    let page = &ready.page;
    let title = &page.detail.title;
    let info = &page.detail.info;
    if let Some(sid) = page.art {
        if !ready.backdrop.is_empty() {
            let r = Rect::new(0.0, top, SCR_W, HERO_H);
            let (tex, w, h) = widgets::resolve_tex_wh_on(sid.raw(), &ready.backdrop, 1280, 720, 0);
            if tex != 0 {
                p.tex_uv(tex, r.cover_uv(w, h, Crop::Centre), r, 0.0, theme::with_a(theme::TINT_WHITE, look.art));
            }
            // The same scrim and fade over a trailer as over the art, stronger while it plays so the
            // title stays readable on moving picture.
            if tex != 0 || look.picture {
                let ink = theme::scrim((theme::SCRIM_TEXT_A * look.field).clamp(0.0, TRAILER_SCRIM_MAX));
                let clear = theme::scrim(0.0);
                p.grad4(r, [ink, clear, clear, ink]);
                let fade = Rect::new(0.0, top + HERO_H * 0.42, SCR_W, HERO_H * 0.58);
                let ground = theme::SURFACE_APP;
                let clear = theme::with_a(ground, 0.0);
                p.grad4(fade, [clear, clear, ground, ground]);
            }
        }
    }

    let actions = &ready.actions;
    let mut flight_rect = None;
    for (i, (action, r)) in pills(actions, top, measure).enumerate() {
        let joined_next = action.act == Act::Flight && actions.get(i + 1).is_some_and(|a| a.act == Act::Details);
        if action.act == Act::Flight {
            let whole = if joined_next { Rect::new(r.x, r.y, r.w + ACTION_H, r.h) } else { r };
            flight_pill(p, action, r, whole, fill, measure);
            flight_rect = Some(r);
        } else if action.act == Act::Details {
            let whole = flight_rect.map(|m| Rect::new(m.x, m.y, m.w + r.w, m.h));
            details_segment(p, r, whole, hot == Some(super::DETAILS));
        } else if action.focusable() {
            Button::new(action.label.as_ptr(), size::BODY, r).icon(action.icon)
                .enabled(action.enabled).focused(action.act.elem().is_some_and(|elem| hot == Some(elem)))
                .draw(&Env::inert(), p);
        } else {
            if hot == Some(super::HERO_READ) {
                let ink = theme::OVERLAY_FOCUS_PILL;
                p.rect(r, ACTION_H * 0.5, ink, ink, 0.0);
            }
            widgets::badge(p, r.x + space::SM, r.cy(), action.word(), Some(action.icon), widgets::BadgeStyle::OverArt, measure);
        }
    }
    let mut y = top + ACTION_Y - space::MD;
    let note = if trailer_failed { Some(msg::requests_trailer_failed()) } else { match sent {
        Sent::Sending => Some(msg::requests_sending()),
        Sent::Done if progress.is_none() => Some(msg::requests_sent()),
        Sent::Failed(e) => Some(crate::registry::seerr_error_text(e)),
        _ => None,
    }};
    for note in [note, progress.and_then(|l| l.note.as_deref()), progress.and_then(|l| l.detail.as_deref()), progress.map(|l| l.headline.as_str())].into_iter().flatten() {
        y -= about::LEAD;
        line(p, note, size::CAPTION, theme::TEXT_PRIMARY, Rect::new(MARGIN_X, y, hero::TEXT_W, about::LEAD), measure);
    }
    if !ready.scores.is_empty() {
        y -= about::LEAD + space::XS;
        let n = widgets::score_chips_fit(&ready.scores, hero::TEXT_W, size::CAPTION, measure);
        widgets::score_chips(p, MARGIN_X, y + about::LEAD * 0.5, y, &ready.scores, n, size::CAPTION, theme::TEXT_SECONDARY, true, measure);
    }
    if !title.year.is_empty() || !ready.length.is_empty() || !ready.stage.is_empty() {
        y -= hero::FACTS_H + space::SM;
        widgets::hero_facts(p, Rect::new(MARGIN_X, y, hero::TEXT_W, hero::FACTS_H), &title.year,
            &ready.length, false, ready.stage, measure);
    }
    if ready.show_tagline {
        bottom_text(p, &mut y, TextView::new(info.tagline.trim(), size::LABEL, theme::TEXT_SECONDARY)
            .max_lines(1).leading(about::LEAD).with_measure(measure));
    }
    bottom_text(p, &mut y, TextView::new(&title.name, size::DISPLAY, theme::TEXT_PRIMARY).bold()
        .leading(hero::TITLE_LEAD).max_lines(hero::TITLE_LINES).with_measure(measure));
    let chips = [info.certification.as_str()];
    let chips = if chips[0].is_empty() { &[][..] } else { &chips[..] };
    let identity = facts::identity(page);
    if identity.iter().any(|part| !part.is_empty()) || !chips.is_empty() {
        y -= widgets::BADGE_H + space::XS;
        widgets::hero_identity(p, Rect::new(MARGIN_X, y, hero::TEXT_W, widgets::BADGE_H), &identity, None, chips, measure);
    }
}

fn bottom_text(p: Painter, y: &mut f32, text: TextView<'_>) {
    let h = text.measure_h(hero::TEXT_W);
    *y -= h + space::XS;
    text.draw(p, Rect::new(MARGIN_X, *y, hero::TEXT_W, h));
}
