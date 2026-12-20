//! LoRaWAN 1.0.4 Certification testcases
//! Based on LoRaWAN 1.0.4 End Device Certification Test Specification v1.6.1
//!
//! MAC testcases common for all regions:
//! * DevStatusReq (2.5.1)
//! * RXTimingSetupReq (2.5.5)
//! * LinkCheckReq (2.5.7)
//! * DeviceTimeReq (2.5.10)
//! * RxAppCnt (certification protocol)
//!
//! Region-specific tests (in separate files):
//! * NewChannelReq (2.5.2)
//! * DlChannelReq (2.5.3)
//! * RXParamSetupReq (2.5.4)
//!
//! * DutyCycleReq (2.5.9)
//!
//! TODO:
//! * TXParamSetupReq (2.5.6)
//! * LinkADRReq (2.5.8)
use super::util::armed_delays;
use super::{decrypt_uplink, net, util};
use crate::DeviceHandler;
use crate::mac::frame_airtime_ms;
use crate::test_util::Uplink;
use net::{ExchangeAction, Net, Pkt};
use std::sync::atomic::Ordering;

use lorawan::maccommands::parse_uplink_mac_commands;
use lorawan::parser::FrmPayload;
use lorawan::types::DR;

/// Check an uplink is a certification answer (FPort 224) with `payload`.
pub(super) fn assert_cp_answer(uplink: &Uplink, payload: &[u8]) {
    let mut uplink = uplink.clone();
    let dl = decrypt_uplink(&mut uplink);
    assert_eq!(dl.f_port(), Some(224));
    assert_eq!(dl.frm_payload(), FrmPayload::Data(payload));
}

#[derive(Clone)]
struct FirmwareHandler {
    version: [u8; 4],
}

impl crate::DeviceHandler for FirmwareHandler {
    fn firmware_version(&self) -> [u8; 4] {
        self.version
    }
}

#[tokio::test]
async fn dut_versions_reports_application_firmware_version() {
    let handler = FirmwareHandler { version: [2, 3, 4, 5] };
    assert_eq!(handler.firmware_version(), [2, 3, 4, 5]);

    let (radio, timer, device) = util::setup_with_session_and_handler(handler);
    let mut net = Net::new(radio, timer, device).await;
    // DutVersionsAns is 13 bytes; US915 DR0 fits 11.
    net.device().set_adr(false);
    net.device().set_datarate(DR::_3).unwrap();

    let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::rx1(Pkt::cp_cmd("7f"))).await;
    r.expect_rx_complete();
    assert_eq!(r.uplinks().len(), 2, "DutVersionsReq must be answered");

    let mut uplink = r.uplink(1).clone();
    let dl = decrypt_uplink(&mut uplink);
    assert_eq!(dl.f_port(), Some(224));
    let FrmPayload::Data(data) = dl.frm_payload() else {
        panic!("expected a data payload");
    };
    assert_eq!(data[0], 0x7f);
    assert_eq!(&data[1..5], &[2, 3, 4, 5]);
}

#[tokio::test]
async fn dut_versions_without_nvm_reports_lorawan_1_0_2() {
    let (radio, timer, device) = util::setup_with_session();
    let mut net = Net::new(radio, timer, device).await;
    // DutVersionsAns is 13 bytes; US915 DR0 fits 11.
    net.device().set_adr(false);
    net.device().set_datarate(DR::_3).unwrap();

    let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::rx1(Pkt::cp_cmd("7f"))).await;
    r.expect_rx_complete();
    assert_eq!(r.uplinks().len(), 2, "DutVersionsReq must be answered");

    assert_cp_answer(r.uplink(1), &[0x7f, 0, 0, 0, 0, 1, 0, 2, 0, 2, 1, 0, 3]);
}

#[tokio::test]
async fn dut_versions_over_the_datarate_limit_sends_nothing() {
    let (radio, timer, device) = util::setup_with_session();
    let mut net = Net::new(radio, timer, device).await;
    // DutVersionsAns is 13 bytes; US915 DR0 fits 11, so it can never go out.
    net.device().set_adr(false);
    net.device().set_datarate(DR::_0).unwrap();

    let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::rx1(Pkt::cp_cmd("7f"))).await;
    r.expect_rx_complete();
    assert_eq!(r.uplinks().len(), 1, "an unsendable answer must not cost an empty uplink");
}

