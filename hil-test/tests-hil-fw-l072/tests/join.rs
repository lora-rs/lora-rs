//! On-target HIL tests: OTAA join against the bench gateway/harness, on the
//! B-L072Z-LRWAN1 DUT (SX1276 via the Murata CMWX1ZZABZ module).
//!
//! Each test runs the shared ../../device-steps against the tests-hil
//! fixture. This board joins as DevEUI 00..02 so bench captures can tell the
//! DUTs apart.
#![no_std]
#![no_main]

use defmt_rtt as _;

#[embedded_test::tests]
mod tests {
    use embassy_stm32::exti::{self, ExtiInput};
    use embassy_stm32::gpio::{Level, Output, Pull, Speed};
    use embassy_stm32::rng::{self, Rng};
    use embassy_stm32::spi::{mode::Master, Spi};
    use embassy_stm32::time::khz;
    use embassy_stm32::{bind_interrupts, dma, peripherals};
    use embassy_time::Delay;
    use embedded_hal_bus::spi::ExclusiveDevice;
    use lora_hil_device_steps as steps;
    use lora_phy::iv::GenericSx127xInterfaceVariant;
    use lora_phy::lorawan_radio::LorawanRadio;
    use lora_phy::sx127x::{self, Sx1276, Sx127x};
    use lora_phy::LoRa;
    use lorawan_device::async_device::{Device, EmbassyTimer};
    use lorawan_device::region::{Subband, US915};

    // RFO path (tx_boost false) tops out at +14 dBm on the SX1276.
    const MAX_TX_POWER: u8 = 14;
    const DEVEUI: [u8; 8] = lora_hil_device_steps::L072_DEVEUI;

    bind_interrupts!(struct Irqs {
        RNG_LPUART1 => rng::InterruptHandler<peripherals::RNG>;
        EXTI0_1 => exti::InterruptHandler<embassy_stm32::interrupt::typelevel::EXTI0_1>;
        EXTI4_15 => exti::InterruptHandler<embassy_stm32::interrupt::typelevel::EXTI4_15>;
        DMA1_CHANNEL2_3 => dma::InterruptHandler<peripherals::DMA1_CH2>, dma::InterruptHandler<peripherals::DMA1_CH3>;
    });

    type HilDevice = Device<
        LorawanRadio<
            Sx127x<
                ExclusiveDevice<
                    Spi<'static, embassy_stm32::mode::Async, Master>,
                    Output<'static>,
                    Delay,
                >,
                GenericSx127xInterfaceVariant<
                    Output<'static>,
                    ExtiInput<'static, embassy_stm32::mode::Async>,
                >,
                Sx1276,
            >,
            Delay,
            MAX_TX_POWER,
        >,
        EmbassyTimer,
        Rng<'static, peripherals::RNG>,
    >;

