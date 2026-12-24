use coffee_core::brew::Phase;
use coffee_core::care::{Kind, Step};

use super::*;

/// "no beans": worth a badge, but advisory.
const BEANS: u64 = 1 << 10;
/// `coffee_ready`: a transient state, never worth a badge.
const READY: u64 = 1 << 13;

fn secs(secs: u64) -> Uptime {
    Uptime::from_secs(secs)
}

fn brewing(since: u64) -> Brew {
    Brew::Active {
        since: secs(since),
        phase: Phase::Pouring,
        product: None,
        percent: None,
        dispensed_ml: None,
        target_ml: None,
    }
}

fn brewed(since: u64, at: u64) -> Brew {
    Brew::Done {
        since: secs(since),
        at: secs(at),
        product: None,
        volume_ml: None,
        strength: None,
        strength2: None,
    }
}

fn running(since: u64) -> Programme {
    Programme::Running {
        since: secs(since),
        kind: Kind::Descaling,
        step: Step::Solution,
    }
}

fn finished(since: u64, at: u64) -> Programme {
    Programme::Done {
        since: secs(since),
        at: secs(at),
        kind: Kind::Descaling,
    }
}

/// A director under a hand-driven clock, waking it exactly when it asks to be.
struct Board {
    director: Director,
    now: Uptime,
    alerts: u64,
    network: Network,
    reader: State,
}

impl Board {
    /// A board that has drawn its first frame, at t = 0.
    fn new(provisioning: Option<SetupReason>) -> Self {
        let mut board = Self {
            director: Director::new(
                Initial {
                    provisioning,
                    brew: Brew::Idle,
                    programme: Programme::Idle,
                    attention: Attention::of(&State::new()),
                    network: Network::default(),
                    status: Some(SystemStatus::Booting),
                },
                Uptime::ZERO,
            ),
            now: Uptime::ZERO,
            alerts: 0,
            network: Network::default(),
            reader: State::new(),
        };
        assert_eq!(board.director.wake_at(), Uptime::ZERO);
        assert!(board.wake().draw, "the first frame is due immediately");
        board
    }

    fn wake(&mut self) -> Effects {
        let sample = self.director.poll_due(self.now).then_some(Sample {
            alerts: self.alerts,
            network: self.network,
        });
        self.director.on(Input::Deadline(sample), self.now)
    }

    /// Runs the clock to `to` seconds and returns when the panel was drawn.
    fn run_to(&mut self, to: u64) -> Vec<u64> {
        let mut drawn = Vec::new();
        while self.director.wake_at() <= secs(to) {
            self.now = self.now.max(self.director.wake_at());
            if self.wake().draw {
                drawn.push(self.now.as_secs());
            }
        }
        self.now = secs(to);
        drawn
    }

    fn on(&mut self, input: Input) -> Option<Cause> {
        self.director.on(input, self.now).selected
    }

    fn press(&mut self) -> Option<Cause> {
        self.on(Input::Button { presses: 1 })
    }

    fn card(&mut self) -> Option<Cause> {
        self.reader.scans += 1;
        self.reader.holding = true;
        self.on(Input::Scan(Attention::of(&self.reader)))
    }

    fn status(&mut self, status: SystemStatus) -> Effects {
        let alerts = self.alerts;
        self.director.on(Input::Status { status, alerts }, self.now)
    }

    fn screen(&self) -> Screen {
        self.director.screen()
    }
}

// -- the pure helpers --------------------------------------------------------

#[test]
fn the_button_cycle() {
    for (from, to) in [
        (Screen::Dashboard, Screen::Status),
        (Screen::Status, Screen::Nfc),
        (Screen::Nfc, Screen::Dashboard),
        (Screen::Provisioning, Screen::Status),
        (Screen::Brewing, Screen::Dashboard),
        (Screen::Care, Screen::Dashboard),
    ] {
        assert_eq!(from.next(), to, "from {}", from.name());
    }
}

#[test]
fn only_the_two_idle_screens_are_gray() {
    for screen in [Screen::Dashboard, Screen::Status] {
        assert_eq!(mode_of(screen), Mode::Gray4);
        assert_eq!(redraw_debounce(screen, PUBLISH_DEBOUNCE).as_secs(), 30);
    }
    for screen in [
        Screen::Nfc,
        Screen::Provisioning,
        Screen::Brewing,
        Screen::Care,
    ] {
        assert_eq!(mode_of(screen), Mode::Bw);
        assert_eq!(redraw_debounce(screen, PUBLISH_DEBOUNCE).as_secs(), 5);
    }
}

