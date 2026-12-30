//! EU868 on the Wio Tracker L1. These tests require the RF path to the gateway.
#![no_std]
#![no_main]

mod board;

use defmt_rtt as _;

#[embedded_test::tests]
mod tests {
    use super::board::{self, BoardRng, Interface, Spi};
    use embassy_time::Delay;
    use lora_hil_device_steps as steps;
    use lora_phy::lorawan_radio::LorawanRadio;
    use lora_phy::sx126x::{Sx1262, Sx126x};
    use lora_phy::LoRa;
    use lorawan_device::async_device::{Device, EmbassyTimer};
    use lorawan_device::region::{Configuration, Region, DR};

    const DEVEUI: [u8; 8] = lora_hil_device_steps::WIO_DEVEUI;
    type Radio = LorawanRadio<Sx126x<Spi, Interface, Sx1262>, Delay, 14>;
    type Dut = Device<Radio, EmbassyTimer, BoardRng>;

    #[init]
    async fn init() -> Dut {
        let (spi, iv, rng) = board::init();
        let radio = Sx126x::new(spi, iv, board::RADIO);
        let lora = LoRa::new(radio, true, Delay).await.unwrap();
        Device::new(Configuration::new(Region::EU868), lora.into(), EmbassyTimer::new(), rng)
    }

    async fn join(device: &mut Dut) {
        steps::join(device, &mut Delay, &steps::join_mode(DEVEUI)).await.unwrap();
    }

    #[test]
    #[timeout(240)]
    async fn join_ok(mut device: Dut) {
        join(&mut device).await;
        steps::heartbeat(&mut device, &mut Delay).await.unwrap();
    }

    #[test]
    #[timeout(150)]
    async fn join_never_accepted(mut device: Dut) {
        steps::join_never_accepted(&mut device, &mut Delay, &steps::join_mode(DEVEUI))
            .await
            .unwrap();
    }

    async fn downlink(device: &mut Dut) {
        join(device).await;
        steps::pin_datarate(device, DR::_5).unwrap();
        steps::expect_magic_downlink(device, &mut Delay).await.unwrap();
    }

    #[test]
    #[timeout(300)]
    async fn join_dlsettings(mut device: Dut) {
        downlink(&mut device).await;
    }

    #[test]
    #[timeout(300)]
    async fn dl_channel(mut device: Dut) {
        downlink(&mut device).await;
    }

    #[test]
    #[timeout(300)]
    async fn uplink_walk(mut device: Dut) {
        join(&mut device).await;
        steps::pin_datarate(&mut device, DR::_5).unwrap();
        steps::uplink_walk(&mut device, &mut Delay).await.unwrap();
    }

    #[test]
    #[timeout(300)]
    async fn uplink_walk_adr(mut device: Dut) {
        join(&mut device).await;
        steps::uplink_walk(&mut device, &mut Delay).await.unwrap();
    }
}
