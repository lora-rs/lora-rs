/// Uplink scheduler.
///
/// Keeps track of the TS001 §7 join airtime budget, retransmission
/// interval and network duty-cycle silence.
///
/// Also acts as storage for the pending package answers:
/// - certification (FPort 224)
/// - multicast setup answer (FPort 200).
///
/// Answers are sent right away, in priority order, as their own uplink. If
/// one is still pending when the application sends data, it replaces the
/// data.
use crate::region::{BandDuty, MAX_BANDS};
use rand_core::RngCore;

pub(crate) struct Scheduler {
    /// Join-cycle state (TS001 §7).
    join: Option<JoinBudget>,
    /// Staged certification answer.
    #[cfg(feature = "certification")]
    certification: Option<heapless::Vec<u8, 256>>,
    /// Whether regional duty-cycle limits are enforced, toggled by the
    /// RegionalDutyCycleCtrlReq certification command.
    #[cfg(feature = "certification")]
    pub(crate) duty_cycle_enforcement: bool,
    /// Staged multicast setup answers.
    #[cfg(feature = "multicast")]
    multicast_setup: Option<heapless::Vec<u8, 256>>,
    /// Regional duty-cycle ledgers, one per band seen so far.
    bands: [Option<BandLedger>; MAX_BANDS],
    /// Network-set max duty cycle (DutyCycleReq N, 0 = unlimited).
    max_duty_cycle: u8,
    /// Network duty-cycle silence due after the last uplink.
    network_silence: NetworkSilence,
}

const HOUR_MS: u64 = 3_600_000;

// TS001 §7 Table 56:
// the first hour (1 %) and the next ten hours (0.1 %) both allow 36 s.
const JOIN_PHASE_CAP_MS: u32 = 36_000;
// Then 0.01 % per 24 h day.
const JOIN_DAY_CAP_MS: u32 = 8_700;

// The number of 120 s sub-windows in an hour.
const LEDGER_SLOTS: usize = 30;
// The width of one slot, in ms.
const SLOT_MS: u64 = 120_000;
// Airtime counting resolution in ms.
pub(crate) const TICK_MS: u32 = 2;

/// Network duty-cycle silence (DutyCycleReq) due after an uplink.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NetworkSilence {
    /// No silence is due.
    Idle,
    /// Silence is due until this time (ms). A clock was available.
    Until(u64),
    /// Silence is due for this duration (ms). No clock was available.
    Due(u32),
}

/// Join-cycle state (TS001 §7): airtime of the current Table 56 phase and
/// the retransmission interval of a failed attempt.
#[derive(Debug)]
struct JoinBudget {
    /// Timestamp (ms) of the first join attempt.
    t0: Option<u64>,
    /// Current phase: 0 (first hour), 1 (hours 1..11), then one per day.
    phase: u32,
    /// Airtime accrued in the current phase.
    toa_ms: u32,
    /// Start (ms) of the last attempt that got no JoinAccept.
    failed_at: Option<u64>,
    /// Random 5..30 s retransmission interval for that attempt, drawn
    /// once and then stable.
    interval_ms: Option<u32>,
}

impl JoinBudget {
    fn new(t0: Option<u64>) -> Self {
        Self { t0, phase: 0, toa_ms: 0, failed_at: None, interval_ms: None }
    }

    fn clear_retry(&mut self) {
        self.failed_at = None;
        self.interval_ms = None;
    }

    /// Phase cap in ms.
    fn cap_ms(phase: u32) -> u32 {
        match phase {
            0 | 1 => JOIN_PHASE_CAP_MS,
            _ => JOIN_DAY_CAP_MS,
        }
    }

    /// Phase index for an elapsed time since `t0`.
    fn phase_of(elapsed_ms: u64) -> u32 {
        let hours = elapsed_ms / HOUR_MS;
        match hours {
            0 => 0,
            1..11 => 1,
            _ => 2 + ((hours - 11) / 24) as u32,
        }
    }

