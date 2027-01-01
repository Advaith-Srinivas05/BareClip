//! The time recordings go by: Windows' own clock, with any time the PC was asleep left out. Every
//! recording under way reads the same one, so files recorded side by side leave out the same
//! stretch and stay in step.

use std::{
    ffi::c_void,
    ptr,
    sync::{
        Mutex, Once, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use bareclip_media::SOUND_RATE;
use windows_sys::Win32::{
    Foundation::ERROR_SUCCESS,
    System::{
        Power::{DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerRegisterSuspendResumeNotification},
        WindowsProgramming::QueryUnbiasedInterruptTime,
    },
    UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND},
};

/// How far apart Windows' clock that counts sleep and the one that doesn't have to come for the
/// PC to have slept. More than the few milliseconds between reading the two.
const ASLEEP: Duration = Duration::from_millis(100);
/// How long nothing ran, after Windows said the PC was going to sleep, before it had.
const FROZEN: Duration = Duration::from_secs(1);
/// How long a track's sound has to stop coming before what comes next is placed by the clock.
/// Devices send sound every 10 ms or so.
const QUIET: f64 = 0.05;

/// Windows said the PC is going to sleep, and hasn't said since that it woke up.
static GOING_TO_SLEEP: AtomicBool = AtomicBool::new(false);
/// How many times Windows said either.
static NOTICES: AtomicU32 = AtomicU32::new(0);

/// What there is to tell sleep by, at one moment.
#[derive(Clone, Copy, Debug)]
struct Look {
    /// By a clock that goes on while the PC sleeps.
    at: Instant,
    /// By a clock that stops while the PC sleeps.
    awake: Duration,
    going_to_sleep: bool,
    notices: u32,
}

impl Look {
    fn now() -> Self {
        listen_for_sleep();
        let mut awake = 0;
        // SAFETY: the call only fills in the number it's given.
        unsafe {
            QueryUnbiasedInterruptTime(&mut awake);
        }
        Self {
            at: Instant::now(),
            // Counted in steps of 100 ns.
            awake: Duration::from_nanos(awake * 100),
            going_to_sleep: GOING_TO_SLEEP.load(Ordering::Acquire),
            notices: NOTICES.load(Ordering::Acquire),
        }
    }

    /// Whether the PC slept between `before` and this. The clocks alone miss part of it: a laptop
    /// that stays lightly awake with its lid closed freezes programs while both clocks go on, but
    /// Windows says so beforehand. A PC that was only busy shows neither sign, however long it was.
    fn slept_since(&self, before: &Self) -> bool {
        let passed = self.at.saturating_duration_since(before.at);
        let awake = self.awake.saturating_sub(before.awake);
        let told = before.going_to_sleep || before.notices != self.notices;
        passed.saturating_sub(awake) > ASLEEP || (told && passed > FROZEN)
    }
}

/// Asks Windows, once, to say when the PC goes to sleep and wakes up. Without an answer, the
/// clocks still tell most of it.
fn listen_for_sleep() {
    unsafe extern "system" fn told(_: *const c_void, what: u32, _: *const c_void) -> u32 {
        match what {
            PBT_APMSUSPEND => GOING_TO_SLEEP.store(true, Ordering::Release),
            PBT_APMRESUMEAUTOMATIC => GOING_TO_SLEEP.store(false, Ordering::Release),
            _ => return ERROR_SUCCESS,
        }
        NOTICES.fetch_add(1, Ordering::AcqRel);
        ERROR_SUCCESS
    }
    static ASKED: Once = Once::new();
    ASKED.call_once(|| {
        // Kept for as long as the program runs, since Windows may call at any time.
        let subscription = Box::leak(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(told),
            Context: ptr::null_mut(),
        }));
        let mut handle = ptr::null_mut();
        // SAFETY: the subscription is never freed, and the callback touches only atomics.
        unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                ptr::from_mut(subscription).cast(),
                &mut handle,
            );
        }
    });
}

/// How much time has passed with the PC awake.
#[derive(Debug)]
struct AwakeTime {
    passed: Duration,
    last: Look,
}

