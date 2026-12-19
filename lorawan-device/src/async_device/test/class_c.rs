use super::net::{ExchangeAction, Net, Pkt};
use super::util;

/// An application downlink on FPort 3, as the network sends it in RXC.
fn class_c_downlink() -> Pkt {
    Pkt::app(3, &[1, 2, 3])
}

#[tokio::test]
async fn test_class_c_data_before_rx1() {
    let mut net = util::setup_with_session_class_c().await;
    // A downlink in RXC between the transmission and RX1, then an
    // application downlink in RX1
    let action = ExchangeAction::rx1(Pkt::app(4, &[3, 2, 1])).rxc_after(0, class_c_downlink());
    let r = net.exchange(&[1, 2, 3], 3, true, action).await;
    r.expect_downlink_received();
    // The class C setup consumed FCntUp 0
    assert_eq!(util::uplink_fcnt(r.uplink(0)), 1);
    // Both downlinks reached the application
    let device = net.device();
    let _ = device.take_downlink().unwrap();
    let _ = device.take_downlink().unwrap();
    assert!(device.take_downlink().is_none());
}

#[tokio::test]
async fn test_class_c_data_before_rx2() {
    let mut net = util::setup_with_session_class_c().await;
    // RX1 times out, a downlink in RXC before RX2, then an application
    // downlink in RX2
    let action = ExchangeAction::rx2(Pkt::app(4, &[3, 2, 1])).rxc_after(1, class_c_downlink());
    let r = net.exchange(&[1, 2, 3], 3, true, action).await;
    r.expect_downlink_received();
    assert_eq!(util::uplink_fcnt(r.uplink(0)), 1);
    let device = net.device();
    let _ = device.take_downlink().unwrap();
    let _ = device.take_downlink().unwrap();
    assert!(device.take_downlink().is_none());
}

#[tokio::test]
async fn test_class_c_downlink_during_retransmit_timeout() {
    let mut net = util::setup_with_session_class_c().await;
    // No downlink in RX1 or RX2; class C keeps listening in RXC during the
    // RETRANSMIT_TIMEOUT.
    let action = ExchangeAction::none().rxc_after(2, class_c_downlink());
    let r = net.exchange(&[1, 2, 3], 3, true, action).await;
    // The accepted downlink ends the uplink cycle, as it would in RX1/RX2
    r.expect_downlink_received();
    assert_eq!(r.fcnt_down(), Some(1));
    let downlink = net.device().take_downlink().unwrap();
    assert_eq!(downlink.data, [1, 2, 3]);
    assert_eq!(downlink.fport, 3);
}

#[tokio::test]
async fn test_class_c_downlink_during_confirmed_repetition_wait() {
    let mut net = util::setup_with_session_class_c().await;
    net.device().mac.configuration.nb_trans = 3;
    // No downlink in RX1 or RX2 of the first copy; a downlink in RXC during
    // the RETRANSMIT_TIMEOUT before the second copy ends the retransmission
    // cycle: no second copy is sent.
    let action = ExchangeAction::none().rxc_after(2, class_c_downlink());
    let r = net.exchange(&[1, 2, 3], 3, true, action).await;
    r.expect_downlink_received();
    assert_eq!(r.uplinks().len(), 1);
    let device = net.device();
    let downlink = device.take_downlink().unwrap();
    assert_eq!(downlink.data, [1, 2, 3]);
    assert_eq!(device.get_session().unwrap().fcnt_up, 2);
}

#[tokio::test]
async fn test_class_c_async_down() {
    let mut net = util::setup_with_session_class_c().await;
    let r = net.listen(vec![class_c_downlink()]).await;
    r.expect_downlink_received();
    let _ = net.device().take_downlink().unwrap();
}

/// `listen()` requires the runtime class C flag: the radio is only set up
/// for RXC in class C mode.
#[tokio::test]
async fn test_listen_without_class_c_flag_errors() {
    let (radio, timer, device) = util::setup_with_session();
    let mut net = Net::new(radio, timer, device).await;
    let r = net.listen(vec![class_c_downlink().confirmed()]).await;
    assert!(r.response().is_err(), "listen() requires class C mode (radio in RXC)");
}