#[test]
fn arming_keeps_the_earliest_deadline() {
    let mut armed = None;
    arm(&mut armed, secs(30));
    arm(&mut armed, secs(3));
    arm(&mut armed, secs(10));
    assert_eq!(armed, Some(secs(3)));
}

#[test]
fn state_and_unnamed_bits_earn_no_badge() {
    assert_eq!(badge_worthy(BEANS | READY), BEANS);
    for bit in 0..64 {
        let worthy = matches!(
            alert_ef562(bit),
            Some((_, AlertKind::Block | AlertKind::Info))
        );
        assert_eq!(badge_worthy(1 << bit) != 0, worthy, "bit {bit}");
    }
}

// -- which screen ------------------------------------------------------------

#[test]
fn home_is_the_setup_screen_while_the_hotspot_is_up() {
    assert_eq!(Board::new(None).screen(), Screen::Dashboard);
    assert_eq!(
        Board::new(Some(SetupReason::NoCredentials)).screen(),
        Screen::Provisioning
    );
}

#[test]
fn a_press_selects_the_next_screen_and_draws_now() {
    let mut board = Board::new(None);
    board.run_to(10);
    assert_eq!(board.press(), Some(Cause::Press));
    assert_eq!(board.screen(), Screen::Status);
    assert_eq!(board.run_to(10), [10]);
}

#[test]
fn queued_presses_are_one_redraw() {
    let mut board = Board::new(None);
    board.on(Input::Button { presses: 2 });
    assert_eq!(board.screen(), Screen::Nfc);
    assert_eq!(board.run_to(4), [0]);
    board.on(Input::Button { presses: 3 });
    assert_eq!(board.screen(), Screen::Nfc, "once round the cycle");
}

#[test]
fn an_idle_screen_returns_home_after_two_minutes() {
    let mut board = Board::new(None);
    board.run_to(10);
    board.press();
    board.run_to(129);
    assert_eq!(board.screen(), Screen::Status);
    assert_eq!(board.run_to(130), [130]);
    assert_eq!(board.screen(), Screen::Dashboard);
    assert_eq!(board.run_to(1329), [], "home has nothing to return from");
}

#[test]
fn a_press_restarts_the_return_and_returning_home_by_hand_cancels_it() {
    let mut board = Board::new(None);
    board.press();
    board.run_to(100);
    board.press();
    board.run_to(219);
    assert_eq!(board.screen(), Screen::Nfc);
    board.press();
    assert_eq!(board.screen(), Screen::Dashboard);
    assert_eq!(board.run_to(400), [219]);
}

#[test]
fn a_redraw_does_not_lose_the_return() {
    let mut board = Board::new(None);
    board.press();
    assert_eq!(board.run_to(3), [0]);
    board.on(Input::Clock);
    assert_eq!(board.run_to(119), [6]);
    assert_eq!(board.run_to(120), [120]);
    assert_eq!(board.screen(), Screen::Dashboard);
}

#[test]
fn a_brew_takes_every_screen_but_care_and_setup() {
    for presses in 0..3 {
        let mut board = Board::new(None);
        if presses > 0 {
            board.on(Input::Button { presses });
        }
        assert_eq!(
            board.on(Input::Brew(brewing(1))),
            Some(Cause::BrewStarted),
            "after {presses} presses"
        );
        assert_eq!(board.screen(), Screen::Brewing);
    }

    let mut board = Board::new(None);
    board.on(Input::Care(running(1)));
    assert_eq!(board.on(Input::Brew(brewing(2))), None);
    assert_eq!(board.screen(), Screen::Care);

    let mut board = Board::new(Some(SetupReason::Unreachable));
    assert_eq!(board.on(Input::Brew(brewing(2))), None);
    assert_eq!(board.screen(), Screen::Provisioning);
    board.press();
    assert_eq!(board.on(Input::Brew(brewing(3))), None);
    assert_eq!(board.screen(), Screen::Status);
}

#[test]
fn a_programme_outranks_a_brew_even_off_the_glass() {
    let mut board = Board::new(None);
    board.on(Input::Care(running(1)));
    board.press();
    assert_eq!(board.screen(), Screen::Dashboard);
    assert_eq!(board.on(Input::Brew(brewing(2))), None);
    assert_eq!(board.screen(), Screen::Dashboard);

    board.on(Input::Care(finished(1, 3)));
    assert_eq!(board.on(Input::Brew(brewing(2))), Some(Cause::BrewStarted));
}