    /// Absolute end of the given phase.
    fn phase_end(t0: u64, phase: u32) -> u64 {
        match phase {
            0 => t0 + HOUR_MS,
            1 => t0 + 11 * HOUR_MS,
            _ => t0 + (35 + 24 * (phase as u64 - 2)) * HOUR_MS,
        }
    }

    fn credit(&mut self, now_ms: Option<u64>) {
        if let (Some(t0), Some(now)) = (self.t0, now_ms) {
            let phase = Self::phase_of(now.saturating_sub(t0));
            if phase != self.phase {
                self.phase = phase;
                self.toa_ms = 0;
            }
        }
    }
}
/// The regional duty-cycle ledger of one band: 120 s sub-windows
/// covering the last hour.
#[derive(Debug, Clone, Copy)]
struct BandLedger {
    /// Clock last expired to.
    last_ms: u64,
    /// The slot the expiry walk starts from.
    last_slot: u8,
    /// Airtime per sub-window, in [`TICK_MS`] ticks.
    slots: [u16; LEDGER_SLOTS],
}

impl BandLedger {
    /// The slot containing `ms`.
    fn slot_of(ms: u64) -> u8 {
        (ms / SLOT_MS % LEDGER_SLOTS as u64) as u8
    }

    /// Zero the slots that rolled out of the hour since `last_ms`.
    fn expire(&mut self, now_ms: u64) {
        // Count whole slots: the clock can return to the same slot index
        // within the hour, and the walk below would then clear nothing.
        let elapsed_slots = (now_ms / SLOT_MS).saturating_sub(self.last_ms / SLOT_MS);
        if elapsed_slots >= LEDGER_SLOTS as u64 {
            self.slots.fill(0);
        } else {
            let target = Self::slot_of(now_ms);
            let mut i = self.last_slot;
            while i != target {
                i = (i + 1) % LEDGER_SLOTS as u8;
                self.slots[i as usize] = 0;
            }
        }
        self.last_ms = now_ms;
        self.last_slot = Self::slot_of(now_ms);
    }

    /// The airtime counted in the ledger, in ms.
    fn consumed_ms(&self) -> u32 {
        self.slots.iter().map(|&s| s as u32 * TICK_MS).sum()
    }
}

impl Scheduler {
    pub fn new() -> Self {
        Self {
            join: None,
            #[cfg(feature = "certification")]
            certification: None,
            #[cfg(feature = "certification")]
            duty_cycle_enforcement: true,
            #[cfg(feature = "multicast")]
            multicast_setup: None,
            bands: [None; MAX_BANDS],
            max_duty_cycle: 0,
            network_silence: NetworkSilence::Idle,
        }
    }

    /// Stage a certification answer, replacing a previously staged one.
    #[cfg(feature = "certification")]
    pub(crate) fn stage_certification(&mut self, answer: heapless::Vec<u8, 256>) {
        self.certification = Some(answer)
    }

    /// Append a multicast setup answer to the staged answers.
    #[cfg(feature = "multicast")]
    pub(crate) fn stage_multicast_setup(&mut self, answer: &heapless::Vec<u8, 256>) {
        match &mut self.multicast_setup {
            Some(staged) => staged.extend_from_slice(answer).unwrap(),
            None => self.multicast_setup = Some(heapless::Vec::from_slice(answer).unwrap()),
        }
    }

    /// Whether a package answer is pending
    pub(crate) fn has_pending_package_answer(&self) -> bool {
        #[cfg(feature = "certification")]
        if self.certification.is_some() {
            return true;
        }
        #[cfg(feature = "multicast")]
        if self.multicast_setup.is_some() {
            return true;
        }
        false
    }

    /// The payload length of the pending package answer, if any.
    pub(crate) fn pending_package_answer_len(&self) -> Option<usize> {
        #[cfg(feature = "certification")]
        if let Some(data) = &self.certification {
            return Some(data.len());
        }
        #[cfg(feature = "multicast")]
        if let Some(data) = &self.multicast_setup {
            return Some(data.len());
        }
        None
    }

