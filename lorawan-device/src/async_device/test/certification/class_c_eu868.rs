//! LoRaWAN 1.0.4 Class C certification testcases for EU868.
//!
use super::{net, util};
use lorawan::types::DeviceClass;
use net::{ExchangeAction, Net, Pkt};

/// Based on TP_C_EU868_ED_MAC_104_BV_000 - Testing for downlinks of an
/// Unconfirmed frame on RX1 and a Confirmed frame on RXC (2-3) window.
///
/// Step 19 sets a 20 s uplink periodicity and Step 20 sends a confirmed
/// TxFramesCtrlReq in RXC. The DUT must acknowledge it immediately, not with
/// the next periodic uplink.
#[cfg(feature = "class-c")]
#[tokio::test]
async fn eu868_class_c_confirmed_downlink_in_rxc_is_acknowledged() {
    let (radio, timer, mut device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    let action = ExchangeAction::none()
        .in_window(1, Pkt::cp_cmd("0603"))
        .rxc_after(1, Pkt::cp_cmd("0700").confirmed());
    let r = net.exchange(&[1, 2, 3], 3, false, action).await;
    r.expect_rx_complete();
    assert_eq!(net.device().get_override_periodicity(), Some(20));

    assert_eq!(r.uplinks().len(), 2, "confirmed downlink must be acknowledged");
    let mut uplink = r.uplink(1).clone();
    let dl = util::decrypt_uplink(&mut uplink);
    assert!(dl.fhdr().fctrl().ack(), "ACK bit must be set");
    assert!(!dl.is_confirmed(), "the ACK is an unconfirmed uplink");
    assert_eq!(dl.f_port(), None, "an ACK-only uplink has no FPort");
}

/// A confirmed certification command that produces no application response
/// (such as `TxPeriodicityChangeReq`) received during `retransmit_wait`
/// must still transmit its immediate ACK rather than leaving it stashed.
#[cfg(feature = "class-c")]
#[tokio::test]
async fn eu868_class_c_confirmed_tx_periodicity_in_retransmit_wait_is_acked() {
    let (radio, timer, mut device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;
    net.exchange(&[1], 1, false, ExchangeAction::none()).await.expect_rx_complete();

    let action = ExchangeAction::none().rxc_after(2, Pkt::cp_cmd("0603").confirmed());
    let r = net.exchange(&[1, 2, 3], 3, true, action).await;
    assert_eq!(net.device().get_override_periodicity(), Some(20));

    assert_eq!(r.uplinks().len(), 2, "confirmed TxPeriodicityChangeReq must be acknowledged");
    let mut ack = r.uplink(1).clone();
    let dl = util::decrypt_uplink(&mut ack);
    assert!(dl.fhdr().fctrl().ack(), "ACK bit must be set");
    assert!(!dl.is_confirmed(), "the ACK is an unconfirmed uplink");
    assert_eq!(dl.f_port(), None, "an ACK-only uplink has no FPort");
}

/// A certification answer staged in RXC is sent right away, before the next
/// command arrives. Each DutVersionsReq gets its own answer uplink.
#[cfg(feature = "class-c")]
#[tokio::test]
async fn eu868_class_c_cert_answers_in_rxc_are_sent_right_away() {
    let (radio, timer, mut device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;
    // An uplink first, which leaves the radio in RXC.
    net.exchange(&[1, 2, 3], 3, false, ExchangeAction::none()).await.expect_rx_complete();

    let r = net.listen(vec![Pkt::cp_cmd("7F"), Pkt::cp_cmd("7F"), Pkt::app(1, &[9])]).await;
    r.expect_downlink_received();
    assert_eq!(r.uplinks().len(), 2, "one DutVersionsAns uplink per DutVersionsReq");
    for uplink in r.uplinks() {
        let mut uplink = uplink.clone();
        assert_eq!(util::decrypt_uplink(&mut uplink).f_port(), Some(224));
    }
}

/// Step 81 of TP_C_EU868_ED_MAC_104_BV_000: a confirmed SwitchClassReq
/// asking for Class A, received in RX1. The device must stop being Class C:
/// the next uplink opens only the Class A receive windows.
#[cfg(feature = "class-c")]
#[tokio::test]
async fn eu868_switch_class_req_to_a_stops_class_c() {
    let (radio, timer, mut device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    let r = net
        .exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::cp_cmd("0300").confirmed()))
        .await;
    r.expect_rx_complete();
    assert_eq!(net.device().device_class(), DeviceClass::A, "SwitchClassReq must disable Class C");

    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::none()).await;
    r.expect_rx_complete();
    assert_eq!(r.windows(), 2, "no RXC window after the switch to Class A");
}

/// A SwitchClassReq asking for Class C enables Class C on a device that
/// started in Class A.
#[cfg(feature = "class-c")]
#[tokio::test]
async fn eu868_switch_class_req_to_c_starts_class_c() {
    let (radio, timer, device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    let mut net = Net::new(radio, timer, device).await;
    assert_eq!(net.device().device_class(), DeviceClass::A, "a new device starts in Class A");

    let r = net
        .exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::cp_cmd("0302").confirmed()))
        .await;
    r.expect_rx_complete();
    assert_eq!(net.device().device_class(), DeviceClass::C, "SwitchClassReq must enable Class C");
}

