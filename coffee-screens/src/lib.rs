//! The e-paper panel's screens: the layout each one draws, and the view
//! models that are the whole of what reaches the glass.
//!
//! Split out of `firmware::display` once every module here stopped touching
//! anything only the firmware knows: each screen's `draw` is generic over
//! `D: DrawTarget, D::Color: ToneColor` rather than over a concrete frame
//! type, and each view model is a plain snapshot the caller builds elsewhere
//! and hands in whole. What stays behind in `firmware::display` is the
//! *task* — the locks, the watches, the refresh schedule, the panel itself —
//! and this crate is everything downstream of "here is this render's data".
//!
//! # The view-model contract
//!
//! [`view::View`], [`view::StatusView`], [`view::NfcView`],
//! [`view::ProvisioningView`], [`view::BrewingView`] and [`view::CareView`] all
//! keep the same
//! promise: every field on the struct is on the glass, and nothing on the
//! glass comes from anywhere else. That equivalence is what makes each one's
//! `content()` trustworthy: a folded FNV-1a hash over exactly those fields,
//! so that two views with equal `content()` really do draw the same pixels
//! and a view with one changed field really does draw something different.
//! `content()` is that equivalence made checkable — a caller may gate a
//! whole refresh on it without ever having to ask "but did I hash everything
//! that matters".
//!
//! # One module per screen
//!
//! [`dashboard`], [`status`], [`nfc`], [`provisioning`], [`brewing`] and
//! [`care`] are the six screens. Each has a `draw` that takes the matching view
//! model and paints it; [`brewing`] and [`care`] additionally have
//! `draw_window`, for the repeat frames of the animated window they share.
//! Two modules here are not screens: [`band`],
//! the inverted strip every screen wears across the top, and `strength`, the
//! one phrase two of the screens say about the same brew — see their own docs.
//!
//! Nothing in any of these modules reads a lock, awaits anything, or decides
//! when to refresh: every one of them is handed a view model that is already
//! whole and paints it, which is what lets them be exercised straight from a
//! host test once the harness for that lands.

#![cfg_attr(not(test), no_std)]
#![deny(clippy::large_stack_frames)]

mod band;
pub mod brewing;
pub mod care;
pub mod dashboard;
#[cfg(feature = "fixtures")]
pub mod fixtures;
pub mod nfc;
pub mod provisioning;
pub mod status;
mod strength;
pub mod view;
