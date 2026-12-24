//! One brew, as a value.
//!
//! Everything upstream of this module speaks in *levels*: the machine's
//! lifetime counters, sampled every few minutes, and the PROGRESS payload,
//! sampled every second. [`BrewEvent`] is the first thing in the crate that is
//! a fact about one cup of coffee — what it was, when it finished, how much
//! came out — and it is the same value whether that fact was
//! watched happening or inferred afterwards from a counter that had moved.
//!
//! # Two provenances, one type
//!
//! A live event is a measurement: [`crate::brew::Tracker`] saw the brew from
//! its first grind to the terminal payload, so its instant is good to about a
//! second and it carries volume and strength. A synthetic event is an
//! inference: the counters say `n` brews happened that nothing was watching, so
//! [`crate::history::History`] credits them at the moment it found out, with no
//! quantities at all. [`BrewSource`] is what keeps the two apart at every
//! consumer — the ticker's `approx` flag and the Prometheus `source` label.
//!
//! Which is also why every quantitative field is an `Option`: `None` is "not
//! observable for this event", never zero. A synthetic event has no volume
//! because nobody measured one, not because a cup came out empty.

use crate::brew::Brew;
use crate::clock::Uptime;
use crate::record::RecipeDetail;

/// How a [`BrewEvent`] came to be known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum BrewSource {
    /// Watched happening on the PROGRESS characteristic: the instant is good to
    /// about a second and the quantities are real.
    Live,
    /// Reconciled out of a counter delta that no live observation accounted for
    /// — a brew made while the bridge was not watching. Its instant is the
    /// moment the counters were read, which can be a whole refresh interval
    /// late, and it carries no quantities.
    Synthetic,
}

/// One completed brew (or, for a synthetic event, a batch of missed ones).
///
/// `Copy` and small because these cross task boundaries in the firmware, so
/// nothing in here owns anything or borrows from the state machine that
/// produced it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub struct BrewEvent {
    /// Product code, in the statistics counters' code space
    /// ([`jura_protocol::stats::product_name_ef562`]) — the same space
    /// [`crate::history::TickerEntry::code`] and the flash records use, so a
    /// care code ([`crate::record::CARE_CODE_BASE`]) never appears here.
    pub code: u8,
    /// Brews this event stands for. Always 1 for [`BrewSource::Live`]; a
    /// synthetic event may batch the `n` brews one counter read caught up on at
    /// once, because there is nothing to tell them apart by.
    pub count: u8,
    /// Whether this was watched or inferred. See the module docs.
    pub source: BrewSource,
    /// Millilitres the whole product dispensed, steps summed.
    pub volume_ml: Option<u16>,
    /// Shot 1 strength in half-bean units (value = beans × 2), as the protocol
    /// delivers it.
    pub strength: Option<u8>,
    /// Shot 2 strength, same units; `None` for a single-shot product.
    pub strength2: Option<u8>,
    /// How long the brew took, in whole seconds.
    pub duration_secs: Option<u16>,
    /// When it started.
    pub started: Option<Uptime>,
    /// When it completed — for a synthetic event, when the counter read that
    /// revealed it landed. Uptime rather than wall-clock time because that is
    /// the clock the whole crate is honest in: dating it is
    /// [`crate::history::History`]'s job, and it may have no clock to do it
    /// with.
    pub at: Uptime,
    /// The recipe as the machine reported it. [`crate::brew::Tracker::completed`]
    /// fills it in: [`Brew::Done`] does not carry it.
    pub recipe: RecipeDetail,
    /// Whether the brew was already pouring when it was first seen, which makes
    /// [`BrewEvent::duration_secs`] a lower bound. Filled in like
    /// [`BrewEvent::recipe`].
    pub partial: bool,
}

