//! On-target HIL tests for the STM32WL DUTs, one board and one region per
//! build (cargo features). Each test runs the shared ../../device-steps
//! against the tests-hil fixture.
#![no_std]
#![no_main]

use defmt_rtt as _;

mod common;

#[embedded_test::tests]
mod tests {
    use super::common::{self, BoardRng, Radio, DEVEUI};
    use embassy_time::Delay;
    use lora_hil_device_steps as steps;
    use lorawan_device::async_device::{Device, EmbassyTimer};
    #[cfg(feature = "eu868")]
    use lorawan_device::region::DR;

    type HilDevice = Device<Radio, EmbassyTimer, BoardRng>;

    #[init]
    async fn init() -> HilDevice {
        let (region, radio, timer, rng, _) = common::radio(common::init()).await;
        Device::new(region, radio, timer, rng)
    }

    /// Plumbing smoke test: no radio use; proves embedded-test + probe-rs +
    /// semihosting work on this chip before anything RF-dependent runs.
    #[test]
    #[timeout(30)]
    async fn smoke(_device: HilDevice) {
        assert_eq!(2 + 2, 4);
    }

    // The device-side steps and their verdicts live in ../../device-steps;
    // the timeouts leave room for every join retry and its backoff.

    #[test]
    #[timeout(240)]
    async fn join_ok(mut device: HilDevice) {
        steps::join(&mut device, &mut Delay, &steps::join_mode(DEVEUI)).await.unwrap();
        // One post-join uplink so the harness can verify session keys.
        steps::heartbeat(&mut device, &mut Delay).await.unwrap();
    }

    #[test]
    #[timeout(150)]
    async fn join_never_accepted(mut device: HilDevice) {
        let mode = steps::join_mode(DEVEUI);
        steps::join_never_accepted(&mut device, &mut Delay, &mode).await.unwrap();
    }

    #[test]
    #[timeout(300)]
    async fn join_dlsettings(mut device: HilDevice) {
        steps::join(&mut device, &mut Delay, &steps::join_mode(DEVEUI)).await.unwrap();
        // An RX1DROffset only shows above DR0.
        #[cfg(feature = "eu868")]
        steps::pin_datarate(&mut device, DR::_5).unwrap();
        steps::expect_magic_downlink(&mut device, &mut Delay).await.unwrap();
    }

    /// Network verdict: the channels these uplinks are heard on.
    #[cfg(feature = "eu868")]
    #[test]
    #[timeout(300)]
    async fn uplink_walk(mut device: HilDevice) {
        steps::join(&mut device, &mut Delay, &steps::join_mode(DEVEUI)).await.unwrap();
        steps::pin_datarate(&mut device, DR::_5).unwrap();
        steps::uplink_walk(&mut device, &mut Delay).await.unwrap();
    }

    /// The same with the network in charge of the data rate.
    #[cfg(feature = "eu868")]
    #[test]
    #[timeout(300)]
    async fn uplink_walk_adr(mut device: HilDevice) {
        steps::join(&mut device, &mut Delay, &steps::join_mode(DEVEUI)).await.unwrap();
        steps::uplink_walk(&mut device, &mut Delay).await.unwrap();
    }

    /// The network moves RX1 of one channel, then sends its downlink there.
    #[cfg(feature = "eu868")]
    #[test]
    #[timeout(300)]
    async fn dl_channel(mut device: HilDevice) {
        steps::join(&mut device, &mut Delay, &steps::join_mode(DEVEUI)).await.unwrap();
        steps::pin_datarate(&mut device, DR::_5).unwrap();
        steps::expect_magic_downlink(&mut device, &mut Delay).await.unwrap();
    }
}