#[test]
fn a_programme_takes_every_screen_but_setup() {
    for presses in 0..3 {
        let mut board = Board::new(None);
        if presses > 0 {
            board.on(Input::Button { presses });
        }
        assert_eq!(board.on(Input::Care(running(1))), Some(Cause::CareStarted));
        assert_eq!(board.screen(), Screen::Care);
    }
    let mut board = Board::new(Some(SetupReason::Unreachable));
    assert_eq!(board.on(Input::Care(running(1))), None);
    assert_eq!(board.screen(), Screen::Provisioning);
}

#[test]
fn a_programme_taking_the_glass_from_a_brew_dismisses_it() {
    let mut board = Board::new(None);
    board.on(Input::Brew(brewing(1)));
    board.on(Input::Care(running(2)));
    assert_eq!(board.screen(), Screen::Care);
    board.run_to(300);
    assert_eq!(board.screen(), Screen::Care, "the brew's deadline is gone");
    board.on(Input::Care(Programme::Idle));
    assert_eq!(board.on(Input::Brew(brewing(1))), None);
    assert_eq!(board.screen(), Screen::Dashboard);
}

#[test]
fn setup_takes_every_screen_and_becomes_home() {
    let setups: [fn(&mut Board); 5] = [
        |_| {},
        |board| {
            board.press();
        },
        |board| {
            board.card();
        },
        |board| {
            board.on(Input::Brew(brewing(0)));
        },
        |board| {
            board.on(Input::Care(running(0)));
        },
    ];
    for setup in setups {
        let mut board = Board::new(None);
        setup(&mut board);
        board.run_to(1);
        assert_eq!(
            board.on(Input::Provisioning(SetupReason::Unreachable)),
            Some(Cause::Provisioning)
        );
        assert_eq!(board.run_to(1), [1]);
        board.run_to(6_000);
        assert_eq!(board.screen(), Screen::Provisioning);
        board.press();
        assert_eq!(board.screen(), Screen::Status);
        board.run_to(6_120);
        assert_eq!(board.screen(), Screen::Provisioning);
    }
}

/// The brewing screen's ceiling is not cancelled by the setup screen, so it
/// still sends whatever is up home when it passes.
#[test]
fn a_brews_ceiling_outlives_the_setup_screen_taking_over() {
    let mut board = Board::new(None);
    board.on(Input::Brew(brewing(0)));
    board.run_to(1);
    board.on(Input::Provisioning(SetupReason::Unreachable));
    board.run_to(200);
    board.press();
    assert_eq!(board.screen(), Screen::Status);
    board.run_to(239);
    assert_eq!(board.screen(), Screen::Status);
    board.run_to(240);
    assert_eq!(board.screen(), Screen::Provisioning);
}

#[test]
fn a_card_takes_every_screen_and_dismisses_a_brew() {
    let mut board = Board::new(Some(SetupReason::NoCredentials));
    assert_eq!(board.card(), Some(Cause::Card));
    assert_eq!(board.screen(), Screen::Nfc);

    let mut board = Board::new(None);
    board.on(Input::Brew(brewing(0)));
    assert_eq!(board.card(), Some(Cause::Card));
    assert_eq!(board.on(Input::Brew(brewing(0))), None);
    assert_eq!(board.screen(), Screen::Nfc);
    assert_eq!(board.on(Input::Brew(brewing(1))), Some(Cause::BrewStarted));
}

/// Unlike a brew, a programme is not dismissed by a card: its next step takes
/// the glass back.
#[test]
fn a_card_does_not_dismiss_a_programme() {
    let mut board = Board::new(None);
    board.on(Input::Care(running(0)));
    board.card();
    assert_eq!(board.screen(), Screen::Nfc);
    assert_eq!(board.on(Input::Care(running(0))), Some(Cause::CareStarted));
    assert_eq!(board.screen(), Screen::Care);
}

#[test]
fn each_card_restarts_the_return() {
    let mut board = Board::new(None);
    board.card();
    board.run_to(100);
    assert_eq!(board.card(), None, "the screen is already up");
    board.run_to(219);
    assert_eq!(board.screen(), Screen::Nfc);
    board.run_to(220);
    assert_eq!(board.screen(), Screen::Dashboard);
}

