//! US915 WL55 persistence. Each scenario owns both boots under one rig lock.
#[allow(dead_code)]
mod common;

use banc_host::{DeviceSuite, DeviceTest, Failed, TestCx};
use common::Net;
use lora_hil_device_steps::STM32WL_DEVEUI as DEVEUI;
use lora_hil_harness::network::{HarnessEvent, JoinNonces, NetworkConfig};
use lora_hil_harness::region::Region;
use std::time::Duration;

fn device_suite() -> DeviceSuite {
    let mut suite = common::device_suite(
        "HIL_FW_CRATE",
        concat!(env!("CARGO_MANIFEST_DIR"), "/../tests-hil-fw").into(),
        "wl55",
    );
    suite.test_target = "nvm".into();
    suite
}

banc_host::paired_suite! {
    device_suite: device_suite(),
    scenario flash_round_trip, device_test: "tests::flash_round_trip", |_cx, device| {
        device.start();
    }
    scenario dev_nonce_across_reset, device_test: "tests::rejoin", |cx, device| {
        let (mut net, before) = seed(&cx, JoinNonces::CountFrom(FIRST)).await?;
        let after = exchange(&mut net, &mut device, FIRST + 1).await?;
        if before.checked_add(1) != Some(after) {
            return Err(format!("DevNonce did not advance by one across reset: {before} -> {after}").into());
        }
    }
    scenario reject_replay_across_reset, device_test: "tests::reject_replay", |cx, device| {
        let (mut net, _) = seed(&cx, JoinNonces::Repeat(FIRST)).await?;
        exchange(&mut net, &mut device, FIRST).await?;
    }
}

const FIRST: u32 = 42;

async fn seed(cx: &TestCx, join_nonces: JoinNonces) -> Result<(Net, u16), Failed> {
    let config = NetworkConfig { join_nonces, ..NetworkConfig::new(Region::Us915) };
    let mut net = Net::bind(cx, config).await?;
    let mut seed = device_suite().test("tests::seed");
    seed.bind_rig(&cx.rig)?;
    let before = exchange(&mut net, &mut seed, FIRST).await?;
    Ok((net, before))
}

// Each successful boot sends exactly one request. For rejection, require
// at least one acknowledged replay and the DUT's verdict on all attempts.
async fn exchange(net: &mut Net, device: &mut DeviceTest, expected: u32) -> Result<u16, Failed> {
    device.start();
    device.verdict().await?;
    let wait = Duration::from_secs(10);
    let request = net
        .expect("JoinRequest", wait, |e| matches!(e, HarnessEvent::JoinRequestReceived { .. }))
        .await?;
    let HarnessEvent::JoinRequestReceived { dev_nonce, .. } = request else { unreachable!() };
    let scheduled = net.expect(
        "JoinAccept",
        wait,
        |e| matches!(e, HarnessEvent::JoinAcceptScheduled { join_nonce, .. } if *join_nonce == expected),
    )
    .await?;
    let HarnessEvent::JoinAcceptScheduled { id, .. } = scheduled else { unreachable!() };
    net.expect_tx_ack(id).await?;
    Ok(u16::from_le_bytes(dev_nonce))
}
