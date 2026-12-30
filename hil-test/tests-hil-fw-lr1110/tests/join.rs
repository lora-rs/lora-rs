//! On-target HIL tests: OTAA join against the bench gateway/harness, on the
//! NUCLEO-L476RG + LR1110MB1DxS shield DUT.
//!
//! Each test runs the shared ../../device-steps against the tests-hil
//! fixture. This board joins as DevEUI 00..03 so bench captures can tell the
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
    use lora_phy::iv::GenericLr1110InterfaceVariant;
    use lora_phy::lorawan_radio::LorawanRadio;
    use lora_phy::lr1110::{self, Lr1110, PaSelection, SetDioAsRfSwitchParams, TcxoCtrlVoltage};
    use lora_phy::LoRa;
    use lorawan_device::async_device::{Device, EmbassyTimer};
    use lorawan_device::region::{Subband, US915};

    // LP PA path tops out at +15 dBm; 14 matches the other bench DUTs.
    const MAX_TX_POWER: u8 = 14;
    const DEVEUI: [u8; 8] = lora_hil_device_steps::LR1110_DEVEUI;

    bind_interrupts!(struct Irqs {
        RNG => rng::InterruptHandler<peripherals::RNG>;
        EXTI3 => exti::InterruptHandler<embassy_stm32::interrupt::typelevel::EXTI3>;
        EXTI4 => exti::InterruptHandler<embassy_stm32::interrupt::typelevel::EXTI4>;
        DMA1_CHANNEL2 => dma::InterruptHandler<peripherals::DMA1_CH2>;
        DMA1_CHANNEL3 => dma::InterruptHandler<peripherals::DMA1_CH3>;
    });

    type HilDevice = Device<
        LorawanRadio<
            Lr1110<
                ExclusiveDevice<
                    Spi<'static, embassy_stm32::mode::Async, Master>,
                    Output<'static>,
                    Delay,
                >,
                GenericLr1110InterfaceVariant<
                    Output<'static>,
                    ExtiInput<'static, embassy_stm32::mode::Async>,
                >,
            >,
            Delay,
            MAX_TX_POWER,
        >,
        EmbassyTimer,
        Rng<'static, peripherals::RNG>,
    >;

    /// The device lives in a StaticCell, not in the test future: embedded-test
    /// materializes one static task pool per test, and inlining the Device in
    /// every future wastes RAM (see the L072 crate, where it overflowed the
    /// stack). Safe to init unconditionally: probe-rs resets the core for
    /// every test. Wrapped in a newtype because embedded-test rejects bare
    /// reference parameters.
    pub struct Dev(&'static mut HilDevice);

    #[init]
    async fn init() -> Dev {
        let mut config = embassy_stm32::Config::default();
        // 48 MHz sysclk + CLK48 for the RNG, both from the main PLL fed by
        // MSI at 4 MHz (the L476 has no HSI48; without a valid CLK48 the
        // RNG holds a permanent clock-error flag). MSI cannot be the 48 MHz
        // source directly: embassy 0.6's L4 init raises the MSI range while
        // MSI is sysclk but only sets flash wait states afterwards, so the
        // core faults executing from 0-WS flash at 48 MHz.
        {
            use embassy_stm32::rcc::{
                MSIRange, Pll, PllMul, PllPreDiv, PllQDiv, PllRDiv, PllSource, Sysclk,
            };
            config.rcc.msi = Some(MSIRange::RANGE4M);
            config.rcc.pll = Some(Pll {
                source: PllSource::MSI,
                prediv: PllPreDiv::DIV1,
                mul: PllMul::MUL24, // VCO 96 MHz
                divp: None,
                divq: Some(PllQDiv::DIV2), // 48 MHz -> CLK48 (RNG)
                divr: Some(PllRDiv::DIV2), // 48 MHz sysclk
            });
            config.rcc.sys = Sysclk::PLL1_R;
            config.rcc.mux.clk48sel = embassy_stm32::rcc::mux::Clk48sel::PLL1_Q;
        }
        let p = embassy_stm32::init(config);

        // LR1110MB1DxS shield on the Arduino headers (Semtech SWSD001
        // modem_pinout.h): NSS=D7/PA8, NRESET=A0/PA0, BUSY=D3/PB3,
        // IRQ(DIO9)=D5/PB4, SPI1 on D13/D12/D11 = PA5/PA6/PA7. The RF
        // switch lives on the LR1110's own RFSW DIOs (SetDioAsRfSwitch),
        // not on host pins; the GNSS LNA pin (A3/PB0) stays untouched.
        let nss = Output::new(p.PA8, Level::High, Speed::VeryHigh);
        let reset = Output::new(p.PA0, Level::High, Speed::Low);
        let busy = ExtiInput::new(p.PB3, p.EXTI3, Pull::None, Irqs);
        let dio9 = ExtiInput::new(p.PB4, p.EXTI4, Pull::Down, Irqs);

        let mut spi_config = embassy_stm32::spi::Config::default();
        spi_config.frequency = khz(1000);
        let spi = Spi::new(p.SPI1, p.PA5, p.PA7, p.PA6, p.DMA1_CH3, p.DMA1_CH2, Irqs, spi_config);
        let spi = ExclusiveDevice::new(spi, nss, Delay).unwrap();

        // RF switch / TCXO / regulator per Semtech's shield reference
        // (SWSD001 smtc_shield_lr11x0_common.c): RFSW0+RFSW1 enabled,
        // RX=RFSW0, TX(LP)=both, TX(HP)=RFSW1; TCXO at 3.0 V; DCDC.
        let config = lr1110::Config {
            pa_selection: PaSelection::Lp,
            dio_as_rf_switch: Some(SetDioAsRfSwitchParams {
                enable: 0x03,
                standby: 0x00,
                rx: 0x01,
                tx_lp: 0x03,
                tx_hp: 0x02,
                tx_hf: 0x00,
                gnss: 0x00,
                wifi: 0x00,
            }),
            tcxo_ctrl: Some(TcxoCtrlVoltage::Ctrl3V0),
            use_dcdc: true,
            rx_boost: false,
        };
        let iv = GenericLr1110InterfaceVariant::new(reset, dio9, busy, None, None).unwrap();
        let lora = LoRa::new(Lr1110::new(spi, iv, config), true, Delay).await.unwrap();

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