/// A confirmed downlink received in RXC must be acknowledged immediately,
/// without waiting for the next periodic uplink
/// (TP_C_EU868_ED_MAC_104_BV_000: "downlinks on RXC just before RX1/RX2").
#[tokio::test]
async fn test_class_c_confirmed_downlink_in_rxc_is_acknowledged() {
    let mut net = util::setup_with_session_class_c().await;
    let action = ExchangeAction::none().rxc_after(0, class_c_downlink().confirmed());
    let r = net.exchange(&[1, 2, 3], 3, false, action).await;

    r.expect_rx_complete();
    assert_eq!(r.uplinks().len(), 2, "confirmed downlink must be acknowledged");

    let mut ack = r.uplink(1).clone();
    let dl = util::decrypt_uplink(&mut ack);
    assert!(dl.fhdr().fctrl().ack(), "ACK bit must be set");
    assert_eq!(dl.f_port(), None, "ACK-only uplink has no FPort");
}

/// A downlink accepted in the RXC gap must still advance FCntUp exactly once
/// before the next application uplink
/// (TP_C_EU868_ED_MAC_104_BV_000: "downlinks on RXC just before RX1/RX2").
#[tokio::test]
async fn test_class_c_rxc_uplink_advances_fcnt() {
    let mut net = util::setup_with_session_class_c().await;
    let action = ExchangeAction::none().rxc_after(0, class_c_downlink());
    let r = net.exchange(&[1, 2, 3], 3, false, action).await;

    r.expect_rx_complete();
    let first_fcnt = util::uplink_fcnt(r.uplink(0));

    let r = net.exchange(&[4, 5, 6], 3, false, ExchangeAction::none()).await;
    r.expect_rx_complete();
    assert_eq!(util::uplink_fcnt(r.uplink(0)), first_fcnt + 1, "next uplink must advance FCntUp");
}

/// An ACK is an uplink, so the device must open RX1/RX2 after sending it.
/// A reply sent in RX1 would otherwise be lost.
#[tokio::test]
async fn test_class_c_ack_opens_rx_windows() {
    let mut net = util::setup_with_session_class_c().await;
    let r = net.listen(vec![class_c_downlink().confirmed()]).await;

    r.expect_downlink_received();
    assert_eq!(r.uplinks().len(), 1, "confirmed downlink must be acknowledged");
    assert!(r.windows() > 0, "ACK must open RX1/RX2");
}

/// A confirmed downlink received in RXC after the session's FCntUp is
/// exhausted must expire the session without transmitting an ACK that
/// reuses 0xFFFF_FFFF.
#[tokio::test]
async fn test_class_c_confirmed_downlink_when_session_expired_does_not_transmit_ack() {
    let mut net = util::setup_with_session_class_c().await;
    net.device().mac.get_session_mut().unwrap().fcnt_up = 0xFFFF_FFFF;

    let r = net.listen(vec![class_c_downlink().confirmed()]).await;
    assert!(matches!(r.response(), Ok(crate::async_device::ListenResponse::SessionExpired)));
    assert!(r.uplinks().is_empty(), "must not transmit an ACK after SessionExpired");
}

/// A Class C downlink shall not carry MAC commands: a frame received in
/// RXC with one is silently discarded and never answered.
#[tokio::test]
async fn test_class_c_mac_command_in_rxc_is_discarded() {
    let mut net = util::setup_with_session_class_c().await;
    // DevStatusReq in the RXC gap before RX1.
    let action = ExchangeAction::none().rxc_after(0, Pkt::mac("06"));
    let r = net.exchange(&[1, 2, 3], 3, false, action).await;
    r.expect_rx_complete();

    let device = net.device();
    let session = device.mac.get_session().unwrap();
    assert!(
        session.uplink.mac_commands().is_empty(),
        "a Class C downlink carrying a MAC command must be silently discarded",
    );
}

/// An immediate ack due while the duty-cycle silence is outstanding is
/// sent right away, once the device has waited out the silence.
#[tokio::test]
async fn test_class_c_immediate_ack_waits_out_the_silence() {
    let mut net = util::setup_with_session_class_c().await;

    // The network sets 1/16 duty cycle (silence = 15 * ToA).
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::mac("0404"))).await;
    r.expect_downlink_received();

    // The next uplink transmits under the limit and incurs the silence. The
    // confirmed downlink in its RXC gap is reported, and the immediate ack
    // is sent right away once the silence has passed.
    let action = ExchangeAction::none().rxc_after(0, class_c_downlink().confirmed());
    let r = net.exchange(&[1, 2, 3], 3, false, action).await;
    r.expect_rx_complete();
    assert_eq!(r.uplinks().len(), 2, "the immediate ack is sent right away");
    let mut uplink = r.uplink(1).clone();
    let dl = util::decrypt_uplink(&mut uplink);
    assert!(dl.fhdr().fctrl().ack(), "the ack is sent right away");
}