impl AwakeTime {
    /// Takes in a look, and gives the time so far. Nothing ran from the look before a sleep to
    /// the one after it, so all of that is left out.
    fn look(&mut self, now: Look) -> Duration {
        if !now.slept_since(&self.last) {
            self.passed += now.at.saturating_duration_since(self.last.at);
        }
        self.last = now;
        self.passed
    }
}

/// One for every recording, so whichever looks first after a sleep leaves it out for all.
static AWAKE_TIME: Mutex<Option<AwakeTime>> = Mutex::new(None);

fn awake_time() -> Duration {
    let mut time = AWAKE_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    // Read while it's held, so looks are taken in in order.
    let now = Look::now();
    time.get_or_insert(AwakeTime {
        passed: Duration::ZERO,
        last: now,
    })
    .look(now)
}

/// How long a recording has gone on, with pauses and sleep left out. It has to be looked at
/// often, paused or not, as a recording does anyway.
#[derive(Debug)]
pub struct RecordingClock {
    started: Duration,
    paused_for: Duration,
    paused_since: Option<Duration>,
}

impl RecordingClock {
    pub fn start() -> Self {
        Self::start_at(awake_time())
    }

    fn start_at(now: Duration) -> Self {
        Self {
            started: now,
            paused_for: Duration::ZERO,
            paused_since: None,
        }
    }

    /// Seconds recorded so far, told whether the recording is paused now.
    pub fn recorded(&mut self, paused: bool) -> f64 {
        self.recorded_at(awake_time(), paused)
    }

    fn recorded_at(&mut self, now: Duration, paused: bool) -> f64 {
        match (paused, self.paused_since) {
            (true, None) => self.paused_since = Some(now),
            (false, Some(since)) => {
                self.paused_for += now.saturating_sub(since);
                self.paused_since = None;
            }
            _ => {}
        }
        self.paused_since
            .unwrap_or(now)
            .saturating_sub(self.started + self.paused_for)
            .as_secs_f64()
    }
}

/// Notices when a track's sound stops coming for a while, so that what comes next can be put
/// where it was heard rather than straight after what came before. Windows sends nothing while
/// the PC is silent, and a microphone takes a moment to start again after the PC slept.
#[derive(Debug, Default)]
pub struct SoundGap {
    heard_at: f64,
    quiet: bool,
}

impl SoundGap {
    /// Nothing came, `recorded` seconds into the recording.
    pub fn nothing_came(&mut self, recorded: f64) {
        self.quiet |= recorded - self.heard_at > QUIET;
    }

    /// `heard` frames came, the last of them `recorded` seconds into the recording, on a track
    /// with `written` frames so far, both at `SOUND_RATE`. Gives how many frames of silence
    /// belong before them: none while sound keeps coming, however late a busy PC takes it.
    pub fn silence_before(&mut self, recorded: f64, heard: usize, written: u64) -> usize {
        self.heard_at = recorded;
        if !std::mem::take(&mut self.quiet) {
            return 0;
        }
        // Nothing is left out if the track is ahead already, as it stops at 0.
        (recorded * f64::from(SOUND_RATE) - written as f64 - heard as f64) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);
    const MOMENT: Duration = Duration::from_millis(4);

    /// A made-up PC, looked at the way recordings do.
    struct Pc {
        now: Look,
        time: AwakeTime,
    }

    impl Pc {
        fn new() -> Self {
            let now = Look {
                at: Instant::now(),
                awake: HOUR,
                going_to_sleep: false,
                notices: 0,
            };
            let time = AwakeTime {
                passed: Duration::ZERO,
                last: now,
            };
            Self { now, time }
        }

        /// Lets time pass by each clock, and gives what recordings go by.
        fn passes(&mut self, time: Duration, awake: Duration) -> Duration {
            self.now.at += time;
            self.now.awake += awake;
            self.time.look(self.now)
        }

        fn is_told(&mut self, going_to_sleep: bool) {
            self.now.going_to_sleep = going_to_sleep;
            self.now.notices += 1;
        }
    }