impl BrewEvent {
    /// The live event a finished brew stands for, or `None` when there is
    /// nothing honest to publish.
    ///
    /// `None` in two cases. Anything that is not [`Brew::Done`] has not
    /// finished — an abort included, which is exactly why the tracker turns one
    /// into [`Brew::Idle`] rather than a completion. And a completion with no
    /// product code is the status-bit fallback's: it knows a brew happened but
    /// not what it was, so the machine's own counters are the only witness to
    /// the *product*, and reconciliation is the right path for it. Publishing it
    /// under a guessed code would be worse than letting the counter delta find
    /// it a refresh later.
    pub fn from_done(brew: Brew) -> Option<Self> {
        let Brew::Done {
            since,
            at,
            product: Some(code),
            volume_ml,
            strength,
            strength2,
        } = brew
        else {
            return None;
        };
        Some(Self {
            code,
            count: 1,
            source: BrewSource::Live,
            volume_ml,
            strength,
            strength2,
            duration_secs: Some(u16::try_from(at.saturating_secs_since(since)).unwrap_or(u16::MAX)),
            started: Some(since),
            at,
            recipe: RecipeDetail::NONE,
            partial: false,
        })
    }

    /// A batch of `count` brews the counters revealed after the fact.
    ///
    /// Every quantitative field is `None` and stays that way: this constructor
    /// is the whole of what a counter delta knows.
    #[cfg(test)]
    pub(crate) const fn synthetic(code: u8, count: u8, at: Uptime) -> Self {
        Self {
            code,
            count,
            source: BrewSource::Synthetic,
            volume_ml: None,
            strength: None,
            strength2: None,
            duration_secs: None,
            started: None,
            at,
            recipe: RecipeDetail::NONE,
            partial: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brew::Brew;

    #[test]
    fn a_finished_brew_becomes_a_live_event() {
        let brew = Brew::Done {
            since: Uptime::from_secs(100),
            at: Uptime::from_secs(131),
            product: Some(0x03),
            volume_ml: Some(115),
            strength: Some(8),
            strength2: None,
        };
        let event = BrewEvent::from_done(brew).expect("a completed brew is an event");
        assert_eq!(
            event,
            BrewEvent {
                code: 0x03,
                count: 1,
                source: BrewSource::Live,
                volume_ml: Some(115),
                strength: Some(8),
                strength2: None,
                duration_secs: Some(31),
                started: Some(Uptime::from_secs(100)),
                at: Uptime::from_secs(131),
                recipe: RecipeDetail::NONE,
                partial: false,
            }
        );
    }

    /// The states that are not one cup of coffee: an idle machine, a running
    /// brew, and the fallback mode's completion, which knows that *something*
    /// was brewed but not what.
    #[test]
    fn only_a_completion_with_a_product_is_an_event() {
        assert_eq!(BrewEvent::from_done(Brew::Idle), None);
        assert_eq!(
            BrewEvent::from_done(Brew::Active {
                since: Uptime::ZERO,
                phase: crate::brew::Phase::Pouring,
                product: Some(0x03),
                percent: Some(40),
                dispensed_ml: Some(45),
                target_ml: Some(115),
            }),
            None
        );
        assert_eq!(
            BrewEvent::from_done(Brew::Done {
                since: Uptime::ZERO,
                at: Uptime::from_secs(30),
                product: None,
                volume_ml: None,
                strength: None,
                strength2: None,
            }),
            None
        );
    }

    #[test]
    fn a_synthetic_event_carries_nothing_but_the_count() {
        let event = BrewEvent::synthetic(0x02, 3, Uptime::from_secs(900));
        assert_eq!(event.source, BrewSource::Synthetic);
        assert_eq!((event.code, event.count), (0x02, 3));
        assert!(
            event.volume_ml.is_none()
                && event.strength.is_none()
                && event.strength2.is_none()
                && event.duration_secs.is_none()
                && event.started.is_none(),
            "a counter delta knows the count and the moment it was read, and \
             nothing else"
        );
    }

    /// A `Done` whose instants are the other way round (a caller that mixed two
    /// clocks) reports a zero duration rather than a wrapped eternity.
    #[test]
    fn a_backwards_duration_saturates() {
        let brew = Brew::Done {
            since: Uptime::from_secs(200),
            at: Uptime::from_secs(100),
            product: Some(1),
            volume_ml: None,
            strength: None,
            strength2: None,
        };
        assert_eq!(BrewEvent::from_done(brew).unwrap().duration_secs, Some(0));
    }
}