#[test]
fn reader_trouble_redraws_without_taking_the_screen() {
    let mut board = Board::new(None);
    board.run_to(10);
    board.reader.health = Health::Absent;
    let attention = Attention::of(&board.reader);
    assert_eq!(board.on(Input::Scan(attention)), None);
    assert_eq!(board.screen(), Screen::Dashboard);
    assert_eq!(board.run_to(20), [11]);

    board.reader.errors += 1;
    let attention = Attention::of(&board.reader);
    board.on(Input::Scan(attention));
    assert_eq!(board.run_to(40), [], "an error count is not worth a redraw");
}

#[test]
fn a_pressed_away_brew_stays_away_and_the_next_one_shows() {
    let mut board = Board::new(None);
    board.on(Input::Brew(brewing(0)));
    board.press();
    assert_eq!(board.screen(), Screen::Dashboard);
    assert_eq!(board.on(Input::Brew(brewing(0))), None);
    board.on(Input::Brew(brewed(0, 5)));
    board.on(Input::Brew(Brew::Idle));
    assert_eq!(board.screen(), Screen::Dashboard);
    assert_eq!(board.on(Input::Brew(brewing(9))), Some(Cause::BrewStarted));
}

#[test]
fn a_pressed_away_programme_stays_away_and_the_next_one_shows() {
    let mut board = Board::new(None);
    board.on(Input::Care(running(0)));
    board.press();
    assert_eq!(board.screen(), Screen::Dashboard);
    assert_eq!(board.on(Input::Care(running(0))), None);
    board.on(Input::Care(Programme::Idle));
    assert_eq!(board.on(Input::Care(running(9))), Some(Cause::CareStarted));
}

#[test]
fn a_finished_brew_lingers_six_seconds() {
    let mut board = Board::new(None);
    board.on(Input::Brew(brewing(0)));
    board.run_to(30);
    board.on(Input::Brew(brewed(0, 30)));
    board.run_to(35);
    assert_eq!(board.screen(), Screen::Brewing);
    board.run_to(36);
    assert_eq!(board.screen(), Screen::Dashboard);
}

#[test]
fn an_aborted_brew_gives_the_glass_back_at_once() {
    let mut board = Board::new(None);
    board.on(Input::Brew(brewing(0)));
    board.run_to(10);
    assert_eq!(board.on(Input::Brew(Brew::Idle)), Some(Cause::BrewEnded));
    assert_eq!(board.screen(), Screen::Dashboard);
    assert_eq!(board.run_to(10), [10]);
}

/// The ceiling is not a dismissal: a brew that is still being published takes
/// the glass again.
#[test]
fn a_brew_never_heard_from_again_leaves_after_four_minutes() {
    let mut board = Board::new(None);
    board.on(Input::Brew(brewing(0)));
    board.run_to(239);
    assert_eq!(board.screen(), Screen::Brewing);
    board.run_to(240);
    assert_eq!(board.screen(), Screen::Dashboard);
    assert_eq!(board.on(Input::Brew(brewing(0))), Some(Cause::BrewStarted));
}

#[test]
fn a_finished_programme_stays_until_the_tracker_is_idle() {
    let mut board = Board::new(None);
    board.on(Input::Care(running(0)));
    board.run_to(100);
    board.on(Input::Care(finished(0, 100)));
    board.run_to(160);
    assert_eq!(board.screen(), Screen::Care);
    assert_eq!(
        board.on(Input::Care(Programme::Idle)),
        Some(Cause::CareOver)
    );
    assert_eq!(board.screen(), Screen::Dashboard);
}

#[test]
fn a_programme_never_heard_from_again_leaves_after_eighty_minutes() {
    let mut board = Board::new(None);
    board.on(Input::Care(running(0)));
    board.run_to(4_799);
    assert_eq!(board.screen(), Screen::Care);
    board.run_to(4_800);
    assert_eq!(board.screen(), Screen::Dashboard);
}

/// What the trackers had already published at start-up is drawn only if they
/// publish again.
#[test]
fn a_brew_already_running_at_start_waits_for_its_next_sample() {
    let mut director = Director::new(
        Initial {
            provisioning: None,
            brew: brewing(0),
            programme: running(0),
            attention: Attention::of(&State::new()),
            network: Network::default(),
            status: None,
        },
        secs(5),
    );
    assert_eq!(director.screen(), Screen::Dashboard);
    assert_eq!(director.on(Input::Brew(brewing(0)), secs(6)).selected, None);
    assert_eq!(
        director.on(Input::Care(running(0)), secs(6)).selected,
        Some(Cause::CareStarted)
    );
}