    /// Take the staged certification answer, if any.
    #[cfg(feature = "certification")]
    pub(crate) fn take_due_certification(&mut self) -> Option<heapless::Vec<u8, 256>> {
        self.certification.take()
    }

    /// Take the staged multicast setup answers, if any.
    #[cfg(feature = "multicast")]
    pub(crate) fn take_due_multicast_setup(&mut self) -> Option<heapless::Vec<u8, 256>> {
        self.multicast_setup.take()
    }

    /// Enable or disable regional duty-cycle enforcement.
    #[cfg(feature = "certification")]
    pub(crate) fn set_duty_cycle_enforcement(&mut self, enabled: bool) {
        self.duty_cycle_enforcement = enabled;
    }

    /// Drop the pending package answers on a session reset.
    /// Join budget survives, it is device state, not session state.
    #[cfg(any(test, feature = "certification"))]
    pub(crate) fn reset(&mut self) {
        #[cfg(feature = "certification")]
        self.certification.take();
        #[cfg(feature = "multicast")]
        self.multicast_setup.take();
        if let Some(join) = self.join.as_mut() {
            join.clear_retry();
        }
        self.set_max_duty_cycle(0);
    }

    /// Record the network's max duty cycle (DutyCycleReq N, 0 = unlimited).
    /// Only clearing the limit clears the silence due.
    pub(crate) fn set_max_duty_cycle(&mut self, n: u8) {
        if n == 0 {
            self.network_silence = NetworkSilence::Idle;
        }
        self.max_duty_cycle = n;
    }

    /// Account a completed uplink's airtime to the network's duty cycle: the
    /// silence due is `ToA * (2^N - 1)`.
    pub(crate) fn account_network(&mut self, toa_ms: u32, now_ms: Option<u64>) {
        if self.max_duty_cycle == 0 {
            return;
        }
        let silence = toa_ms as u64 * (2u64.pow(self.max_duty_cycle as u32) - 1);
        // Each transmission adds to the silence still owed.
        let owed = self.silence_remaining_ms(now_ms) as u64 + silence;
        self.network_silence = match now_ms {
            Some(now) => NetworkSilence::Until(now.saturating_add(owed)),
            None => NetworkSilence::Due(owed.min(u32::MAX as u64) as u32),
        };
    }

    /// Query the network silence still due (ms), without charging or
    /// clearing it.
    pub(crate) fn silence_remaining_ms(&self, now_ms: Option<u64>) -> u32 {
        match self.network_silence {
            NetworkSilence::Idle => 0,
            NetworkSilence::Until(until) => {
                now_ms.map_or(0, |now| until.saturating_sub(now)).min(u32::MAX as u64) as u32
            }
            NetworkSilence::Due(ms) => ms,
        }
    }

    /// How long to wait (ms) until the network's duty cycle silence is over and
    /// the next transmission may start. `None` means start now.
    pub(crate) fn silence_wait_ms(&mut self, now_ms: Option<u64>) -> Option<u32> {
        match self.network_silence {
            NetworkSilence::Idle => None,
            NetworkSilence::Until(until) => match now_ms {
                Some(now) if now >= until => {
                    self.network_silence = NetworkSilence::Idle;
                    None
                }
                Some(now) => Some((until - now) as u32),
                // `Until` is an absolute deadline, so a clockless query
                // cannot tell how much remains. Drop it.
                None => {
                    self.network_silence = NetworkSilence::Idle;
                    None
                }
            },
            NetworkSilence::Due(ms) => {
                // No clock: charge the wait to the caller and clear the debt.
                self.network_silence = NetworkSilence::Idle;
                Some(ms)
            }
        }
    }

    /// The owed network silence has been waited out. Clear it.
    pub(crate) fn settle_network_silence(&mut self) {
        self.network_silence = NetworkSilence::Idle;
    }

