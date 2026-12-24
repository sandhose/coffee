//! One path to [`crate::machine`], [`crate::boot`] and [`crate::exposition`].

pub use crate::boot::{boot_count, record_boot, reset_reason_code};
pub use crate::exposition::render;
pub use crate::machine::{
    Accepted, MAX_COUNTERS, MachineId, Published, Rejected, Snapshot, Trigger, publish,
    publish_alerts, publish_care, publish_wear, published, record_refresh, record_rejected,
    record_round, set_connected, snapshot,
};
