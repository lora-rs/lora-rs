//! Network verdicts over the gateway event stream.

use crate::network::{DispatchId, HarnessEvent};
use banc_host::expect::expect_matching;
use lora_hil_device_steps::{HEARTBEAT, HEARTBEAT_FPORT};
use semtech_udp::DataRate;
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

pub type Events = UnboundedReceiver<HarnessEvent>;

/// Wait for an event matching `pred`, skipping the others.
pub async fn expect(
    events: &mut Events,
    what: &str,
    deadline: Duration,
    pred: impl FnMut(&HarnessEvent) -> bool,
) -> Result<HarnessEvent, String> {
    expect_matching(events, deadline, pred).await.map_err(|e| format!("waiting for {what}: {e}"))
}

/// Only the gateway response for this exact scheduled frame can satisfy the check.
pub async fn tx_ack(events: &mut Events, expected: DispatchId) -> Result<(), String> {
    let outcome = expect(
        events,
        &format!("gateway TX_ACK for {expected:?}"),
        Duration::from_secs(10),
        |e| matches!(e, HarnessEvent::DispatchResult { id, .. } if *id == expected),
    )
    .await?;
    let HarnessEvent::DispatchResult { result, .. } = outcome else { unreachable!() };
    result.map_err(|e| format!("gateway dispatch {expected:?} failed: {e}"))
}

/// Check the first decrypted frame of the new session.
pub async fn first_heartbeat(events: &mut Events, deadline: Duration) -> Result<(), String> {
    let hb = expect(events, "decrypted heartbeat", deadline, |e| {
        matches!(e, HarnessEvent::HeartbeatDecrypted { .. })
    })
    .await?;
    let HarnessEvent::HeartbeatDecrypted { fcnt, fport, payload, .. } = hb else { unreachable!() };
    if fcnt != 0 {
        return Err(format!("expected first frame of a fresh session, got FCnt {fcnt}"));
    }
    if fport != HEARTBEAT_FPORT {
        return Err(format!("expected heartbeat on fport {HEARTBEAT_FPORT}, got {fport}"));
    }
    if payload != HEARTBEAT {
        return Err(format!("unexpected heartbeat payload: {payload:02X?}"));
    }
    Ok(())
}

/// Wait for the device's answer to the scripted MAC command and require it
/// to accept every part of it.
pub async fn mac_accepted(
    events: &mut Events,
    answer: &[u8],
    deadline: Duration,
) -> Result<(), String> {
    let ev = expect(events, "MAC command answer", deadline, |e| {
        matches!(e, HarnessEvent::MacAnswer { .. })
    })
    .await?;
    let HarnessEvent::MacAnswer { f_opts } = ev else { unreachable!() };
    if f_opts != answer {
        return Err(format!("MAC answer {f_opts:02X?}, expected {answer:02X?}"));
    }
    Ok(())
}

/// Wait until uplinks have been heard on every one of `channels`.
pub async fn uplinks_cover(
    events: &mut Events,
    channels: &[u32],
    deadline: Duration,
) -> Result<(), String> {
    let mut missing: BTreeSet<u32> = channels.iter().copied().collect();
    let all_heard = expect(events, "uplinks on every channel", deadline, |e| {
        if let HarnessEvent::HeartbeatDecrypted { freq_hz, .. } = e {
            missing.remove(freq_hz);
        }
        missing.is_empty()
    })
    .await;
    all_heard.map(|_| ()).map_err(|e| format!("{e} (never heard: {missing:?})"))
}

/// Require the next `count` uplinks to all be on `freq_hz` at `datarate`.
pub async fn uplinks_confined(
    events: &mut Events,
    freq_hz: u32,
    datarate: DataRate,
    count: usize,
    deadline: Duration,
) -> Result<(), String> {
    for _ in 0..count {
        let ev = expect(events, "uplink on the assigned channel", deadline, |e| {
            matches!(e, HarnessEvent::HeartbeatDecrypted { .. })
        })
        .await?;
        let HarnessEvent::HeartbeatDecrypted { freq_hz: f, datarate: d, fcnt, .. } = ev else {
            unreachable!()
        };
        if (f, d) != (freq_hz, datarate) {
            return Err(format!(
                "uplink FCnt {fcnt} on {f} Hz {d:?}, expected {freq_hz} Hz {datarate:?}"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn first_frame_checks_counter_port_and_payload() {
        for (fcnt, fport, payload) in [
            (1, HEARTBEAT_FPORT, HEARTBEAT.to_vec()),
            (0, 2, HEARTBEAT.to_vec()),
            (0, HEARTBEAT_FPORT, vec![0]),
        ] {
            let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
            tx.send(HarnessEvent::HeartbeatDecrypted {
                fcnt,
                fport,
                payload,
                freq_hz: 868_100_000,
                datarate: "SF7BW125".parse().unwrap(),
            })
            .unwrap();
            assert!(first_heartbeat(&mut events, Duration::from_secs(1)).await.is_err());
        }
    }

    #[tokio::test]
    async fn reordered_gateway_results_cannot_mask_a_failure() {
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        for (id, result) in [(2, Ok(())), (1, Err("TOO_LATE".into())), (3, Ok(()))] {
            tx.send(HarnessEvent::DispatchResult { id: DispatchId(id), result }).unwrap();
        }
        assert!(tx_ack(&mut events, DispatchId(1)).await.unwrap_err().contains("TOO_LATE"));
        tx_ack(&mut events, DispatchId(3)).await.unwrap();
    }
}