    /// Account a transmission's airtime to the band ledger at `index`, expiring
    /// it to `now` first.
    pub(crate) fn account_band(&mut self, index: usize, toa_ms: u32, now_ms: Option<u64>) {
        #[cfg(feature = "certification")]
        if !self.duty_cycle_enforcement {
            return;
        }
        // Without a clock the application handles the duty cycle.
        let Some(now) = now_ms else {
            return;
        };
        let ledger = self.bands[index].get_or_insert(BandLedger {
            last_ms: now,
            last_slot: BandLedger::slot_of(now),
            slots: [0; LEDGER_SLOTS],
        });
        ledger.expire(now);
        let ticks = ((toa_ms.saturating_add(1) / TICK_MS).max(1).min(u16::MAX as u32)) as u16;
        let slot = BandLedger::slot_of(now) as usize;
        ledger.slots[slot] = ledger.slots[slot].saturating_add(ticks);
    }

    /// How long to wait (ms) before `toa_ms` more airtime fits the band at
    /// `index` (`duty`). The ledger must be expired to `now` (see
    /// [`Scheduler::expire_bands`]).
    ///
    /// `None` means it fits now, and `Some(u32::MAX)` means it never fits
    /// because one frame's airtime alone exceeds the band's entire budget.
    pub(crate) fn band_wait_ms(
        &self,
        index: usize,
        duty: BandDuty,
        toa_ms: u32,
        now_ms: Option<u64>,
    ) -> Option<u32> {
        #[cfg(feature = "certification")]
        if !self.duty_cycle_enforcement {
            return None;
        }
        // Without a clock the application handles the duty cycle.
        let now = now_ms?;
        // No ledger yet: the band is free.
        let ledger = self.bands[index].as_ref()?;
        let budget = duty.allowed_ms();
        let consumed = ledger.consumed_ms();
        if consumed.saturating_add(toa_ms) <= budget {
            return None;
        }
        // Walk the slots oldest-first until enough airtime has rolled out.
        let needed = consumed.saturating_add(toa_ms) - budget;
        let k_now = now / SLOT_MS;
        let mut freed: u32 = 0;
        for j in 0..LEDGER_SLOTS {
            let step = k_now + 1 + j as u64;
            freed =
                freed.saturating_add(ledger.slots[step as usize % LEDGER_SLOTS] as u32 * TICK_MS);
            if freed >= needed {
                return Some(u32::try_from(step * SLOT_MS - now).unwrap_or(u32::MAX));
            }
        }
        // The frame never fits, no wait helps. Shouldn't happen in normal
        // operation.
        Some(u32::MAX)
    }

    pub(crate) fn band_available(
        &self,
        index: usize,
        duty: BandDuty,
        toa_ms: u32,
        now_ms: Option<u64>,
    ) -> bool {
        self.band_wait_ms(index, duty, toa_ms, now_ms).is_none()
    }

    /// Expire every band ledger to `now`, dropping airtime that rolled out of
    /// the hour.
    pub(crate) fn expire_bands(&mut self, now_ms: Option<u64>) {
        let Some(now) = now_ms else {
            return;
        };
        for ledger in self.bands.iter_mut().flatten() {
            ledger.expire(now);
        }
    }

    /// Account the airtime of an attempted Join-Request, creating the ledger on first use.
    pub(crate) fn account_join_budget(&mut self, toa_ms: u32, now_ms: Option<u64>) {
        let join = self.join.get_or_insert_with(|| JoinBudget::new(now_ms));
        if join.t0.is_none() {
            join.t0 = now_ms;
        }
        // Roll over to a new phase if the clock crossed a phase boundary.
        join.credit(now_ms);
        join.toa_ms = join.toa_ms.saturating_add(toa_ms);
    }

    /// Wait time (ms) until `toa_ms` of join airtime fits the Table 56
    /// budget.
    /// `None` means the transmission may start now (or no join airtime has
    /// been accrued yet, or no clock is available).
    pub(crate) fn join_wait_ms(&mut self, toa_ms: u32, now_ms: Option<u64>) -> Option<u32> {
        let join = self.join.as_mut()?;
        // Check whether epoch t0 is defined.
        // Without a clock, the MAC cannot enforce the airtime budget.
        let (Some(t0), Some(now)) = (join.t0, now_ms) else {
            return None;
        };
        // Roll over to a new phase if the clock crossed a phase boundary.
        join.credit(now_ms);
        let phase = JoinBudget::phase_of(now.saturating_sub(t0));
        if join.toa_ms.saturating_add(toa_ms) <= JoinBudget::cap_ms(phase) {
            return None;
        }
        Some((JoinBudget::phase_end(t0, phase) - now) as u32)
    }