#[tokio::test]
/// 2.5.1. DevStatusReq test
/// Same scenario is used for all regions.
async fn eu868_devstatusreq_test() {
    let (radio, timer, mut device) =
        util::session_with_region_and_battery(crate::region::EU868::new_eu868().into(), 170);
    device.radio.set_snr(-15);
    let mut net = Net::new(radio, timer, device).await;

    // Step 1: send uplink, TCL responds with MAC:DevStatusReq
    let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::rx1(Pkt::mac("06"))).await;
    r.expect_downlink_received();

    let expected_ans = [0x06, 170, net.device().radio.snr_scaled()];

    // Check whether uplink has been populated with requested MAC:DevStatusAns command
    let session = net.device().mac.get_session().unwrap();
    let data = session.uplink.mac_commands();
    assert_eq!(parse_uplink_mac_commands(data).count(), 1);
    assert_eq!(data, &expected_ans);

    // Step 2: send uplink, check whether DevStatusAns is present in MAC
    let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::none()).await;
    r.expect_rx_complete();
    let mut uplink = r.uplink(0).clone();
    assert_eq!(decrypt_uplink(&mut uplink).fhdr().f_opts(), &expected_ans);

    // Step 3: a downlink without DevStatusReq does not read the battery
    let r = net.exchange(&[1, 2, 3], 2, false, ExchangeAction::rx1(Pkt::app(1, &[0xAA]))).await;
    r.expect_downlink_received();
    assert_eq!(net.device().handler.battery_reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
/// 2.5.5. RxTimingSetup test
/// Same scenario is used for all regions.
async fn rxtimingsetup_eu868() {
    let (radio, timer, device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    let mut net = Net::new(radio, timer, device).await;

    // Step 1: send uplink, TCL responds with RXTimingSetupReq del=15
    let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::rx1(Pkt::mac("080F"))).await;
    r.expect_downlink_received();

    // Check whether uplink has been populated with the RXTimingSetupAns
    let session = net.device().mac.get_session().unwrap();
    let data = session.uplink.mac_commands();
    assert_eq!(parse_uplink_mac_commands(data).count(), 1);
    assert_eq!(data, [0x08]);

    // Step 2: send uplink, check whether response is present in MAC
    let r = net.exchange(&[1, 2, 3], 2, false, ExchangeAction::none()).await;
    r.expect_rx_complete();
    let mut uplink = r.uplink(0).clone();
    assert_eq!(decrypt_uplink(&mut uplink).fhdr().f_opts(), [0x08]);

    // The answer is repeated until a downlink arrives
    let session = net.device().mac.get_session().unwrap();
    let data = session.uplink.mac_commands();
    assert_eq!(parse_uplink_mac_commands(data).count(), 1);
    assert_eq!(data, [0x08]);

    // Step 3: trigger uplink with no data, TCL responds with
    // CP:EchoPayloadReq. The EchoIncPayloadAns is a regular uplink: it
    // opens its own RX windows.
    let r = net.exchange(&[], 2, false, ExchangeAction::rx1(Pkt::cp_cmd("08010203"))).await;
    r.expect_rx_complete();
    // The answer was transmitted inside the uplink's RX window
    assert_eq!(r.uplinks().len(), 2);
    assert_cp_answer(r.uplink(1), &[0x08, 0x02, 0x03, 0x04]);

    // Check that uplink has been cleared after receiving frame
    let session = net.device().mac.get_session().unwrap();
    let data = session.uplink.mac_commands();
    assert_eq!(parse_uplink_mac_commands(data).count(), 0);
}

#[tokio::test]
/// 2.5.7. LinkCheckReq test
/// Same scenario is used for all regions.
async fn eu868_linkcheckreq_test() {
    let (radio, timer, device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    let mut net = Net::new(radio, timer, device).await;

    // Step 1: send uplink, TCL responds with CP:LinkCheckReq
    let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::rx1(Pkt::cp_cmd("20"))).await;
    // TODO: LinkCheckReq should be triggered automatically or not?
    r.expect_rx_complete();

    // Check whether uplink has been populated with requested MAC:LinkCheckReq command
    let session = net.device().mac.get_session().unwrap();
    let data = session.uplink.mac_commands();
    assert_eq!(parse_uplink_mac_commands(data).count(), 1);
    assert_eq!(data, &[0x2]);

    // Step 2: trigger uplink with no data, TCL responds with MAC:LinkCheckAns
    let r = net.exchange(&[], 2, false, ExchangeAction::rx1(Pkt::mac("020301"))).await;
    r.expect_downlink_received();
    // Check whether the uplink contained the LinkCheckReq command
    let mut uplink = r.uplink(0).clone();
    assert_eq!(decrypt_uplink(&mut uplink).fhdr().f_opts(), [0x2]);

    // Step 3: Trigger empty uplink, TCL responds with FP:EchoPayloadReq
    let r = net.exchange(&[], 3, false, ExchangeAction::rx1(Pkt::cp_cmd("08010203"))).await;
    r.expect_rx_complete();

    // Step 4: DUT automatically responded with FP:EchoPayloadAns
    assert_eq!(r.uplinks().len(), 2);
    assert_cp_answer(r.uplink(1), &[0x08, 0x02, 0x03, 0x04]);
}

#[tokio::test]
/// 2.5.10. DeviceTimeReq test
/// Same scenario is used for all regions.
///
/// The DUT is triggered to send a `DeviceTimeReq` MAC command, answers the
/// network's `DeviceTimeAns` with the provided GPS time, and makes that time
/// available to the application via `take_device_time`.
async fn eu868_devicetimereq_test() {
    let (radio, timer, device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    let mut net = Net::new(radio, timer, device).await;

    // Step 1: send uplink, TCL responds with CP:DeviceTimeReq
    let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::rx1(Pkt::cp_cmd("21"))).await;
    r.expect_rx_complete();

    // Check whether uplink has been populated with requested MAC:DeviceTimeReq command
    let session = net.device().mac.get_session().unwrap();
    let data = session.uplink.mac_commands();
    assert_eq!(parse_uplink_mac_commands(data).count(), 1);
    assert_eq!(data, &[0x0D]);

    // Step 2: trigger uplink with no data, TCL responds with MAC:DeviceTimeAns.
    // DeviceTimeAns = CID 0x0D + seconds (4 LE) + fraction (1/256 s).
    // Seconds 0x01020304, fraction 0x80.
    let r = net.exchange(&[], 2, false, ExchangeAction::rx1(Pkt::mac("0D0403020180"))).await;
    r.expect_downlink_received();
    // Check whether the uplink contained the DeviceTimeReq command
    let mut uplink = r.uplink(0).clone();
    assert_eq!(decrypt_uplink(&mut uplink).fhdr().f_opts(), [0x0D]);

    // The device exposes the GPS time provided by the network.
    assert_eq!(
        net.device().take_device_time(),
        Some(crate::mac::DeviceTime { seconds: 0x01020304, fraction: 0x80 })
    );
    // The value is consumed by the read.
    assert_eq!(net.device().take_device_time(), None);
}

#[tokio::test]
/// RxAppCnt test (certification protocol): the DUT increments RxAppCnt for
/// each applicative downlink, i.e. a frame with FPort > 0, plus an empty
/// downlink frame with the FCtrl ACK bit set (whether or not it carries a
/// FPort 0 MAC-command payload). Downlinks without application data and
/// without the ACK bit are not counted. The final RxAppCntAns reports the
/// number of counted downlinks, including the RxAppCntReq itself.
///
/// Runs in class C; the RxAppCntReq is delivered in the TX->RX1 gap,
/// so the answer is transmitted in place as a regular uplink.
async fn eu868_rxappcnt_test() {
    let (radio, timer, mut device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    // Downlink 1: FPort 3 without the ACK bit: application data, counted.
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::app(3, &[1, 2, 3]))).await;
    r.expect_downlink_received();

    // Downlink 2: FPort 3 with the ACK bit: application data, counted.
    let r = net
        .exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::app(3, &[1, 2, 3]).ack()))
        .await;
    r.expect_downlink_received();

    // Downlink 3: FPort 0, empty MAC-command payload, no ACK bit:
    // not counted.
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::mac(""))).await;
    r.expect_downlink_received();

    // Downlink 4: FPort 0, empty MAC-command payload, ACK bit:
    // counted as an applicative downlink.
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::mac("").ack())).await;
    r.expect_downlink_received();

    // Downlink 5: no FPort and no FRMPayload, no ACK bit: not counted.
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::empty())).await;
    r.expect_downlink_received();

    // Downlink 6: no FPort and no FRMPayload, ACK bit: counted as an
    // applicative downlink.
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::empty().ack())).await;
    r.expect_downlink_received();

    // Downlink 7: CP-CMD RxAppCntReq (FPort 224) in the TX->RX1 gap:
    // counted. The answer reports the number of counted downlinks so far,
    // i.e. 5 (downlinks 1, 2, 4, 6 and 7), and is transmitted in the gap.
    // The answer then runs its own RX1/RX2 windows.
    let r = net
        .exchange(&[1, 2, 3], 3, false, ExchangeAction::none().rxc_after(0, Pkt::cp_cmd("09")))
        .await;
    r.expect_rx_complete();
    assert_eq!(r.uplinks().len(), 2);
    assert_cp_answer(r.uplink(1), &[0x09, 0x05, 0x00]);

    // Final state: 5 applicative downlinks counted, and the answer
    // consumed exactly one FCntUp.
    let session = net.device().mac.get_session().unwrap();
    assert_eq!(session.rx_app_cnt, 5);
    assert_eq!(session.fcnt_up, 8);
}