    #[test]
    fn an_hour_asleep_is_left_out_of_every_recording_alike() {
        let mut pc = Pc::new();
        let mut screen = RecordingClock::start_at(pc.time.passed);
        pc.passes(Duration::from_secs(2), Duration::from_secs(2));
        let mut camera = RecordingClock::start_at(pc.time.passed);
        pc.passes(Duration::from_secs(3), Duration::from_secs(3));
        pc.passes(HOUR, Duration::from_millis(50));
        let now = pc.passes(Duration::from_secs(5), Duration::from_secs(5));
        assert_eq!(screen.recorded_at(now, false), 10.0);
        assert_eq!(camera.recorded_at(now, false), 8.0);
    }

    #[test]
    fn a_busy_pc_that_stalls_is_not_taken_for_one_asleep() {
        let mut pc = Pc::new();
        let stall = Duration::from_secs(90);
        assert_eq!(pc.passes(stall, stall), stall);
        // Nor is one that was told of a sleep and is still running, or already woke up.
        pc.is_told(true);
        assert_eq!(pc.passes(MOMENT, MOMENT), stall + MOMENT);
        pc.is_told(false);
        assert_eq!(pc.passes(MOMENT, MOMENT), stall + MOMENT * 2);
        assert_eq!(pc.passes(stall, stall), (stall + MOMENT) * 2);
    }

    #[test]
    fn a_laptop_that_sleeps_with_its_clocks_running_is_known_by_what_windows_says() {
        // Woken before Windows says so, and after.
        for told_first in [false, true] {
            let mut pc = Pc::new();
            pc.is_told(true);
            pc.passes(MOMENT, MOMENT);
            if told_first {
                pc.is_told(false);
            }
            assert_eq!(pc.passes(HOUR, HOUR), MOMENT, "{told_first}");
            if !told_first {
                pc.is_told(false);
            }
            assert_eq!(pc.passes(MOMENT, MOMENT), MOMENT * 2, "{told_first}");
        }
    }

    #[test]
    fn a_pause_is_left_out_even_when_the_pc_sleeps_through_it() {
        let mut pc = Pc::new();
        let mut clock = RecordingClock::start_at(pc.time.passed);
        let second = Duration::from_secs(1);
        assert_eq!(clock.recorded_at(pc.passes(second, second), false), 1.0);
        assert_eq!(clock.recorded_at(pc.time.passed, true), 1.0);
        assert_eq!(clock.recorded_at(pc.passes(second, second), true), 1.0);
        let woken = pc.passes(HOUR, Duration::ZERO);
        assert_eq!(clock.recorded_at(woken, true), 1.0);
        let on = pc.passes(second, second);
        assert_eq!(clock.recorded_at(on, false), 1.0);
        assert_eq!(clock.recorded_at(pc.passes(second, second), false), 2.0);
    }

    #[test]
    fn windows_clocks_are_read_and_it_agrees_to_say_when_the_pc_sleeps() {
        let before = awake_time();
        std::thread::sleep(Duration::from_millis(60));
        let passed = awake_time() - before;
        assert!(passed >= Duration::from_millis(50), "{passed:?}");
        let [first, second] = [Look::now(), Look::now()];
        assert!(first.awake > Duration::ZERO && second.awake >= first.awake);
    }

    #[test]
    fn sound_after_a_gap_is_put_where_it_was_heard() {
        let rate = u64::from(SOUND_RATE);
        let mut gap = SoundGap::default();
        assert_eq!(gap.silence_before(0.01, 480, 0), 0);
        // Late by a little, as it always is.
        gap.nothing_came(0.03);
        assert_eq!(gap.silence_before(0.04, 480, 480), 0);
        // A second of silence, with most of it filled in meanwhile.
        gap.nothing_came(1.0);
        let filled = rate * 9 / 10;
        assert_eq!(gap.silence_before(1.04, 480, filled), 6_240);
        assert_eq!(
            gap.silence_before(1.05, 480, filled + 480),
            0,
            "and goes on"
        );
        // A track that is ahead already has nothing added.
        gap.nothing_came(2.0);
        assert_eq!(gap.silence_before(2.0, 480, rate * 3), 0);
    }
}