    /// Join completed: the join-cycle state is done.
    pub(crate) fn complete_join(&mut self) {
        self.join = None;
    }

    /// Last join attempt got no JoinAccept: this starts the retransmission
    /// interval. Only while a join cycle is running.
    pub(crate) fn record_join_failure(&mut self, now_ms: Option<u64>) {
        if let Some(join) = self.join.as_mut() {
            join.failed_at = now_ms;
            join.interval_ms = None;
        }
    }

    /// A new join cycle starts: the retransmission interval of the failed
    /// attempt no longer applies.
    pub(crate) fn start_join_cycle(&mut self) {
        if let Some(join) = self.join.as_mut() {
            join.clear_retry();
        }
    }

    /// Wait (ms) before a retransmitted Join-Request may go on the air:
    /// the 5..30 s interval from the last failed attempt, drawn once and
    /// then stable.
    pub(crate) fn join_retry_wait_ms<RNG: RngCore>(
        &mut self,
        rng: &mut RNG,
        now_ms: Option<u64>,
    ) -> Option<u32> {
        let join = self.join.as_mut()?;
        let (Some(at), Some(now)) = (join.failed_at, now_ms) else {
            return None;
        };
        if join.interval_ms.is_none() {
            // 5..30 s, the modulo bias is negligible for a duty-cycle interval.
            join.interval_ms = Some(5_000 + rng.next_u32() % 25_000);
        }
        let until = at.saturating_add(join.interval_ms.unwrap() as u64);
        if now >= until {
            join.clear_retry();
            return None;
        }
        Some((until - now) as u32)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    #[cfg(any(feature = "certification", feature = "multicast"))]
    use heapless::Vec;
    use rand_core::{Error as RandError, RngCore};

    #[cfg(any(feature = "certification", feature = "multicast"))]
    fn answer(bytes: &[u8]) -> Vec<u8, 256> {
        Vec::from_slice(bytes).unwrap()
    }

    #[cfg(feature = "certification")]
    #[test]
    fn certification_answer_is_staged_and_taken_once() {
        let mut scheduler = Scheduler::new();
        assert!(scheduler.take_due_certification().is_none());
        scheduler.stage_certification(answer(&[1, 2, 3]));
        assert_eq!(scheduler.take_due_certification(), Some(answer(&[1, 2, 3])));
        assert!(scheduler.take_due_certification().is_none());
    }

    #[cfg(feature = "certification")]
    #[test]
    fn certification_answer_replaces_the_previously_staged_one() {
        let mut scheduler = Scheduler::new();
        scheduler.stage_certification(answer(&[1]));
        scheduler.stage_certification(answer(&[2, 3]));
        assert_eq!(scheduler.take_due_certification(), Some(answer(&[2, 3])));
    }

    #[cfg(feature = "multicast")]
    #[test]
    fn multicast_setup_answers_accumulate() {
        let mut scheduler = Scheduler::new();
        scheduler.stage_multicast_setup(&answer(&[1]));
        scheduler.stage_multicast_setup(&answer(&[2, 3]));
        assert_eq!(scheduler.take_due_multicast_setup(), Some(answer(&[1, 2, 3])));
        assert!(scheduler.take_due_multicast_setup().is_none());
    }

    #[cfg(feature = "certification")]
    #[test]
    fn reset_drops_the_pending_answers() {
        let mut scheduler = Scheduler::new();
        #[cfg(feature = "certification")]
        scheduler.stage_certification(answer(&[1]));
        #[cfg(feature = "multicast")]
        scheduler.stage_multicast_setup(&answer(&[2]));
        scheduler.reset();
        #[cfg(feature = "certification")]
        assert!(scheduler.take_due_certification().is_none());
        #[cfg(feature = "multicast")]
        assert!(scheduler.take_due_multicast_setup().is_none());
    }

    const HOUR: u64 = 3_600_000;

    #[test]
    fn phase1_extends_to_hour11() {
        let mut scheduler = Scheduler::new();
        scheduler.account_join_budget(1_000, Some(0)); // t0 = 0
        // Hour 10 is still phase 1: the 36 s cap applies, not the 8.7 s day cap.
        assert_eq!(scheduler.join_wait_ms(30_000, Some(10 * HOUR)), None);
    }

    #[test]
    fn join_budget_follows_the_table56_phases() {
        let mut scheduler = Scheduler::new();
        // Phase 0 (first hour): 36 s cap.
        scheduler.account_join_budget(30_000, Some(0));
        assert_eq!(scheduler.join_wait_ms(5_000, Some(0)), None);
        assert_eq!(scheduler.join_wait_ms(7_000, Some(0)), Some(HOUR as u32));
        // Phase 1 (hours 1..11): a fresh 36 s cap.
        assert_eq!(scheduler.join_wait_ms(30_000, Some(HOUR)), None);
        // Day phases (from hour 11): 8.7 s per 24 h.
        scheduler.account_join_budget(8_000, Some(11 * HOUR));
        assert_eq!(scheduler.join_wait_ms(1_000, Some(11 * HOUR)), Some(24 * HOUR as u32));
        // Still the same day phase an hour later.
        assert!(scheduler.join_wait_ms(8_000, Some(12 * HOUR)).is_some());
        // A new day phase starts at hour 35.
        scheduler.account_join_budget(1_000, Some(35 * HOUR));
        assert_eq!(scheduler.join_wait_ms(7_000, Some(35 * HOUR)), None);
    }

    // A deterministic LCG with the PCG constants.
    // https://en.wikipedia.org/wiki/Permuted_congruential_generator
    struct SeqRng(u64);
    impl RngCore for SeqRng {
        fn next_u32(&mut self) -> u32 {
            self.next_u64() as u32
        }
        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            self.0
        }
        fn fill_bytes(&mut self, _bytes: &mut [u8]) {}
        fn try_fill_bytes(&mut self, bytes: &mut [u8]) -> core::result::Result<(), RandError> {
            self.fill_bytes(bytes);
            Ok(())
        }
    }