#[tokio::test]
/// 2.5.9. DutyCycleReq test: a certification answer is a device-internal
/// transmission, not an application uplink. When it is due while the
/// silence is due, the device waits it out itself (arming a Delay timer,
/// which credits the virtual clock) and transmits the answer once the
/// deadline has passed. This is the live-test scenario: the tester sends
/// the command inside the silence due by the uplink's own airtime.
async fn eu868_dutycyclereq_certification_answer_waits_out_the_silence() {
    let (radio, timer, device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    let mut net = Net::new(radio, timer, device).await;

    // Step 1: set the limit (N=7).
    let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::rx1(Pkt::mac("0407"))).await;
    r.expect_downlink_received();

    // Step 2: the answer uplink (carrying the DutyCycleAns) incurs a silence
    // of `toa * 127` ms. The certification command arrives in the same
    // uplink's RX1, inside the due silence, so the device must wait out
    // the remainder before transmitting the answer.
    let r = net.exchange(&[0u8; 10], 1, false, ExchangeAction::rx1(Pkt::cp_cmd("08010203"))).await;
    r.expect_rx_complete();
    // The uplink plus the certification answer.
    assert_eq!(r.uplinks().len(), 2);
    assert_cp_answer(r.uplink(1), &[0x08, 0x02, 0x03, 0x04]);

    // The only Delay timer armed during the exchange is the wait for the
    // duty-cycle silence: the uplink's full due time, credited to the
    // clock by the fire.
    let up0 = r.uplink(0);
    let toa = frame_airtime_ms(&up0.tx_config().rf.modulation, up0.data().len().min(255) as u8);
    let due = toa * 127;
    let delays = armed_delays(net.timer()).await;
    assert_eq!(delays, vec![u64::from(due)], "unexpected waits: {delays:?}");

    // The answer is a regular uplink: it incurs its own silence, and no
    // virtual time has passed since it was transmitted (the answer's RX
    // window fires are harness-scheduled).
    let ans = r.uplink(1);
    let ans_toa = frame_airtime_ms(&ans.tx_config().rf.modulation, ans.data().len().min(255) as u8);
    assert_eq!(net.device().duty_cycle_silence_due_ms().await, ans_toa * 127);
}

