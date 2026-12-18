//! EU868 duty-cycle band budget testcases.

use super::{decrypt_uplink, exhaust_the_default_band, net, util};
use crate::async_device::radio::Timer;
use crate::async_device::test::timer::TimerKind;
use crate::mac::frame_airtime_ms;
use crate::mac::scheduler::TICK_MS;
use crate::region::EU868;
use lorawan::parser::FrmPayload;
use net::{ExchangeAction, Net, Pkt};

/// A staged answer that no longer fits the band budget stays pending and
/// goes out on a later uplink once the window rolls over.
#[tokio::test]
async fn a_deferred_answer_goes_out_on_a_later_uplink() {
    let (radio, timer, mut device) = util::session_with_region(EU868::new_eu868().into());
    exhaust_the_default_band(&mut device);
    let mut net = Net::new(radio, timer, device).await;

    // Step 1: the band budget defers the staged answer, so the exchange
    // returns the app frame's own result.
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::cp_cmd("09"))).await;
    r.expect_rx_complete();
    assert_eq!(r.uplinks().len(), 1, "the deferred answer must not go on air");

    // Step 2: after the rollover, the next uplink carries the answer.
    net.timer().advance_ms(3_600_000);
    let r = net.exchange(&[4, 5, 6], 3, false, ExchangeAction::none()).await;
    r.expect_rx_complete();
    let mut uplink = r.uplink(0).clone();
    let dl = decrypt_uplink(&mut uplink);
    assert_eq!(dl.fhdr().fcnt() as u32, 1, "FCntUp");
    assert_eq!(dl.f_port(), Some(224), "FPort");
    let expected: &[u8] = &[0x09, 0x01, 0x00];
    match dl.frm_payload() {
        FrmPayload::Data(data) => assert_eq!(data, expected, "FRMPayload"),
        _ => panic!("expected a data payload"),
    }
}

/// An uplink goes out despite a full band once enforcement is deactivated.
#[tokio::test]
async fn deactivating_enforcement_lets_an_uplink_out_on_a_full_band() {
    let (radio, timer, mut device) = util::session_with_region(EU868::new_eu868().into());
    // Fill the band while enforcement is still on, leaving room for the
    // deactivation exchange's own uplink.
    exhaust_the_default_band(&mut device);
    let mut net = Net::new(radio, timer, device).await;

    // Deactivate regional duty-cycle enforcement (CID 0x05, payload 0x00).
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::cp_cmd("0500"))).await;
    r.expect_downlink_received();

    // The band is full now, but enforcement is off, so the uplink goes out.
    let r = net.exchange(&[4, 5, 6], 3, false, ExchangeAction::none()).await;
    r.expect_rx_complete();
    assert!(!r.uplinks().is_empty(), "deactivated enforcement must not defer the uplink");
}

/// A staged answer waits out the network silence, but not the band budget:
/// when the band is full as well, the answer stays pending and `send`
/// returns, as it does without a network duty cycle.
#[tokio::test]
async fn a_staged_answer_does_not_wait_out_a_full_band() {
    let (radio, timer, device) = util::session_with_region(EU868::new_eu868().into());
    let mut net = Net::new(radio, timer, device).await;

    // The network sets 1/2 duty cycle (silence = ToA).
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::mac("0401"))).await;
    r.expect_downlink_received();

    // An hour on the band is empty again. Fill it, leaving room for exactly
    // the next application frame: MHDR + FHDR with the DutyCycleAns in
    // FOpts + FPort + 3 bytes + MIC.
    net.timer().advance_ms(3_600_000);
    let device = net.device();
    let now = device.timer.now_ms().await;
    let (tx_config, _rx) = device.mac.retransmit_config(&mut rand::rngs::OsRng, 17, now);
    let toa_ms = frame_airtime_ms(&tx_config.rf.modulation, 17);
    let (_, band) = device.mac.region.duty_cycle_band(tx_config.rf.frequency).unwrap();
    let room = band.regulation.allowed_ms() - toa_ms;
    device.mac.account_uplink(&tx_config, room - room % TICK_MS, now);
    // Let the silence that owes pass. The band stays full.
    net.timer().advance_ms(60_000);

    // The application frame takes the last of the band and owes `toa_ms`
    // of silence. The certification answer staged in its RX1 has no room
    // in the band for the rest of the hour.
    let r = net.exchange(&[4, 5, 6], 3, false, ExchangeAction::rx1(Pkt::cp_cmd("09"))).await;
    r.expect_rx_complete();

    // `send` did not sit out the band's wait to get the answer out.
    let longest = net
        .timer()
        .timers()
        .await
        .into_iter()
        .filter_map(|(kind, ms)| (kind == TimerKind::Delay).then_some(ms))
        .max()
        .unwrap_or(0);
    assert!(
        longest <= u64::from(toa_ms),
        "send waited {longest} ms for the answer, the silence owed is {toa_ms} ms"
    );
}