    #[test]
    fn the_join_retransmission_interval_is_5_to_30_s_and_stable() {
        let mut scheduler = Scheduler::new();
        scheduler.account_join_budget(100, Some(0)); // a join cycle is running
        scheduler.record_join_failure(Some(1_000));
        let mut rng = SeqRng(42);
        let wait = scheduler.join_retry_wait_ms(&mut rng, Some(1_000));
        assert!(wait.is_some_and(|w| (5_000..30_000).contains(&w)));
        // Stable: the same interval, one ms later.
        let wait2 = scheduler.join_retry_wait_ms(&mut rng, Some(1_001));
        assert_eq!(wait2, wait.map(|w| w - 1));
        // It elapses.
        let elapsed = scheduler.join_retry_wait_ms(&mut rng, Some(31_000));
        assert_eq!(elapsed, None);
        // No more interval after it has elapsed.
        assert_eq!(scheduler.join_retry_wait_ms(&mut rng, Some(40_000)), None);
    }

    #[test]
    fn a_successful_join_starts_a_fresh_join_budget() {
        let mut scheduler = Scheduler::new();
        scheduler.account_join_budget(36_000, Some(0));
        assert!(scheduler.join_wait_ms(1_000, Some(0)).is_some());
        scheduler.complete_join();
        assert_eq!(scheduler.join_wait_ms(30_000, Some(0)), None);
    }

    #[test]
    fn the_join_ledger_survives_a_session_reset() {
        let mut scheduler = Scheduler::new();
        scheduler.account_join_budget(35_000, Some(0));
        scheduler.reset();
        assert!(scheduler.join_wait_ms(2_000, Some(0)).is_some());
    }

