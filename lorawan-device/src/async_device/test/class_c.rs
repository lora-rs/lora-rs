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

/// The same, but the silence outlasts the class C deadline. L2 1.0.4 caps
/// the answer at `CLASS_C_RESP_TIMEOUT`, and says the device SHALL act as
/// if the ACK had been sent when a duty-cycle limitation stops it going out
/// in time, rather than answer late.
///
/// This is TP_C_EU868_ED_MAC_104_BV_000, which sets the duty cycle to 7 and
/// then sends a confirmed frame in RXC: "The ACK must never be sent."
///
/// A listen rather than an exchange, because the device is idle in RXC with
/// the debt already owed rather than mid-uplink.
#[cfg(feature = "certification")]
#[tokio::test]
async fn test_class_c_rxc_answer_is_dropped_when_the_deadline_would_pass() {
    let mut net = util::setup_with_session_class_c().await;

    // Step 34: the network sets 1/128 duty cycle.
    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::mac("0407"))).await;
    r.expect_downlink_received();

    // Step 35: an EchoIncPayloadReq. Its answer is a regular uplink, which
    // incurs the silence the network just asked for.
    let r = net.exchange(&[], 2, false, ExchangeAction::rx1(Pkt::cp_cmd("08010203"))).await;
    r.expect_rx_complete();

    // Step 36: a confirmed frame in RXC, while that silence is still owed.
    let r = net.listen(vec![class_c_downlink().confirmed()]).await;
    r.expect_downlink_received();

    let answered =
        r.uplinks().iter().any(|u| util::decrypt_uplink(&mut u.clone()).fhdr().fctrl().ack());
    assert!(
        !answered,
        "an answer past the class C deadline must be dropped, not sent late; \
         silence owed {}, uplinks sent {}",
        net.device().duty_cycle_silence_due_ms().await,
        r.uplinks().len()
    );
}

#[tokio::test]
async fn dropping_a_class_c_ack_preserves_clockless_duty_cycle_silence() {
    let mut net = util::setup_with_session_class_c_without_clock().await;
    net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::mac("040a")))
        .await
        .expect_downlink_received();
    net.exchange(&[1, 2, 3], 3, false, ExchangeAction::none()).await.expect_rx_complete();

    // Dropping the ACK does not pay the silence owed by the preceding uplink.
    let owed = net.device().duty_cycle_silence_due_ms().await;
    assert!(owed > 8_000);
    let r = net.listen(vec![class_c_downlink().confirmed()]).await;
    r.expect_downlink_received();
    assert!(r.uplinks().is_empty());
    assert_eq!(net.device().duty_cycle_silence_due_ms().await, owed);
}

#[tokio::test]
async fn clockless_class_c_ack_repetitions_respect_the_deadline() {
    let mut net = util::setup_with_session_class_c_without_clock().await;
    net.exchange(&[1, 2, 3], 3, false, ExchangeAction::rx1(Pkt::mac("0404")))
        .await
        .expect_downlink_received();
    net.exchange(&[1, 2, 3], 3, false, ExchangeAction::none()).await.expect_rx_complete();

    // With ADR off, all copies share the same eight seconds. Even ignoring
    // airtime and RX windows, the silence before a second copy is too long.
    net.device().set_adr(false);
    net.device().mac.configuration.nb_trans = 3;
    let before = util::armed_delays(net.timer()).await.len();
    let r = net.listen(vec![class_c_downlink().confirmed()]).await;
    r.expect_downlink_received();
    let delays = util::armed_delays(net.timer()).await;
    assert_eq!(r.uplinks().len(), 1, "silence waits in ms: {:?}", &delays[before..]);
    assert!(util::decrypt_uplink(&mut r.uplink(0).clone()).fhdr().fctrl().ack());

    // The first ACK went on air. Skipping the retry leaves its silence
    // outstanding: MaxDutyCycle 4 requires 15 times the ACK airtime.
    let ack = r.uplink(0);
    let toa_ms =
        crate::mac::frame_airtime_ms(&ack.tx_config().rf.modulation, ack.data().len() as u8);
    assert_eq!(
        net.device().duty_cycle_silence_due_ms().await,
        toa_ms * 15,
        "stopping retries must preserve the silence owed by the first ACK"
    );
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

    // Window 1 answers the join. Window 2 ACKs the completion uplink.
    let r =
        net.join(ExchangeAction::rx1(Pkt::join_accept()).in_window(2, Pkt::empty().ack())).await;
    r.expect_joined();
    util::assert_join_request(r.uplink(0));
    let first_data = r
        .uplinks()
        .get(1)
        .expect("Class C join returned without sending a data uplink after Join-Accept");
    assert!(uplink_is_confirmed(first_data), "the first data uplink must be confirmed");
    assert_eq!(
        r.uplinks().len(),
        2,
        "the completion stops at the network's first downlink, got {:?}",
        r.uplinks().len()
    );
}