/// A repetition of the frame (NbTrans) is a transmission like any other:
/// it must not go on air while the silence owed for the previous one is
/// still due.
#[tokio::test]
async fn eu868_dutycyclereq_retransmissions_respect_the_silence() {
    let (radio, timer, mut device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    device.mac.configuration.nb_trans = 3;
    let mut net = Net::new(radio, timer, device).await;

    // The network sets 1/2 duty cycle (silence = ToA). The downlink ends
    // this uplink's repetitions.
    let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::rx1(Pkt::mac("0401"))).await;
    r.expect_downlink_received();
    assert_eq!(r.uplinks().len(), 1);

    // No downlink answers the next uplink, so it is repeated.
    let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::none()).await;
    r.expect_rx_complete();

    // Every repetition that went on air was preceded by the silence its
    // predecessor owed.
    let up0 = r.uplink(0);
    let toa = frame_airtime_ms(&up0.tx_config().rf.modulation, up0.data().len().min(255) as u8);
    let repetitions = r.uplinks().len() as u64 - 1;
    let waited: u64 = armed_delays(net.timer()).await.iter().sum();
    assert!(
        waited >= repetitions * u64::from(toa),
        "{repetitions} repetitions went out after {waited} ms of silence, each owes {toa} ms"
    );
}

/// Without a clock the silence is a duration, not a deadline: once a
/// repetition has waited it out, it is served and the next repetition owes
/// only its own.
#[tokio::test]
async fn dutycyclereq_retransmissions_without_a_clock_wait_each_silence_once() {
    let (radio, timer, mut device) = util::setup_without_clock_with_session();
    device.mac.configuration.nb_trans = 3;
    let mut net = Net::new(radio, timer, device).await;

    // The network sets 1/2 duty cycle (silence = ToA). The downlink ends
    // this uplink's repetitions.
    let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::rx1(Pkt::mac("0401"))).await;
    r.expect_downlink_received();
    let before = armed_delays(net.timer()).await.len();

    // No downlink answers the next uplink, so it is repeated twice.
    let r = net.exchange(&[1, 2, 3], 1, false, ExchangeAction::none()).await;
    r.expect_rx_complete();
    assert_eq!(r.uplinks().len(), 3);

    let up0 = r.uplink(0);
    let toa = frame_airtime_ms(&up0.tx_config().rf.modulation, up0.data().len().min(255) as u8);
    let waits = armed_delays(net.timer()).await.split_off(before);
    let longest = waits.iter().copied().max().unwrap_or(0);
    assert!(
        longest <= u64::from(toa),
        "a repetition waited {longest} ms, each transmission owes {toa} ms (waits: {waits:?})"
    );
    // The last transmission owes its own silence, nothing more.
    assert_eq!(net.device().duty_cycle_silence_due_ms().await, toa);
}