    #[test]
    fn the_join_budget_is_not_enforced_without_a_clock() {
        let mut scheduler = Scheduler::new();
        // No clock: the airtime budget is not enforced in MAC.
        for _ in 0..10 {
            assert_eq!(scheduler.join_wait_ms(1_500, None), None);
            scheduler.account_join_budget(1_500, None);
        }
    }

    #[test]
    fn account_band_charges_the_current_slot() {
        let mut scheduler = Scheduler::new();
        let now = 5 * SLOT_MS;
        scheduler.account_band(0, 100, Some(now));
        let ledger = scheduler.bands[0].as_ref().unwrap();
        assert_eq!(ledger.slots[BandLedger::slot_of(now) as usize], 50);
    }

    #[test]
    fn band_budget_allows_airtime_within_the_window() {
        let mut scheduler = Scheduler::new();
        let budget = BandDuty::OnePercent.allowed_ms();
        scheduler.account_band(0, 1_000, Some(0));
        // 1_000 ms already spent, so up to the budget still fits now.
        assert_eq!(scheduler.band_wait_ms(0, BandDuty::OnePercent, budget - 1_000, Some(0)), None);
        // A frame past the whole budget never fits.
        assert_eq!(
            scheduler.band_wait_ms(0, BandDuty::OnePercent, budget + 1, Some(0)),
            Some(u32::MAX)
        );
    }

    #[cfg(feature = "certification")]
    #[test]
    fn band_airtime_does_not_accrue_while_deactivated() {
        let mut scheduler = Scheduler::new();
        let budget = BandDuty::OnePercent.allowed_ms();
        // Deactivated: account_band is a no-op.
        scheduler.set_duty_cycle_enforcement(false);
        scheduler.account_band(0, budget, Some(0));
        scheduler.set_duty_cycle_enforcement(true);
        // Nothing accrued while deactivated, so the band is still fresh.
        assert_eq!(scheduler.band_wait_ms(0, BandDuty::OnePercent, 1_000, Some(0)), None);
        // Activated: airtime accrues and a spent budget waits.
        scheduler.account_band(0, budget, Some(0));
        assert!(scheduler.band_wait_ms(0, BandDuty::OnePercent, 1_000, Some(0)).is_some());
    }

    /// A frame wider than the whole budget never fits, not even once the
    /// ledger has rolled empty.
    #[test]
    fn a_frame_larger_than_the_budget_never_fits() {
        let mut scheduler = Scheduler::new();
        // 0.1 %: 3_600 ms per hour, so a 4 s frame can never fit.
        scheduler.account_band(0, 1_000, Some(0));
        // An hour on, the charges have rolled out and the band is empty.
        scheduler.expire_bands(Some(HOUR));
        assert!(!scheduler.band_available(0, BandDuty::ZeroOnePercent, 4_000, Some(HOUR)));
    }

    /// Airtime leaves the ledger once it is an hour old, also when the
    /// update before that lands on its slot again.
    #[test]
    fn airtime_expires_after_an_update_on_the_same_slot() {
        let mut scheduler = Scheduler::new();
        let budget = BandDuty::OnePercent.allowed_ms();
        // The whole budget is spent at the end of a slot.
        let spent_at = SLOT_MS - 1_000;
        scheduler.account_band(0, budget, Some(spent_at));
        // Just under an hour on, the clock is on the same slot again.
        let same_slot = LEDGER_SLOTS as u64 * SLOT_MS;
        assert!(same_slot - spent_at < HOUR_MS);
        scheduler.expire_bands(Some(same_slot));
        // One slot later the airtime is over an hour old.
        let now = same_slot + SLOT_MS;
        assert!(now - spent_at > HOUR_MS);
        scheduler.expire_bands(Some(now));
        assert_eq!(scheduler.band_wait_ms(0, BandDuty::OnePercent, 1_000, Some(now)), None);
    }

