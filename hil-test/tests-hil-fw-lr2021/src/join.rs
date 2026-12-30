//! Paired EU868 scenarios on the Wio-LR2021.
#![no_std]
#![no_main]

mod board;
esp_bootloader_esp_idf::esp_app_desc!();

#[embedded_test::tests]
mod tests {
    use super::board::{self, Clock, Radio, Timer};
    use embassy_futures::block_on;
    use esp_hal::{rng::Rng, time::Instant};
    use lora_hil_device_steps::{self as steps, LR2021_DEVEUI};
    use lora_phy::lorawan_radio::LorawanRadio;
    use lorawan_device::{
        async_device::Device,
        region::{Configuration, DR, Region},
    };

    type Dut = Device<LorawanRadio<Radio, Timer, 14>, Clock, Rng>;

    fn init() -> Dut {
        let lora = block_on(board::init());
        Device::new(
            Configuration::new(Region::EU868),
            lora.into(),
            Clock(Instant::now()),
            Rng::new(),
        )
    }

    // Also runnable on the bench without a gateway or a transmit path.
    #[test]
    #[timeout(15)]
    fn radio_smoke() {
        use lora_phy::mod_params::{Bandwidth, CodingRate, SpreadingFactor};
        block_on(async {
            let mut radio = board::init().await;
            let params = radio
                .create_modulation_params(
                    SpreadingFactor::_7,
                    Bandwidth::_125KHz,
                    CodingRate::_4_5,
                    868_100_000,
                )
                .unwrap();
            for warm in [true, false] {
                radio.sleep(warm).await.unwrap();
                radio.prepare_for_cad(&params).await.unwrap();
                radio.cad(&params).await.unwrap();
            }
            radio.listen(868_100_000, Bandwidth::_125KHz).await.unwrap();
            radio.get_rssi().await.unwrap();
            radio.enter_standby().await.unwrap();
        });
    }

    fn join(device: &mut Dut) {
        block_on(steps::join(device, &mut Timer, &steps::join_mode(LR2021_DEVEUI))).unwrap();
    }

    #[test]
    #[timeout(240)]
    fn join_ok() {
        let mut device = init();
        join(&mut device);
        block_on(steps::heartbeat(&mut device, &mut Timer)).unwrap();
    }

    #[test]
    #[timeout(150)]
    fn join_never_accepted() {
        let mut device = init();
        block_on(steps::join_never_accepted(
            &mut device,
            &mut Timer,
            &steps::join_mode(LR2021_DEVEUI),
        ))
        .unwrap();
    }

    fn downlink(mut device: Dut) {
        join(&mut device);
        steps::pin_datarate(&mut device, DR::_5).unwrap();
        block_on(steps::expect_magic_downlink(&mut device, &mut Timer)).unwrap();
    }

    #[test]
    #[timeout(300)]
    fn join_dlsettings() {
        downlink(init());
    }

    #[test]
    #[timeout(300)]
    fn dl_channel() {
        downlink(init());
    }

    #[test]
    #[timeout(300)]
    fn uplink_walk() {
        let mut device = init();
        join(&mut device);
        steps::pin_datarate(&mut device, DR::_5).unwrap();
        block_on(steps::uplink_walk(&mut device, &mut Timer)).unwrap();
    }

    #[test]
    #[timeout(300)]
    fn uplink_walk_adr() {
        let mut device = init();
        join(&mut device);
        block_on(steps::uplink_walk(&mut device, &mut Timer)).unwrap();
    }
}
