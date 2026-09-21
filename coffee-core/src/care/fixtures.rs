//! Change points of the two care-programme captures, as Rust.
//!
//! Extracted from `docs/captures/bluefrog-clean-20260921-113145.jsonl` (a
//! descale, 6116 records) and
//! `docs/captures/bluefrog-clean-20260821-114047.jsonl` (a clean) by taking
//! each characteristic's `decoded` field only where it *moved*: nine PROGRESS
//! change points for the descale and twenty-one for the clean, four and three
//! STATUS ones. The machine holds a phase until it moves, so a replay that
//! takes the most recent sample at or before each second reads exactly what the
//! firmware's own poll would have.
//!
//! The payloads are hex exactly as the capture files spell them, so a row can
//! be grepped for in the original.

/// Seconds since the capture's first record, and the decoded 20-byte payload
/// as hex (key echo included).
pub(super) type Sample = (u32, &'static str);

/// The 2026-09-21 descale's PROGRESS change points.
pub(super) const DESCALE_PROGRESS: &[Sample] = &[
    (0, "2a54250000000000000000000000000000000000"), // 11:32:17
    (1019, "2a04250000000000000000000000000000000000"), // 11:49:16
    (1171, "2a01250000000000000000000000000000000000"), // 11:51:48
    (1204, "2a02250000000000000000000000000000000000"), // 11:52:21
    (1243, "2a54250000000000000000000000000000000000"), // 11:53:00
    (1379, "2a23250000000000000000000000000000000000"), // 11:55:16
    (1400, "2a04250000000000000000000000000000000000"), // 11:55:37
    (1416, "2a56250000000000000000000000000000000000"), // 11:55:53
    (1417, "2a65260000000000000000000000000100000000"), // 11:55:54
];

/// The same capture's STATUS change points. Byte 19 carries alerts 149 and
/// 150, past the 64 bits `alert_mask` reads, so the first two rows are an
/// empty mask; `fill_water` (1) rises at 11:55:56 and `coffee_ready` (13) at
/// 11:56:43, both after the programme.
pub(super) const DESCALE_STATUS: &[Sample] = &[
    (0, "2a00000000000000000000000000000000000004"), // 11:32:17
    (5, "2a00000000000000000000000000000000000006"), // 11:32:22
    (1419, "2a40000000000000000000000000000000000006"), // 11:55:56
    (1466, "2a00040000000000000000000000000000000006"), // 11:56:43
];

/// The last record of the capture, in the same units.
pub(super) const DESCALE_END_SECS: u32 = 1579;

/// The 2026-08-21 clean's PROGRESS change points, the `0x24` rinse tail
/// included.
pub(super) const CLEAN_PROGRESS: &[Sample] = &[
    (0, "2a00000000000000000000000000000100000000"), // 11:40:56
    (5, "2a54250000000000000000000000000000000000"), // 11:41:01
    (257, "2a04250000000000000000000000000000000000"), // 11:45:13
    (303, "2a01250000000000000000000000000000000000"), // 11:45:59
    (337, "2a02250000000000000000000000000000000000"), // 11:46:33
    (352, "2a22250000000000000000000000000000000000"), // 11:46:48
    (355, "2a54250000000000000000000000000000000000"), // 11:46:51
    (489, "2a23250000000000000000000000000000000000"), // 11:49:05
    (510, "2a04250000000000000000000000000000000000"), // 11:49:26
    (523, "2a01250000000000000000000000000000000000"), // 11:49:39
    (526, "2a56250000000000000000000000000000000000"), // 11:49:42
    (528, "2a65260000000000000000000000000100000000"), // 11:49:44
    (531, "2a70240000000000000000000000000000000000"), // 11:49:47
    (532, "2a71240000000000000000000000000000000000"), // 11:49:48
    (534, "2a03240000000000000000000000000000000000"), // 11:49:50
    (535, "2a01240000000000000000000000000000000000"), // 11:49:51
    (538, "2a03240000000000000000000000000000000000"), // 11:49:54
    (540, "2a01240000000000000000000000000000000000"), // 11:49:56
    (543, "2a22240000000000000000000000000000000000"), // 11:49:59
    (547, "2a74240000000000000000000000000000000000"), // 11:50:04
    (585, "2a75240000000000000000000000000000000000"), // 11:50:41
];

/// The same capture's STATUS change points: `cleaning_alert` (34) rises at
/// 11:49:47, three seconds *after* the programme's end phase.
pub(super) const CLEAN_STATUS: &[Sample] = &[
    (0, "2a00000000000000000000000000000000000004"), // 11:40:56
    (6, "2a00000000000000000000000000000000000006"), // 11:41:03
    (531, "2a00000000200000000000000000000000000006"), // 11:49:47
];

/// The last record of the capture, in the same units.
pub(super) const CLEAN_END_SECS: u32 = 638;