    #[test]
    fn network_silence_is_toa_times_two_n_minus_one() {
        let mut scheduler = Scheduler::new();
        // 1/4: silence = 3 * ToA
        scheduler.set_max_duty_cycle(2);
        scheduler.account_network(100, Some(0));
        assert_eq!(scheduler.silence_wait_ms(Some(0)), Some(300));
        assert_eq!(scheduler.silence_wait_ms(Some(300)), None);
    }

    #[test]
    fn reset_forgets_the_network_duty_cycle() {
        let mut scheduler = Scheduler::new();
        scheduler.set_max_duty_cycle(1);
        scheduler.account_network(1_000, Some(0));
        assert_eq!(scheduler.silence_wait_ms(Some(0)), Some(1_000));

        scheduler.reset();
        assert_eq!(scheduler.silence_wait_ms(Some(0)), None);
        // The limit itself is gone, so a new transmission owes nothing.
        scheduler.account_network(1_000, Some(0));
        assert_eq!(scheduler.silence_remaining_ms(Some(0)), 0);
    }

    #[test]
    fn network_silence_accumulates() {
        let mut scheduler = Scheduler::new();
        // 1/2 duty cycle: each transmission owes one ToA of silence.
        scheduler.set_max_duty_cycle(1);
        scheduler.account_network(1_000, Some(0));
        // A second transmission owes another.
        scheduler.account_network(1_000, Some(0));
        assert_eq!(scheduler.silence_remaining_ms(Some(0)), 2_000);
    }

    /// The next transmission owes only its own airtime: the debt cannot carry
    /// over, because `send` refuses an uplink until the previous silence is
    /// served.
    #[test]
    fn network_silence_does_not_carry_over() {
        let mut scheduler = Scheduler::new();
        // 1/2 duty cycle: each transmission owes one ToA of silence.
        scheduler.set_max_duty_cycle(1);
        scheduler.account_network(1_000, Some(0));
        // The next transmission is only reachable once that silence is served.
        assert_eq!(scheduler.silence_remaining_ms(Some(1_000)), 0);
        scheduler.account_network(1_000, Some(1_000));
        // A fresh transmission owes one ToA, not two.
        assert_eq!(scheduler.silence_remaining_ms(Some(1_000)), 1_000);
    }

    #[test]
    fn network_silence_without_a_clock_is_charged_on_query() {
        let mut scheduler = Scheduler::new();
        // 1/2: silence = ToA
        scheduler.set_max_duty_cycle(1);
        scheduler.account_network(500, None);
        // The debt is handed to the caller and cleared.
        assert_eq!(scheduler.silence_wait_ms(None), Some(500));
        assert_eq!(scheduler.silence_wait_ms(None), None);
    }

    /// A deadline is absolute: with no clock to read it against the
    /// remaining silence is unknown, so the query drops it.
    #[test]
    fn a_clockless_query_cannot_interpret_a_deadline() {
        let mut scheduler = Scheduler::new();
        scheduler.set_max_duty_cycle(1);
        scheduler.account_network(1_000, Some(0));
        assert_eq!(scheduler.silence_wait_ms(None), None);
        // The debt is gone, so every later query agrees.
        assert_eq!(scheduler.silence_remaining_ms(None), 0);
    }

    #[test]
    fn clearing_the_network_limit_clears_the_silence_due() {
        let mut scheduler = Scheduler::new();
        scheduler.set_max_duty_cycle(1);
        scheduler.account_network(500, Some(0));
        scheduler.set_max_duty_cycle(0);
        assert_eq!(scheduler.silence_wait_ms(Some(0)), None);
        assert_eq!(scheduler.silence_remaining_ms(Some(0)), 0);
    }

    #[test]
    fn raising_the_network_limit_keeps_the_silence_due() {
        let mut scheduler = Scheduler::new();
        scheduler.set_max_duty_cycle(1);
        scheduler.account_network(500, Some(0));
        scheduler.set_max_duty_cycle(2);
        assert_eq!(scheduler.silence_wait_ms(Some(0)), Some(500));
    }
}
