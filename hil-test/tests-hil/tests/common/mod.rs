//! Shared machinery for the paired-scenario suites: the network-side fixture
//! wrapper (`Net`) and the scenario drivers. Each bench DUT gets its own thin
//! suite binary (scenarios.rs = NUCLEO-WL55JC, scenarios_l072.rs =
//! B-L072Z-LRWAN1, scenarios_e5.rs = Wio-E5 mini) registering the same
//! drivers against its firmware crate.

use banc_host::{DeviceSuite, DeviceTest, Failed, TestCx};
use lora_hil_harness::Harness;
use lora_hil_harness::checks::{self, Events};
use lora_hil_harness::network::{DispatchId, HarnessEvent, JoinPolicy, NetworkConfig, RxWindow};
use lora_hil_harness::region::Region;
use lora_hil_harness::scenarios::{ChannelPlan, dl_settings};
use std::net::SocketAddr;
use std::time::Duration;

/// The board's chip, probe and server come from its named rig target.
/// CI builds the same locked firmware before acquiring the rig.
pub fn device_suite(env_var: &str, default_crate_dir: String, target: &str) -> DeviceSuite {
    let fw_crate = std::env::var(env_var).unwrap_or(default_crate_dir);
    let mut suite = DeviceSuite::new(fw_crate, "join").target(target);
    if std::env::var_os("HIL_IMAGES").is_some() {
        suite.program = concat!(env!("CARGO_MANIFEST_DIR"), "/../ci/flash.sh").into();
    }
    suite.cargo_args.extend(["--release", "--locked"].map(Into::into));
    if std::env::var("HIL_FW_OFFLINE").map(|v| v != "0").unwrap_or(true) {
        suite.cargo_args.push("--offline".into());
    }
    suite
}

/// Events from the fixture. Banc owns the background tasks for this trial,
/// including retries while the device is waiting for a downlink.
pub struct Net {
    pub events: Events,
}

impl Net {
    pub async fn bind(cx: &TestCx, config: NetworkConfig) -> Result<Net, Failed> {
        let gateway = cx.rig.config.instrument("gateway");
        let addr: SocketAddr = gateway
            .and_then(|gw| gw.address.as_deref())
            .unwrap_or("0.0.0.0:1730")
            .parse()
            .map_err(|e| Failed::from(format!("invalid gateway address: {e}")))?;
        let (mut harness, mut raw_events) = Harness::bind(addr, config, crate::DEVEUI)
            .await
            .map_err(|e| Failed::from(format!("binding gateway on {addr}: {e}")))?;
        if gateway.is_some_and(|gw| gw.kind == "udp-relay") {
            banc_relay::Relay::attach(cx, addr)
                .await
                .map_err(|e| Failed::from(format!("infrastructure: gateway relay: {e:#}")))?;
        }
        cx.spawn_fixture("Semtech UDP", async move {
            harness.run().await;
            Ok(())
        });

        // Tee every fixture event into evidence so a failing scenario dumps
        // the full network-side narrative.
        let (tx, events) = tokio::sync::mpsc::unbounded_channel();
        let evidence = cx.evidence.clone();
        tokio::spawn(async move {
            while let Some(ev) = raw_events.recv().await {
                evidence.record("net", format!("{ev:?}"));
                let _ = tx.send(ev);
            }
        });

        let mut net = Net { events };

        // Downlink-readiness gate: after a rebind the gateway can deliver
        // uplinks (PUSH_DATA) before it has registered its downlink socket
        // (PULL_DATA keepalive, ~10 s period). A JoinAccept dispatched in
        // that window dies with AckRecv and burns a device join attempt:
        // seen live 2026-08-03 (paired_join_dlsettings_rx2: JoinAcceptScheduled
        // at 6.8 s failed, GatewayConnected only at 7.5 s). Wait for the
        // registration before letting the scenario proceed.
        net.expect("gateway PULL_DATA registration", Duration::from_secs(30), |e| {
            matches!(e, HarnessEvent::GatewayConnected { .. })
        })
        .await?;

        Ok(net)
    }

    /// Wait for an event matching `pred`, failing the scenario on deadline.
    /// Non-matching events are skipped (busy RF neighborhood); all of them
    /// are already in evidence via the tee.
    pub async fn expect(
        &mut self,
        what: &str,
        deadline: Duration,
        pred: impl FnMut(&HarnessEvent) -> bool,
    ) -> Result<HarnessEvent, Failed> {
        checks::expect(&mut self.events, what, deadline, pred).await.map_err(Failed::from)
    }