/// The same, on a timer with no clock: the silence is still waited out.
#[cfg(feature = "class-c")]
#[tokio::test]
async fn test_class_c_immediate_ack_waits_out_the_silence_without_a_clock() {
    let mut net = util::setup_with_session_class_c_without_clock().await;

    // The network sets 1/16 duty cycle (silence = 15 * ToA).
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::mac("0404"))).await;
    r.expect_downlink_received();

    let action = ExchangeAction::none().rxc_after(0, class_c_downlink().confirmed());
    let r = net.exchange(&[1, 2, 3], 3, false, action).await;
    r.expect_rx_complete();
    assert_eq!(r.uplinks().len(), 2, "the immediate ack is sent right away");
    let mut uplink = r.uplink(1).clone();
    let dl = util::decrypt_uplink(&mut uplink);
    assert!(dl.fhdr().fctrl().ack(), "the ack is sent right away");
}

/// The frame type of an uplink, read from its plaintext MHDR.
fn uplink_is_confirmed(uplink: &crate::test_util::Uplink) -> bool {
    let Ok(lorawan::parser::PhyPayload::Data(data)) = lorawan::parser::parse(uplink.data()) else {
        panic!("expected a data frame");
    };
    data.is_confirmed()
}

/// The network waits for the first data uplink.
/// An application may go straight from join() to listening in RXC.
#[tokio::test]
async fn class_c_join_sends_a_confirmed_uplink_without_application_data() {
    let (radio, timer, mut device) = util::setup();
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    let r = net.join(ExchangeAction::rx1(Pkt::join_accept())).await;
    r.expect_joined();
    util::assert_join_request(r.uplink(0));
    let first_data = r
        .uplinks()
        .get(1)
        .expect("Class C join returned without sending a data uplink after Join-Accept");
    assert!(uplink_is_confirmed(first_data), "the first data uplink must be confirmed");
}

/// After joining with Class C enabled, the device's uplinks are confirmed
/// even though the application asks for unconfirmed, and stay confirmed
/// until the network sends its first downlink.
#[tokio::test]
async fn class_c_join_completion_confirms_uplinks_until_the_first_downlink() {
    let (radio, timer, mut device) = util::setup();
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    let r = net.join(ExchangeAction::rx1(Pkt::join_accept())).await;
    r.expect_joined();

    // The application asks for unconfirmed, but the join completion
    // overrides it. No downlink arrives, so the confirmed uplink is not
    // acknowledged and the completion stays pending.
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::none()).await;
    r.expect_no_ack();
    assert!(uplink_is_confirmed(r.uplink(0)), "the first uplink after the join must be confirmed");

    // The network's ACK is its first downlink, and it ends the completion.
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::empty().ack())).await;
    r.expect_downlink_received();
    assert!(
        uplink_is_confirmed(r.uplink(0)),
        "the completion stays confirmed until the downlink arrives"
    );

    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::none()).await;
    r.expect_rx_complete();
    assert!(
        !uplink_is_confirmed(r.uplink(0)),
        "uplinks follow the application again after the first downlink"
    );
}

/// A device that did not enable Class C follows the application's
/// confirmation flag from its first uplink on.
#[tokio::test]
async fn class_a_join_leaves_uplinks_unconfirmed() {
    let (radio, timer, device) = util::setup();
    let mut net = Net::new(radio, timer, device).await;

    let r = net.join(ExchangeAction::rx1(Pkt::join_accept())).await;
    r.expect_joined();

    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::none()).await;
    r.expect_rx_complete();
    assert!(
        !uplink_is_confirmed(r.uplink(0)),
        "a Class A device sends what the application asks for"
    );
}

/// Joining again re-arms the join completion, even without a downlink in
/// between. A repeating JoinNonce is rejected, so the second join advances it.
#[tokio::test]
async fn class_c_rejoin_rearms_the_join_completion() {
    let (radio, timer, mut device) = util::setup();
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    let r = net.join(ExchangeAction::rx1(Pkt::join_accept())).await;
    r.expect_joined();
    let r = net.join(ExchangeAction::rx1(Pkt::join_accept().join_nonce(2))).await;
    r.expect_joined();

    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::none()).await;
    r.expect_no_ack();
    assert!(uplink_is_confirmed(r.uplink(0)), "the rejoin completes with confirmed uplinks again");
}