/// After joining with Class C enabled, the device's uplinks are confirmed
/// even though the application asks for unconfirmed, and stay confirmed
/// until the network sends its first downlink.
#[tokio::test]
async fn class_c_join_completion_confirms_uplinks_until_the_first_downlink() {
    let (radio, timer, mut device) = util::setup();
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    // The network never answers the completion uplinks:
    // the join reports the timeout and the completion stays pending.
    let r = net.join(ExchangeAction::rx1(Pkt::join_accept())).await;
    r.expect_join_timeout();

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

    // The network answers neither join, so both report the timeout. The completion
    // stays pending through the rejoin.
    let r = net.join(ExchangeAction::rx1(Pkt::join_accept())).await;
    r.expect_join_timeout();
    let r = net.join(ExchangeAction::rx1(Pkt::join_accept().join_nonce(2))).await;
    r.expect_join_timeout();

    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::none()).await;
    r.expect_no_ack();
    assert!(uplink_is_confirmed(r.uplink(0)), "the rejoin completes with confirmed uplinks again");
}

/// The network answers the join but never the completion:
/// the repetitions run to the bound and the join reports the timeout.
#[tokio::test]
async fn class_c_join_completion_repeats_until_the_bound() {
    let (radio, timer, mut device) = util::setup();
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    let r = net.join(ExchangeAction::rx1(Pkt::join_accept())).await;
    r.expect_join_timeout();

    let uplinks = r.uplinks();
    // The join request plus the completion repetitions.
    assert_eq!(uplinks.len(), 65, "the repetitions run to the bound");
    for (i, uplink) in uplinks[1..].iter().enumerate() {
        assert!(uplink_is_confirmed(uplink), "repetition {i} must be confirmed");
        let Ok(lorawan::parser::PhyPayload::Data(data)) = lorawan::parser::parse(uplink.data())
        else {
            panic!("expected a data frame");
        };
        assert_eq!(data.fhdr().fcnt(), 0, "repetition {i} must keep the FCntUp");
    }
    // The repetitions hop channels.
    let first = uplinks[1].tx_config().rf.frequency;
    assert!(
        uplinks[2..].iter().any(|u| u.tx_config().rf.frequency != first),
        "the repetitions must hop channels"
    );
}

/// The network's first downlink may arrive in RXC during a repetition wait
/// instead of RX1 or RX2. It ends the completion like any downlink.
#[tokio::test]
async fn class_c_join_completion_ends_on_an_rxc_downlink() {
    let (radio, timer, mut device) = util::setup();
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    // Window 1 answers the join request. The completion uplink gets no
    // answer in its windows, but the network's downlink in RXC during the
    // repetition wait (after window 3, the completion's RX2) ends it.
    let action = ExchangeAction::rx1(Pkt::join_accept()).rxc_after(3, class_c_downlink());
    let r = net.join(action).await;
    r.expect_joined();
    assert_eq!(r.uplinks().len(), 2, "the completion stops at the first downlink");
    let downlink = net.device().take_downlink().unwrap();
    assert_eq!(downlink.data, [1, 2, 3]);
    assert_eq!(downlink.fport, 3);
}