// -- when --------------------------------------------------------------------

#[test]
fn an_idle_board_redraws_every_twenty_minutes() {
    let mut board = Board::new(None);
    assert_eq!(board.run_to(3_600), [1_200, 2_400, 3_600]);
}

#[test]
fn a_burst_of_publishes_is_one_redraw_at_the_first_ones_deadline() {
    let mut board = Board::new(None);
    for at in [100, 110, 120, 129] {
        assert_eq!(board.run_to(at), []);
        board.on(Input::Publish);
    }
    assert_eq!(board.run_to(200), [130]);

    board.card();
    board.run_to(203);
    board.on(Input::Publish);
    assert_eq!(
        board.run_to(210),
        [208],
        "sooner on a black-and-white screen"
    );
}

#[test]
fn a_brew_animates_every_second_and_a_programme_every_three() {
    let mut board = Board::new(None);
    board.on(Input::Brew(brewing(0)));
    assert_eq!(board.run_to(4), [0, 1, 2, 3, 4]);
    board.on(Input::Care(running(4)));
    assert_eq!(board.run_to(13), [4, 7, 10, 13]);
    assert_eq!(board.director.care_beat(secs(13)), 3);
}

#[test]
fn the_care_beat_is_zero_off_the_care_screen() {
    let mut board = Board::new(None);
    assert_eq!(board.director.care_beat(secs(100)), 0);
    board.on(Input::Care(running(0)));
    board.press();
    assert_eq!(board.director.care_beat(secs(100)), 0);
}

#[test]
fn an_alert_has_to_survive_two_polls() {
    let mut board = Board::new(None);
    board.run_to(1);
    board.alerts = BEANS;
    board.run_to(9);
    assert_eq!(board.director.held(), 0);
    board.alerts = 0;
    board.run_to(20);
    assert_eq!(board.director.held(), 0, "one poll is a flicker");

    board.alerts = BEANS | READY;
    assert_eq!(board.run_to(30), []);
    assert_eq!(board.director.held(), BEANS);
    assert_eq!(
        board.run_to(100),
        [60],
        "thirty seconds after the second poll"
    );
}

#[test]
fn an_alert_clears_on_the_first_poll_without_it() {
    let mut board = Board::new(None);
    board.alerts = BEANS;
    board.run_to(10);
    assert_eq!(board.director.held(), BEANS);
    board.alerts = 0;
    board.run_to(15);
    assert_eq!(board.director.held(), 0);
}

#[test]
fn a_status_change_promotes_the_alerts_and_redraws_in_three_seconds() {
    let mut board = Board::new(None);
    board.run_to(100);
    board.on(Input::Publish);
    board.alerts = BEANS | READY;
    let effects = board.status(SystemStatus::MachineAlert);
    assert_eq!(effects.status, Some(SystemStatus::MachineAlert));
    assert_eq!(board.director.held(), BEANS);
    assert_eq!(board.run_to(200), [103], "and it takes the publish with it");
}

#[test]
fn a_repeated_status_is_not_a_change() {
    let mut board = Board::new(None);
    board.alerts = BEANS;
    assert_eq!(board.status(SystemStatus::Booting), Effects::default());
    assert_eq!(board.director.held(), 0);
    assert_eq!(board.run_to(4), []);
}

#[test]
fn a_network_change_redraws_only_the_status_screen() {
    let up = Network {
        associated: true,
        ..Network::default()
    };
    let mut board = Board::new(None);
    board.run_to(1);
    board.network = up;
    assert_eq!(board.run_to(20), []);

    board.press();
    assert_eq!(board.run_to(21), [20], "entering is not itself a change");
    board.network = Network::default();
    assert_eq!(board.run_to(60), [35]);
}

/// A redraw that comes due at the same wake as an alert poll draws what the
/// poll found, and uses up the redraw the poll armed.
#[test]
fn a_due_redraw_absorbs_what_the_same_wake_polled() {
    let mut board = Board::new(None);
    board.run_to(1_191);
    board.alerts = BEANS;
    assert_eq!(board.run_to(1_200), [1_200]);
    assert_eq!(board.director.held(), BEANS);
    assert_eq!(board.run_to(1_300), []);
}