    /// The device flashes, boots, sends a JoinRequest and is sent an accept.
    /// Generous first deadline: the ELF transfer and flash alone take ~20 s.
    async fn expect_join_answered(&mut self) -> Result<(), Failed> {
        self.expect("JoinRequest", Duration::from_secs(120), |e| {
            matches!(e, HarnessEvent::JoinRequestReceived { .. })
        })
        .await?;
        let scheduled = self
            .expect("JoinAccept dispatch", Duration::from_secs(10), |e| {
                matches!(e, HarnessEvent::JoinAcceptScheduled { .. })
            })
            .await?;
        let HarnessEvent::JoinAcceptScheduled { id, .. } = scheduled else { unreachable!() };
        self.expect_tx_ack(id).await
    }

    pub async fn expect_tx_ack(&mut self, id: DispatchId) -> Result<(), Failed> {
        checks::tx_ack(&mut self.events, id).await.map_err(Failed::from)
    }
}

/// How long a device may take to get a joined session's uplink through,
/// join retries and their backoff included.
const JOINED_UPLINK: Duration = Duration::from_secs(180);

pub async fn join_ok(cx: &TestCx, device: &mut DeviceTest, region: Region) -> Result<(), Failed> {
    let mut net = Net::bind(cx, NetworkConfig::new(region)).await?;
    device.start();
    net.expect_join_answered().await?;

    checks::first_heartbeat(&mut net.events, JOINED_UPLINK).await.map_err(Failed::from)
}

/// The device reports any unexpected join immediately. For tampering, the
/// network must also show that the gateway accepted the invalid response.
pub async fn join_never(
    cx: &TestCx,
    device: &mut DeviceTest,
    region: Region,
    policy: JoinPolicy,
) -> Result<(), Failed> {
    let expect_accepts = matches!(policy, JoinPolicy::TamperMic);
    let config = NetworkConfig { policy, ..NetworkConfig::new(region) };
    let mut net = Net::bind(cx, config).await?;
    device.start();

    if expect_accepts {
        net.expect_join_answered().await?;
    } else {
        net.expect("JoinRequest", Duration::from_secs(120), |e| {
            matches!(e, HarnessEvent::JoinRequestReceived { .. })
        })
        .await?;
    }

    // Keep the fixture alive through every attempt.
    device.verdict().await?;

    // A decrypted heartbeat anywhere means the DUT accepted a join it must
    // not have.
    while let Ok(ev) = net.events.try_recv() {
        if matches!(ev, HarnessEvent::HeartbeatDecrypted { .. }) {
            return Err(
                format!("heartbeat decrypted during a negative join scenario: {ev:?}").into()
            );
        }
        if !expect_accepts && matches!(ev, HarnessEvent::JoinAcceptScheduled { .. }) {
            return Err("harness sent a JoinAccept under JoinPolicy::Ignore".into());
        }
    }
    Ok(())
}

/// DLSettings driver: the JoinAccept carries nonstandard RX parameters and
/// the harness answers heartbeats with a downlink timed/datarated per those
/// parameters. The device-side verdict is receiving that downlink; a device
/// that did not adopt them listens in the wrong window.
pub async fn join_dlsettings(
    cx: &TestCx,
    device: &mut DeviceTest,
    region: Region,
    window: RxWindow,
) -> Result<(), Failed> {
    let mut net = Net::bind(cx, dl_settings(region, window)).await?;
    device.start();
    net.expect_join_answered().await?;

    let scheduled = net
        .expect("data downlink scheduled", JOINED_UPLINK, |e| {
            matches!(e, HarnessEvent::DataDownlinkScheduled { .. })
        })
        .await?;
    let HarnessEvent::DataDownlinkScheduled { id, .. } = scheduled else { unreachable!() };
    net.expect_tx_ack(id).await?;
    // The gateway can accept a frame that the DUT misses. Serve retries too.
    device.verdict().await
}

/// EU868 channel plan driver: the network changes the device's channels and
/// watches where its uplinks go.
#[allow(dead_code, reason = "each suite binary compiles this module; only EU868 ones use it")]
pub async fn channel_plan(
    cx: &TestCx,
    device: &mut DeviceTest,
    plan: ChannelPlan,
) -> Result<(), Failed> {
    let mut net = Net::bind(cx, plan.network()).await?;
    device.start();
    net.expect_join_answered().await?;
    if let Some(id) = plan.verdict(&mut net.events, JOINED_UPLINK).await.map_err(Failed::from)? {
        net.expect_tx_ack(id).await?;
        device.verdict().await?;
    }
    Ok(())
}