/// The same for an immediate ack staged while listening in class C: the
/// listen waits out the network silence, not a full band.
#[cfg(feature = "class-c")]
#[tokio::test]
async fn a_class_c_ack_does_not_wait_out_a_full_band() {
    let (radio, timer, mut device) = util::session_with_region(EU868::new_eu868().into());
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    // The network sets 1/2 duty cycle (silence = ToA).
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::mac("0401"))).await;
    r.expect_downlink_received();

    // An hour on the band is empty again. Fill it, leaving room for exactly
    // the next application frame: MHDR + FHDR with the DutyCycleAns in
    // FOpts + FPort + 3 bytes + MIC.
    net.timer().advance_ms(3_600_000);
    let device = net.device();
    let now = device.timer.now_ms().await;
    let (tx_config, _rx) = device.mac.retransmit_config(&mut rand::rngs::OsRng, 17, now);
    let toa_ms = frame_airtime_ms(&tx_config.rf.modulation, 17);
    let (_, band) = device.mac.region.duty_cycle_band(tx_config.rf.frequency).unwrap();
    let room = band.regulation.allowed_ms() - toa_ms;
    device.mac.account_uplink(&tx_config, room - room % TICK_MS, now);
    // Let the silence that owes pass. The band stays full.
    net.timer().advance_ms(60_000);

    // The application frame takes the last of the band and owes `toa_ms`
    // of silence.
    let r = net.exchange(&[4, 5, 6], 3, false, ExchangeAction::none()).await;
    r.expect_rx_complete();
    let before = net.timer().timers().await.len();

    // A confirmed downlink in RXC stages an immediate ack, which has no
    // room in the band for the rest of the hour.
    net.listen(vec![Pkt::app(3, &[1, 2, 3]).confirmed()]).await;

    // The listen did not sit out the band's wait to get the ack out.
    let longest = net
        .timer()
        .timers()
        .await
        .into_iter()
        .skip(before)
        .filter_map(|(kind, ms)| (kind == TimerKind::Delay).then_some(ms))
        .max()
        .unwrap_or(0);
    assert!(
        longest <= u64::from(toa_ms),
        "listen waited {longest} ms for the ack, the silence owed is {toa_ms} ms"
    );
}

/// A full band is a duty-cycle limitation too: an ack it holds back past
/// the class C deadline is dropped, not carried by an uplink an hour
/// later (L2 1.0.4: "the end-device SHALL act as if the uplink frame with
/// the ACK bit set was sent").
#[cfg(feature = "class-c")]
#[tokio::test]
async fn a_class_c_ack_held_back_by_a_full_band_is_not_sent_late() {
    let (radio, timer, mut device) = util::session_with_region(EU868::new_eu868().into());
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    // Fill the band, leaving room for exactly the next application frame:
    // MHDR + FHDR + FPort + 3 bytes + MIC.
    let device = net.device();
    let now = device.timer.now_ms().await;
    let (tx_config, _rx) = device.mac.retransmit_config(&mut rand::rngs::OsRng, 16, now);
    let toa_ms = frame_airtime_ms(&tx_config.rf.modulation, 16);
    let (_, band) = device.mac.region.duty_cycle_band(tx_config.rf.frequency).unwrap();
    let room = band.regulation.allowed_ms() - toa_ms;
    device.mac.account_uplink(&tx_config, room - room % TICK_MS, now);

    // The application frame takes the last of the band.
    let r = net.exchange(&[4, 5, 6], 3, false, ExchangeAction::none()).await;
    r.expect_rx_complete();

    // A confirmed downlink in RXC stages an immediate ack, which has no
    // room in the band for the rest of the hour.
    let r = net.listen(vec![Pkt::app(3, &[1, 2, 3]).confirmed()]).await;
    assert!(r.uplinks().is_empty(), "the band is full");

    // Once the band has room again, the next uplink does not carry the ack.
    net.timer().advance_ms(3_700_000);
    let r = net.exchange(&[7, 8, 9], 3, false, ExchangeAction::none()).await;
    r.expect_rx_complete();
    let mut uplink = r.uplink(0).clone();
    let dl = decrypt_uplink(&mut uplink);
    assert!(!dl.fhdr().fctrl().ack(), "the ack went out an hour after the confirmed downlink");
}

#[cfg(feature = "class-c")]
#[tokio::test]
#[should_panic(expected = "stale ACK a minute later")]
async fn class_c_ack_near_band_rollover_does_not_leak_into_a_late_uplink() {
    let (radio, timer, mut device) = util::session_with_region(EU868::new_eu868().into());
    device.enable_class_c();
    exhaust_the_default_band(&mut device);
    let mut net = Net::new(radio, timer, device).await;

    // Use the last available airtime, then receive a confirmed downlink
    // five seconds before the band reopens, within the eight-second budget.
    net.exchange(&[4, 5, 6], 3, false, ExchangeAction::none()).await.expect_rx_complete();
    net.timer().advance_ms(3_595_000);
    net.listen(vec![Pkt::app(3, &[1, 2, 3]).confirmed()]).await.expect_downlink_received();

    net.timer().advance_ms(60_000);
    let r = net.exchange(&[7, 8, 9], 3, false, ExchangeAction::none()).await;
    r.expect_rx_complete();
    let mut uplink = r.uplink(0).clone();
    assert!(!decrypt_uplink(&mut uplink).fhdr().fctrl().ack(), "stale ACK a minute later");
}
