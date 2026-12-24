//! The e-paper panel's screens: the layout each one draws, and the view
//! models that are the whole of what reaches the glass.
//!
//! Each screen's `draw` is generic over `D: DrawTarget, D::Color: ToneColor`
//! rather than over a concrete frame type, and each view model is a plain
//! snapshot the caller builds elsewhere and hands in whole. The task — the
//! locks, the watches, the panel itself — lives in `firmware::display`; this
//! crate is everything downstream of "here is this render's data", plus the
//! task's decisions: [`director`] picks the screen and the next redraw, and
//! [`glass`] picks the refresh.
//!
//! # The view-model contract
//!
//! [`view::View`], [`view::StatusView`], [`view::NfcView`],
//! [`view::ProvisioningView`], [`view::BrewingView`] and [`view::CareView`] all
//! keep the same promise: every field on the struct is on the glass, and
//! nothing on the glass comes from anywhere else. Each one's `content()` is a
//! folded FNV-1a hash over exactly those fields, so two views with equal
//! `content()` draw the same pixels, a view with one changed field draws
//! something different, and a caller may gate a whole refresh on it.
//!
//! # One module per screen
//!
//! [`dashboard`], [`status`], [`nfc`], [`provisioning`], [`brewing`] and
//! [`care`] are the six screens. Each has a `draw` that takes the matching view
//! model and paints it; [`brewing`] and [`care`] additionally have
//! `draw_window`, for the repeat frames of the animated window they share.
//! Two more are parts of screens: [`band`], the inverted strip every screen
//! wears across the top, and `strength`, the one phrase two of the screens say
//! about the same brew — see their own docs.
//!
//! No screen module reads a lock, awaits anything, or decides when to refresh:
//! every one of them is handed a view model that is already
//! whole and paints it, so they can be exercised straight from a host test
//! (`coffee-preview` draws them from `fixtures`).

#![cfg_attr(not(test), no_std)]
#![deny(clippy::large_stack_frames)]

mod band;
pub mod brewing;
pub mod care;
pub mod dashboard;
pub mod director;
#[cfg(feature = "fixtures")]
pub mod fixtures;
pub mod glass;
pub mod nfc;
pub mod provisioning;
pub mod status;
mod strength;
pub mod view;