/// A staged certification answer is a forced uplink like the NbTrans
/// repetitions: it waits out the silence owed by the uplink that staged it,
/// about 167 s at SF12 with MaxDutyCycle 7.
#[tokio::test]
#[cfg(feature = "region-eu868")]
async fn eu868_sf12_staged_answer_waits_out_the_very_long_silence() {
    let (radio, timer, mut device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    // EU868 DR0 is SF12BW125, the slowest datarate.
    device.mac.configuration.data_rate = DR::_0;
    let mut net = Net::new(radio, timer, device).await;

    // The network sets MaxDutyCycle 7.
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::mac("0407"))).await;
    r.expect_downlink_received();

    // The next uplink incurs the silence. The certification answer staged in
    // its RX1 waits that silence out before it goes on air.
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::cp_cmd("09"))).await;
    r.expect_rx_complete();
    assert_eq!(r.uplinks().len(), 2, "the answer is sent");
    let mut answer = r.uplink(1).clone();
    let dl = decrypt_uplink(&mut answer);
    assert_eq!(dl.f_port(), Some(224), "the answer replaces the app data");

    let up0 = r.uplink(0);
    let toa = frame_airtime_ms(&up0.tx_config().rf.modulation, up0.data().len().min(255) as u8);
    // ToA * (2^7 - 1)
    let due = u64::from(toa) * 127;
    let delays = armed_delays(net.timer()).await;
    assert_eq!(delays, vec![due], "unexpected waits: {delays:?}");
}
