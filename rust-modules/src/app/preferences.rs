//! Live executor for Settings preference effects. The bridge's controlled-IO guard must admit
//! the effect before this entrypoint: profile capture, thread admission and persistence all live
//! here, never in a screen constructor or step.
use plx_media::route::{choose, Choice, How};
use plx_plex::plex::account::{PreferenceError, PreferenceRequest};
use plx_plex::plex::session::{DolbyVisionModePref, InstantDpadSeekingPref, DeckPressPref, DirectPlayModePref, HdrOverlayBrightnessPref, NextEpisodeModePref, QualityPref,
    SkipIntervalPref, SubtitleLookPref, SubtitlePositionPref, SubtitleSizePref, TrailerAutoplayPref, UnderPostersPref};
use plx_plex::plex::session::{RememberAudioChoicesPref, SpoilerProtectionPref};
use plx_plex::plex::session::{IntroSkipDelayPref, CreditsSkipDelayPref};
use plx_screens::registry::{AccountPreferenceReply, PreferenceCmd};
use std::sync::mpsc::Sender;

/// The one place a Settings pick meets the write door: each row's own `SETTINGS` policy
/// (`How::settings`) decides whether the pick is confirmed first or published at once.
fn choose_setting(choice: Choice, reply: Sender<bool>) {
    match choice {
        Choice::Quality(v) => choose::<QualityPref>(v, How::settings::<QualityPref>(reply)),
        Choice::DirectPlay(v) => choose::<DirectPlayModePref>(v, How::settings::<DirectPlayModePref>(reply)),
        Choice::NextEpisode(v) => choose::<NextEpisodeModePref>(v, How::settings::<NextEpisodeModePref>(reply)),
        Choice::InstantDpadSeeking(v) => choose::<InstantDpadSeekingPref>(v, How::settings::<InstantDpadSeekingPref>(reply)),
        Choice::DolbyVision(v) => choose::<DolbyVisionModePref>(v, How::settings::<DolbyVisionModePref>(reply)),
        Choice::SkipInterval(v) => choose::<SkipIntervalPref>(v, How::settings::<SkipIntervalPref>(reply)),
        Choice::RememberAudioChoices(v) => choose::<RememberAudioChoicesPref>(v, How::settings::<RememberAudioChoicesPref>(reply)),
        Choice::SpoilerProtection(v) => choose::<SpoilerProtectionPref>(v, How::settings::<SpoilerProtectionPref>(reply)),
        Choice::IntroSkipDelay(v) => choose::<IntroSkipDelayPref>(v, How::settings::<IntroSkipDelayPref>(reply)),
        Choice::CreditsSkipDelay(v) => choose::<CreditsSkipDelayPref>(v, How::settings::<CreditsSkipDelayPref>(reply)),
        Choice::DeckPress(v) => choose::<DeckPressPref>(v, How::settings::<DeckPressPref>(reply)),
        Choice::UnderPosters(v) => choose::<UnderPostersPref>(v, How::settings::<UnderPostersPref>(reply)),
        Choice::TrailerAutoplay(v) => choose::<TrailerAutoplayPref>(v, How::settings::<TrailerAutoplayPref>(reply)),
        Choice::SubtitleSize(v) => choose::<SubtitleSizePref>(v, How::settings::<SubtitleSizePref>(reply)),
        Choice::SubtitlePosition(v) => choose::<SubtitlePositionPref>(v, How::settings::<SubtitlePositionPref>(reply)),
        Choice::HdrOverlayBrightness(v) => choose::<HdrOverlayBrightnessPref>(v, How::settings::<HdrOverlayBrightnessPref>(reply)),
        Choice::SubtitleLook(v) => choose::<SubtitleLookPref>(v, How::settings::<SubtitleLookPref>(reply)),
    }
}

/// How often a photo list still being collected is asked for: the service holds each request up to
/// [`PHOTO_WAIT_MS`], so this is about a minute.
const PHOTO_ASKS: usize = 24;
const PHOTO_WAIT_MS: u32 = 2_500;