    /// The device lives in a StaticCell, not in the test future: embedded-test
    /// materializes one static task pool per test, and with the ~1 KB Device
    /// (plus its init-time copies) inlined in every future the five pools eat
    /// so much of the 20 KB RAM that the stack overflows into .bss during RF
    /// operations, corrupting waker statics. Safe to init unconditionally:
    /// probe-rs resets the core for every test. Wrapped in a newtype because
    /// embedded-test rejects bare reference parameters.
    pub struct Dev(&'static mut HilDevice);

    #[init]
    async fn init() -> Dev {
        let mut config = embassy_stm32::Config::default();
        config.rcc.hsi = true;
        config.rcc.sys = embassy_stm32::rcc::Sysclk::HSI;
        // The RNG's 48 MHz clock. Without it the RNG holds a permanent
        // clock-error flag and embassy 0.6's next_u32<->reset error
        // recovery recurses until RAM runs out.
        config.rcc.hsi48 = Some(embassy_stm32::rcc::Hsi48Config { sync_from_usb: false });
        config.rcc.mux.clk48sel = embassy_stm32::rcc::mux::Clk48sel::HSI48;
        let p = embassy_stm32::init(config);

        // Module RF plumbing (B-L072Z UM2115): PA12 powers the TCXO; the
        // antenna switch is PA1 (RX), PC2 (TX via RFO), PC1 (TX via
        // PA_BOOST, unused with tx_boost off, parked low). PA12/PC1 must
        // outlive init: dropping an embassy Output disconnects the pin.
        //
        // DIO0 (PB4) and DIO1 (PB1) both feed the interface variant: the
        // sx127x routes RxTimeout only to DIO1, so an RX window that hears
        // nothing needs DIO1 to wake the driver (lora-rs #476 / #312).
        let tcxo_vcc = Output::new(p.PA12, Level::High, Speed::Low);
        let boost_off = Output::new(p.PC1, Level::Low, Speed::Low);
        core::mem::forget(tcxo_vcc);
        core::mem::forget(boost_off);
        let rf_switch_rx = Output::new(p.PA1, Level::Low, Speed::Low);
        let rf_switch_tx = Output::new(p.PC2, Level::Low, Speed::Low);
        embassy_time::Timer::after_millis(5).await; // TCXO settle

        let nss = Output::new(p.PA15, Level::High, Speed::Low);
        let reset = Output::new(p.PC0, Level::High, Speed::Low);
        let dio0 = ExtiInput::new(p.PB4, p.EXTI4, Pull::Up, Irqs);
        let dio1 = ExtiInput::new(p.PB1, p.EXTI1, Pull::Up, Irqs);

        let mut spi_config = embassy_stm32::spi::Config::default();
        spi_config.frequency = khz(200);
        let spi = Spi::new(p.SPI1, p.PB3, p.PA7, p.PA6, p.DMA1_CH3, p.DMA1_CH2, Irqs, spi_config);
        let spi = ExclusiveDevice::new(spi, nss, Delay).unwrap();

        let config =
            sx127x::Config { chip: Sx1276, tcxo_used: true, rx_boost: false, tx_boost: false };
        let iv = GenericSx127xInterfaceVariant::new_with_secondary_irq(
            reset,
            dio0,
            Some(dio1),
            Some(rf_switch_rx),
            Some(rf_switch_tx),
        )
        .unwrap();
        let lora = LoRa::new(Sx127x::new(spi, iv, config), true, Delay).await.unwrap();

        let radio: LorawanRadio<_, _, MAX_TX_POWER> = lora.into();
        let mut us915 = US915::new();
        us915.set_join_bias(Subband::_2);
        static DEVICE: static_cell::StaticCell<HilDevice> = static_cell::StaticCell::new();
        Dev(DEVICE.init(Device::new(
            us915.into(),
            radio,
            EmbassyTimer::new(),
            Rng::new(p.RNG, Irqs),
        )))
    }

    /// Plumbing smoke test: no radio use; proves embedded-test + probe-rs +
    /// semihosting work on this chip before anything RF-dependent runs.
    #[test]
    #[timeout(30)]
    async fn smoke(_device: Dev) {
        assert_eq!(2 + 2, 4);
    }

    // The device-side steps and their verdicts live in ../../device-steps;
    // the timeouts leave room for every join retry and its backoff.

    #[test]
    #[timeout(240)]
    async fn join_ok(device: Dev) {
        let device = device.0;
        steps::join(device, &mut Delay, &steps::join_mode(DEVEUI)).await.unwrap();
        // One post-join uplink so the harness can verify session keys.
        steps::heartbeat(device, &mut Delay).await.unwrap();
    }

    #[test]
    #[timeout(150)]
    async fn join_never_accepted(device: Dev) {
        let device = device.0;
        let mode = steps::join_mode(DEVEUI);
        steps::join_never_accepted(device, &mut Delay, &mode).await.unwrap();
    }

    #[test]
    #[timeout(300)]
    async fn join_dlsettings(device: Dev) {
        let device = device.0;
        steps::join(device, &mut Delay, &steps::join_mode(DEVEUI)).await.unwrap();
        steps::expect_magic_downlink(device, &mut Delay).await.unwrap();
    }
}
