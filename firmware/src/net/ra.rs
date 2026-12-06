//! Router advertisement counting on the station interface: [`RaCounting`] and
//! [`router_advertisements`].

use core::sync::atomic::{AtomicU32, Ordering};
use core::task::Context;

use coffee_core::ra::{self, RouterAdvert};
use embassy_net::driver::{Capabilities, Driver, HardwareAddress, LinkState, RxToken};

/// Router advertisements with router lifetime 0 received since boot.
static LIFETIME_ZERO: AtomicU32 = AtomicU32::new(0);
/// Router advertisements with a non-zero router lifetime received since boot.
static LIFETIME_NONZERO: AtomicU32 = AtomicU32::new(0);

/// Router advertisements received on the station since boot, as
/// `(lifetime zero, lifetime non-zero)`.
pub fn router_advertisements() -> (u32, u32) {
    (
        LIFETIME_ZERO.load(Ordering::Relaxed),
        LIFETIME_NONZERO.load(Ordering::Relaxed),
    )
}

/// A driver that passes everything through to `D` unchanged and counts the
/// router advertisements among the frames it receives (see [`ra::classify`]).
pub struct RaCounting<D>(pub D);

/// [`RaCounting`]'s receive token: classifies the frame before the stack reads it.
pub struct RaCountingRx<T>(T);

impl<D: Driver> Driver for RaCounting<D> {
    type RxToken<'a>
        = RaCountingRx<D::RxToken<'a>>
    where
        Self: 'a;
    type TxToken<'a>
        = D::TxToken<'a>
    where
        Self: 'a;

    fn receive(&mut self, cx: &mut Context) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        self.0.receive(cx).map(|(rx, tx)| (RaCountingRx(rx), tx))
    }

    fn transmit(&mut self, cx: &mut Context) -> Option<Self::TxToken<'_>> {
        self.0.transmit(cx)
    }

    fn link_state(&mut self, cx: &mut Context) -> LinkState {
        self.0.link_state(cx)
    }

    fn capabilities(&self) -> Capabilities {
        self.0.capabilities()
    }

    fn hardware_address(&self) -> HardwareAddress {
        self.0.hardware_address()
    }
}

impl<T: RxToken> RxToken for RaCountingRx<T> {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        self.0.consume(|frame| {
            match ra::classify(frame) {
                RouterAdvert::NotRouterAdvert => {}
                RouterAdvert::LifetimeZero => {
                    LIFETIME_ZERO.fetch_add(1, Ordering::Relaxed);
                }
                RouterAdvert::LifetimeNonZero => {
                    LIFETIME_NONZERO.fetch_add(1, Ordering::Relaxed);
                }
            }
            f(frame)
        })
    }
}