/// Class B is not supported and an RFU class byte must change nothing: a
/// device in Class C stays in Class C.
#[cfg(feature = "class-c")]
#[tokio::test]
async fn eu868_switch_class_req_unsupported_keeps_the_current_class() {
    let (radio, timer, mut device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    let r = net
        .exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::cp_cmd("0301").confirmed()))
        .await;
    r.expect_rx_complete();
    assert_eq!(net.device().device_class(), DeviceClass::C, "Class B must keep the current class");

    let r = net
        .exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::cp_cmd("0307").confirmed()))
        .await;
    r.expect_rx_complete();
    assert_eq!(
        net.device().device_class(),
        DeviceClass::C,
        "an RFU class must keep the current class"
    );
}

#[cfg(feature = "class-c")]
#[tokio::test]
async fn eu868_switch_to_class_a_in_rxc_ends_the_listen() {
    let (radio, timer, mut device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;
    net.exchange(&[1, 2, 3], 3, false, ExchangeAction::none()).await.expect_rx_complete();

    // A confirmed SwitchClassReq(A) needs an ACK. The application must
    // regain control without waiting for another Class C downlink.
    let r = net.listen(vec![Pkt::cp_cmd("0300").confirmed()]).await;
    assert_eq!(net.device().device_class(), DeviceClass::A);
    assert_eq!(r.uplinks().len(), 1);
    let mut uplink = r.uplink(0).clone();
    assert!(util::decrypt_uplink(&mut uplink).fhdr().fctrl().ack());
}

/// An unconfirmed SwitchClassReq(A) has no ACK cycle to power the radio
/// down, so the listen must leave it in low power, not in RXC.
#[cfg(feature = "class-c")]
#[tokio::test]
async fn eu868_unconfirmed_switch_to_class_a_in_rxc_powers_the_radio_down() {
    let (radio, timer, mut device) =
        util::session_with_region(crate::region::EU868::new_eu868().into());
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;
    net.exchange(&[1, 2, 3], 3, false, ExchangeAction::none()).await.expect_rx_complete();

    let r = net.listen(vec![Pkt::cp_cmd("0300")]).await;
    assert!(matches!(
        r.response(),
        Ok(crate::async_device::ListenResponse::ClassChanged(DeviceClass::A))
    ));
    assert!(r.uplinks().is_empty(), "an unconfirmed command owes no ACK");
    assert_eq!(r.low_power_calls(), 1, "the radio leaves RXC for low power");
}