/// On EU868 the completion uplinks share the 1 % band with the join
/// channels. When the network never answers them, join() reports the
/// timeout and the application is told to join again, so the completion
/// must leave the band open for that join.
#[tokio::test]
async fn eu868_class_c_join_completion_leaves_the_band_open_for_a_rejoin() {
    let (radio, timer, mut device) =
        util::setup_with_region(crate::region::EU868::new_eu868().into());
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    let r = net.join(ExchangeAction::rx1(Pkt::join_accept())).await;
    r.expect_join_timeout();

    let r = net.join(ExchangeAction::none()).await;
    if let Ok(crate::async_device::JoinResponse::DutyCycleBackoff(remaining_ms)) = r.response() {
        panic!("the join after a completion timeout was refused for {remaining_ms} ms");
    }
    r.expect_no_join_accept();
}

/// A full band can make the first completion uplink wait for a long
/// duty-cycle backoff. join_with_completion_timeout returns that backoff
/// at once when the limit is below it, instead of blocking the join.
#[tokio::test]
async fn eu868_completion_timeout_limits_the_completion_backoff() {
    let (radio, timer, mut device) =
        util::setup_with_region(crate::region::EU868::new_eu868().into());
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    // The network answers the join but never the completion: the repetitions
    // run to the bound and fill the 1 % band.
    let r = net.join(ExchangeAction::rx1(Pkt::join_accept())).await;
    r.expect_join_timeout();

    // The band is full, so the next completion uplink is refused with a
    // long backoff.
    let limit_secs = 1;
    let r = net
        .join_with_completion_timeout(
            ExchangeAction::rx1(Pkt::join_accept().join_nonce(2)),
            limit_secs,
        )
        .await;
    match r.response() {
        Ok(crate::async_device::JoinResponse::CompletionDeferred(remaining_ms)) => {
            assert!(
                u64::from(*remaining_ms) > u64::from(limit_secs) * 1000,
                "the limit returns only a backoff shorter than the limit: {remaining_ms} ms"
            );
        }
        other => panic!("expected CompletionDeferred, got {other:?}"),
    }
}

/// A zero timeout lifts the limit: the join waits the completion backoff out
/// like join() does, and the silent network still ends it on the timeout.
#[tokio::test]
async fn eu868_completion_timeout_zero_waits_the_completion_backoff_out() {
    let (radio, timer, mut device) =
        util::setup_with_region(crate::region::EU868::new_eu868().into());
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    let r = net.join(ExchangeAction::rx1(Pkt::join_accept())).await;
    r.expect_join_timeout();

    // The join waits out the full backoff and the completion runs again.
    // The network answers neither, so the repetition bound ends it.
    let r = net
        .join_with_completion_timeout(ExchangeAction::rx1(Pkt::join_accept().join_nonce(2)), 0)
        .await;
    r.expect_join_timeout();
}

/// After join() reports the completion timeout the session stays usable.
/// The application's next uplink is still confirmed, but it is one frame
/// with the application's repetition count, not another run to the
/// join-completion bound.
#[tokio::test]
async fn class_c_send_after_a_join_timeout_does_not_repeat_to_the_completion_bound() {
    let (radio, timer, mut device) = util::setup();
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    let r = net.join(ExchangeAction::rx1(Pkt::join_accept())).await;
    r.expect_join_timeout();

    let r = net.exchange(&[1, 2, 3], 3, false, ExchangeAction::none()).await;
    r.expect_no_ack();
    assert!(uplink_is_confirmed(r.uplink(0)), "the completion keeps the uplink confirmed");
    let count = r.uplinks().len();
    assert_eq!(count, 1, "one application uplink went on air {count} times");
}

#[tokio::test]
async fn class_c_join_completion_propagates_radio_errors() {
    let (radio, timer, mut device) = util::setup();
    device.enable_class_c();
    let mut net = Net::new(radio, timer, device).await;

    // Accept the join, then fail RX1 of the first completion uplink.
    let r = net.join(ExchangeAction::rx1(Pkt::join_accept()).phy_error(2, "SPI error")).await;
    assert!(
        matches!(r.response(), Err(crate::async_device::Error::Radio("SPI error"))),
        "{:?}",
        r.response()
    );

    // The failed completion must release its repetition bound.
    let r = net.exchange(&[1], 3, false, ExchangeAction::none()).await;
    assert_eq!(r.uplinks().len(), 1);
}
