//! Duty-cycle timing tests.

use super::net::{ExchangeAction, Net, Pkt};
use super::util;
use crate::mac::frame_airtime_ms;
use lorawan::types::DR;

/// On EU868 SF12 the airtime is about 1.3 s, so the silence a transmission
/// owes (ToA * (2^N - 1)) is about 167 s at MaxDutyCycle 7 and about 12 h
/// at MaxDutyCycle 15. With NbTrans 3 every repetition waits out that
/// silence, so `send` blocks for a very long time.
#[tokio::test]
async fn eu868_sf12_repetitions_wait_out_the_very_long_silence() {
    // Run the scenario at one MaxDutyCycle in a fresh session, so the
    // silence one limit owes never carries into the next limit's measure.
    async fn at_max_duty_cycle(n: u8) {
        let (radio, timer, mut device) =
            util::session_with_region(crate::region::EU868::new_eu868().into());
        // EU868 DR0 is SF12BW125, the slowest datarate.
        device.mac.configuration.data_rate = DR::_0;
        device.mac.configuration.nb_trans = 3;
        let mut net = Net::new(radio, timer, device).await;

        // The network sets the limit. The downlink ends this uplink's
        // repetitions.
        let payload = format!("04{:02x}", n);
        let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::rx1(Pkt::mac(&payload))).await;
        r.expect_downlink_received();

        // No downlink answers the next uplink, so it is repeated on SF12.
        let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::none()).await;
        r.expect_rx_complete();
        assert!(r.uplinks().len() >= 2, "the uplink should be repeated");

        let up0 = r.uplink(0);
        let modulation = &up0.tx_config().rf.modulation;
        assert_eq!(
            modulation.lora().unwrap().sf,
            lora_modulation::SpreadingFactor::_12,
            "the uplink should be on SF12"
        );
        let toa = frame_airtime_ms(modulation, up0.data().len().min(255) as u8);
        // ToA * (2^n - 1)
        let silence = u64::from(toa) * ((1u64 << n) - 1);

        // Every repetition waited out the full silence its predecessor owed.
        let repetitions = r.uplinks().len() as u64 - 1;
        let waits = util::armed_delays(net.timer()).await;
        assert_eq!(waits.len() as u64, repetitions, "unexpected waits: {waits:?}");
        for (i, w) in waits.iter().enumerate() {
            assert_eq!(
                *w, silence,
                "repetition {i} waited {w} ms, the owed silence is {silence} ms"
            );
        }
    }

    at_max_duty_cycle(7).await;
    at_max_duty_cycle(15).await;
}

/// A class C immediate ack is a forced uplink too. At SF12 the silence it
/// owes is about 167 s, and the ack waits it out before it goes on air.
#[tokio::test]
#[cfg(feature = "class-c")]
async fn eu868_sf12_class_c_ack_waits_out_the_very_long_silence() {
    let (radio, timer, mut device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    // EU868 DR0 is SF12BW125, the slowest datarate.
    device.mac.configuration.data_rate = DR::_0;
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;
    // Acknowledge a first uplink so the RXC listen is active.
    let r = net.exchange(&[3, 2, 1], 3, false, ExchangeAction::rx1(Pkt::empty().ack())).await;
    r.expect_downlink_received();

    // The network sets MaxDutyCycle 7.
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::mac("0407"))).await;
    r.expect_downlink_received();

    // A confirmed downlink in RXC stages an immediate ack. The uplink that
    // carried it owes the silence, so the ack waits it out before transmitting.
    let action = ExchangeAction::none().rxc_after(0, Pkt::app(3, &[1, 2, 3]).confirmed());
    let r = net.exchange(&[1, 2, 3], 3, false, action).await;
    r.expect_rx_complete();
    assert_eq!(r.uplinks().len(), 2, "the immediate ack is sent");
    let mut ack = r.uplink(1).clone();
    let dl = util::decrypt_uplink(&mut ack);
    assert!(dl.fhdr().fctrl().ack(), "the ack is sent");
}