/// Asks for a performer's photos until the list is finished, handing on every answer. The first
/// request does not wait: what the service already has shows at once. Stops at a failure, or when
/// `hear` says nobody listens any more.
fn collect_photos(
    ask: impl Fn(u32) -> Option<plx_plex::plex::mray::photos::Photos>,
    mut hear: impl FnMut(plx_plex::plex::mray::photos::Photos) -> bool,
) {
    let mut wait_ms = 0;
    for _ in 0..PHOTO_ASKS {
        let Some(photos) = ask(wait_ms) else { return };
        let building = photos.building;
        if !hear(photos) || !building {
            return;
        }
        wait_ms = PHOTO_WAIT_MS;
    }
}

pub(super) fn execute(command: PreferenceCmd) {
    match command {
        PreferenceCmd::Load { reply } => {
            let Some(request) = PreferenceRequest::capture() else {
                let _ = reply.send(AccountPreferenceReply {
                    request: None, outcome: Err(PreferenceError::Unavailable),
                });
                plx_machine::idle::invalidate();
                return;
            };
            // A refused spawn drops the reply sender. The screen reports its disconnected
            // receipt as retryable without claiming that an account call ran.
            plx_base::task::spawn_small("acct-prefs", move || {
                let outcome = request.load();
                let _ = reply.send(AccountPreferenceReply { request: Some(request), outcome });
                plx_machine::idle::invalidate();
            });
        }
        PreferenceCmd::Save { request, base, update, reply } => {
            plx_base::task::spawn_small("acct-prefs", move || {
                let outcome = request.save(&base, update);
                let _ = reply.send(AccountPreferenceReply { request: Some(request), outcome });
                plx_machine::idle::invalidate();
            });
        }
        // Every live setting saves through the one write door, in `choose_setting`.
        PreferenceCmd::Choose(choice, reply) => choose_setting(choice, reply),
        PreferenceCmd::UiResolution { mode, reply } => {
            let _ = plx_base::storage_worker::submit_retained(move || {
                let _ = reply.send(plx_plex::plex::session::set_ui_resolution(mode));
                plx_machine::idle::invalidate();
            });
        }
        PreferenceCmd::BazarrLink { change, reply } => {
            // The ticketed update refuses an edit queued for an account that has since signed out.
            plx_plex::plex::session::queue_update_settled(
                move |current| Some(current.with_bazarr(change.applied(current.bazarr()))),
                move |durable| {
                    let _ = reply.send(durable);
                    plx_machine::idle::invalidate();
                },
            );
        }
        PreferenceCmd::ArrLink { kind, change, reply } => {
            plx_plex::plex::session::queue_update_settled(
                move |current| Some(current.with_arr(kind, &change.applied(&current.arr(kind)))),
                move |durable| {
                    let _ = reply.send(durable);
                    plx_machine::idle::invalidate();
                },
            );
        }
        PreferenceCmd::ArrRead { kind, reply } => {
            let link = plx_plex::plex::session::peek().arr(kind);
            let _ = reply.send((link.url.clone(), !link.api_key.is_empty()));
            plx_machine::idle::invalidate();
        }
        PreferenceCmd::NzbGetLink { change, reply } => {
            plx_plex::plex::session::queue_update_settled(
                move |current| Some(current.with_nzbget(&change.applied(&current.nzbget()))),
                move |durable| {
                    let _ = reply.send(durable);
                    plx_machine::idle::invalidate();
                },
            );
        }
        PreferenceCmd::NzbGetRead { reply } => {
            let link = plx_plex::plex::session::peek().nzbget();
            let _ = reply.send((link.url.clone(), link.username.clone(), !link.password.is_empty()));
            plx_machine::idle::invalidate();
        }
        PreferenceCmd::NzbGetTest { reply } => {
            // The login is read here, on the app's side of the effect, and goes no further than the
            // request header.
            let link = plx_plex::plex::session::peek().nzbget();
            let _ = plx_base::task::spawn_small("nzbget-test", move || {
                let answer = plx_plex::plex::nzbget::NzbGet::new(&link, &plx_plex::plex::nzbget::CurlTransport).test();
                let _ = reply.send(answer);
                plx_machine::idle::invalidate();
            });
        }
        PreferenceCmd::YatteeLink { change, reply } => {
            // what was held for the old link (a miss, a relayed address) answers for no other
            super::bridge::forget_yattee_clips();
            plx_plex::plex::session::queue_update_settled(
                move |current| Some(current.with_yattee(&change.applied(&current.yattee()))),
                move |durable| {
                    let _ = reply.send(durable);
                    plx_machine::idle::invalidate();
                },
            );
        }
        PreferenceCmd::YatteeRead { reply } => {
            let link = plx_plex::plex::session::peek().yattee();
            let _ = reply.send((link.url.clone(), link.username.clone(), !link.password.is_empty(), link.enabled));
            plx_machine::idle::invalidate();
        }
        PreferenceCmd::YatteeTest { reply } => {
            // The login is read here, on the app's side of the effect, and goes no further than the
            // request header.
            let link = plx_plex::plex::session::peek().yattee();
            let _ = plx_base::task::spawn_small("yattee-test", move || {
                let answer = plx_plex::plex::yattee::Yattee::new(&link, &plx_plex::plex::yattee::CurlTransport).test();
                let _ = reply.send(answer);
                plx_machine::idle::invalidate();
            });
        }
        PreferenceCmd::MrayLink { change, reply } => {
            // the switch is the service's too: once the link is stored, tell it to follow
            let switch = match change {
                plx_plex::plex::session::MrayChange::Enabled(on) => Some(on),
                _ => None,
            };
            plx_plex::plex::session::queue_update_settled(
                move |current| Some(current.with_mray(&change.applied(&current.mray()))),
                move |durable| {
                    if let Some(on) = switch.filter(|_| durable) {
                        let link = plx_plex::plex::session::peek().mray();
                        if link.is_complete() {
                            let _ = plx_base::task::spawn_small("mray-switch", move || {
                                let _ = plx_plex::plex::mray::Mray::new(&link, &plx_plex::plex::mray::CurlTransport).set_enabled(on);
                                plx_machine::idle::invalidate();
                            });
                        }
                    }
                    let _ = reply.send(durable);
                    plx_machine::idle::invalidate();
                },
            );
        }
        PreferenceCmd::MrayRead { reply } => {
            let link = plx_plex::plex::session::peek().mray();
            let _ = reply.send((link.url.clone(), !link.token.is_empty(), link.enabled, !link.watching_off));
            plx_machine::idle::invalidate();
        }
        PreferenceCmd::MrayStatus { reply } => {
            let link = plx_plex::plex::session::peek().mray();
            if !link.is_complete() {
                return;
            }
            let _ = plx_base::task::spawn_small("mray-status", move || {
                let _ = reply.send(plx_plex::plex::mray::Mray::new(&link, &plx_plex::plex::mray::CurlTransport).status());
                plx_machine::idle::invalidate();
            });
        }
        PreferenceCmd::MrayScene { item, position_ms, kf, reply } => {
            let link = plx_plex::plex::session::peek().mray();
            if !link.is_ready() {
                return;
            }
            let _ = plx_base::task::spawn_small("mray-scene", move || {
                let _ = reply.send(plx_plex::plex::mray::Mray::new(&link, &plx_plex::plex::mray::CurlTransport).scene(&item, position_ms, kf));
                plx_machine::idle::invalidate();
            });
        }
        PreferenceCmd::MrayPrepare { item, kf } => {
            let link = plx_plex::plex::session::peek().mray();
            if !link.is_ready() {
                return;
            }
            let _ = plx_base::task::spawn_small("mray-prepare", move || {
                // an older service has no such route; the pause asks either way
                let _ = plx_plex::plex::mray::Mray::new(&link, &plx_plex::plex::mray::CurlTransport).prepare(&item, kf);
            });
        }
        PreferenceCmd::MrayTrivia { item, reply } => {
            let link = plx_plex::plex::session::peek().mray();
            if !link.shows_while_watching() {
                return;
            }
            let _ = plx_base::task::spawn_small("mray-trivia", move || {
                let _ = reply.send(plx_plex::plex::mray::Mray::new(&link, &plx_plex::plex::mray::CurlTransport).trivia(&item));
                plx_machine::idle::invalidate();
            });
        }
        PreferenceCmd::MrayShown { ids } => {
            let link = plx_plex::plex::session::peek().mray();
            if !link.is_ready() {
                return;
            }
            let _ = plx_base::task::spawn_small("mray-shown", move || {
                // an older service has no such route
                let _ = plx_plex::plex::mray::Mray::new(&link, &plx_plex::plex::mray::CurlTransport).trivia_shown(&ids);
            });
        }
        PreferenceCmd::MrayPhotos { who, reply } => {
            let link = plx_plex::plex::session::peek().mray();
            if !link.is_ready() {
                return;
            }
            let _ = plx_base::task::spawn_small("mray-photos", move || {
                let mray = plx_plex::plex::mray::Mray::new(&link, &plx_plex::plex::mray::CurlTransport);
                collect_photos(|wait_ms| mray.photos(&who, wait_ms).ok(), |photos| {
                    let heard = reply.send(photos).is_ok();
                    plx_machine::idle::invalidate();
                    heard
                });
            });
        }
        PreferenceCmd::FinishCleanup => super::delete_media::finish_cleanup(),
        PreferenceCmd::SpeechDockOrigin { origin, reply } => {
            let Ok(origin) = plx_media::player::speechdock_settings::normalize_origin(&origin) else {
                let _ = reply.send(false);
                plx_machine::idle::invalidate();
                return;
            };
            let origin = origin.unwrap_or_default();
            let requested = origin.clone();
            plx_plex::plex::session::queue_update_settled(
                move |current| Some(current.with_speechdock_origin(&origin)),
                move |durable| {
                    let session = plx_plex::plex::session::peek();
                    let applied = durable && session.speechdock_origin() == requested;
                    if applied {
                        let _ = plx_media::player::speechdock_settings::set_origin(&requested);
                    }
                    let _ = reply.send(applied);
                    plx_machine::idle::invalidate();
                },
            );
        }
        PreferenceCmd::SubtitlePresets { change, reply } => {
            use plx_plex::plex::session::{persist_profile_subtitle_presets, ProfileWrite};
            let Some(write) = ProfileWrite::capture() else {
                let _ = reply.send(false);
                plx_machine::idle::invalidate();
                return;
            };
            let _ = plx_base::storage_worker::submit_retained(move || {
                let _ = reply.send(persist_profile_subtitle_presets(&write, &change));
                plx_machine::idle::invalidate();
            });
        }
        PreferenceCmd::SubtitlePresetsRead { reply } => {
            let session = plx_plex::plex::session::peek();
            let _ = reply.send(plx_plex::plex::session::own_subtitle_presets(&session, &plx_plex::plex::session::current_seat()));
            plx_machine::idle::invalidate();
        }
        PreferenceCmd::BazarrRead { reply } => {
            let session = plx_plex::plex::session::peek();
            let link = session.bazarr();
            let _ = reply.send((link.url.clone(), !link.api_key.is_empty()));
            plx_machine::idle::invalidate();
        }
        PreferenceCmd::BazarrTest { reply } => {
            // The key is read here, on the app's side of the effect, and goes no further than the
            // request header.
            let link = plx_plex::plex::session::peek().bazarr().clone();
            // A refused spawn drops the reply sender: the page reads its disconnected receipt as
            // "could not ask".
            let _ = plx_base::task::spawn_small("bazarr-test", move || {
                let answer = plx_plex::plex::bazarr::Bazarr::new(&link, &plx_plex::plex::bazarr::CurlTransport).status();
                let _ = reply.send(answer);
                plx_machine::idle::invalidate();
            });
        }
        PreferenceCmd::SeerrLink { change, reply } => {
            use plx_plex::plex::session::SeerrChange;
            if matches!(change, SeerrChange::Url(_) | SeerrChange::Forget | SeerrChange::Enabled(false)) {
                super::bridge::forget_held_answers();
            }
            plx_plex::plex::session::queue_update_settled(
                move |current| Some(current.with_seerr(&change.applied(&current.seerr()))),
                move |durable| {
                    let _ = reply.send(durable);
                    plx_machine::idle::invalidate();
                },
            );
        }
        PreferenceCmd::SeerrRead { reply } => {
            let link = plx_plex::plex::session::peek().seerr();
            let _ = reply.send((link.url, link.enabled));
            plx_machine::idle::invalidate();
        }
        PreferenceCmd::SeerrTest { reply } => super::bridge::test_seerr(reply),
        PreferenceCmd::MdblistLink { change, reply } => {
            use plx_plex::plex::session::MdbListChange;
            // the scores were fetched with a key that is no longer wanted used
            if matches!(change, MdbListChange::Key(_) | MdbListChange::Forget | MdbListChange::Enabled(false)) {
                super::bridge::forget_mdblist_answers();
            }
            plx_plex::plex::session::queue_update_settled(
                move |current| Some(current.with_mdblist(&change.applied(&current.mdblist()))),
                move |durable| {
                    let _ = reply.send(durable);
                    plx_machine::idle::invalidate();
                },
            );
        }
        PreferenceCmd::MdblistRead { reply } => {
            let link = plx_plex::plex::session::peek().mdblist();
            let _ = reply.send(plx_screens::registry::MdblistRead { has_key: !link.key.is_empty(), enabled: link.enabled, lists: link.lists });
            plx_machine::idle::invalidate();
        }
        PreferenceCmd::MdblistTest { reply } => super::bridge::test_mdblist(reply),
        PreferenceCmd::MdblistAddList { typed, reply } => super::bridge::add_mdblist_list(typed, reply),
        PreferenceCmd::Language { language, reply } => {
            let _ = plx_base::storage_worker::submit_retained(move || {
                let _ = reply.send(plx_plex::plex::session::set_language(language));
                plx_machine::idle::invalidate();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plx_plex::plex::mray::photos::Photos;

    /// What was asked for (the waits) and how many answers were handed on.
    fn run(answers: &[Option<bool>], hears: usize) -> (Vec<u32>, usize) {
        let (waits, heard) = (std::cell::RefCell::new(Vec::new()), std::cell::Cell::new(0));
        collect_photos(
            |wait_ms| {
                waits.borrow_mut().push(wait_ms);
                answers.get(waits.borrow().len() - 1).copied().flatten().map(|building| Photos { building, list: Vec::new() })
            },
            |_| {
                heard.set(heard.get() + 1);
                heard.get() < hears
            },
        );
        (waits.into_inner(), heard.get())
    }

    #[test]
    fn a_photo_list_is_asked_for_until_it_is_finished_fails_or_nobody_listens() {
        assert_eq!(run(&[Some(true), Some(true), Some(false), Some(false)], 99), (vec![0, PHOTO_WAIT_MS, PHOTO_WAIT_MS], 3));
        assert_eq!(run(&[Some(true), None], 99), (vec![0, PHOTO_WAIT_MS], 1));
        assert_eq!(run(&[Some(true); 4], 1), (vec![0], 1), "the window is gone");
        assert_eq!(run(&[Some(true); 200], 999).0.len(), PHOTO_ASKS, "a service that never finishes");
    }
}
