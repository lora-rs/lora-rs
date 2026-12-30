use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::rng::{self, Rng};
use embassy_stm32::spi::{mode::Master, Spi};
use embassy_stm32::time::Hertz;
use embassy_stm32::{bind_interrupts, dma, peripherals};
use embassy_time::Delay;

use lora_hil_fw_tests::iv::{InterruptHandler, Stm32wlInterfaceVariant, SubghzSpiDevice};
use lora_phy::lorawan_radio::LorawanRadio;
use lora_phy::sx126x::{self, Stm32wl, Sx126x, TcxoCtrlVoltage};
use lora_phy::LoRa;
use lorawan_device::async_device::EmbassyTimer;
#[cfg(feature = "eu868")]
use lorawan_device::region::{self, Region};
#[cfg(feature = "us915")]
use lorawan_device::region::{Subband, US915};

const MAX_TX_POWER: u8 = 14;
pub const DEVEUI: [u8; 8] = lora_hil_device_steps::STM32WL_DEVEUI;

bind_interrupts!(struct Irqs{
    SUBGHZ_RADIO => InterruptHandler;
    RNG => rng::InterruptHandler<peripherals::RNG>;
    DMA1_CHANNEL1 => dma::InterruptHandler<peripherals::DMA1_CH1>;
    DMA1_CHANNEL2 => dma::InterruptHandler<peripherals::DMA1_CH2>;
});

pub type Radio = LorawanRadio<
    Sx126x<
        SubghzSpiDevice<Spi<'static, embassy_stm32::mode::Async, Master>>,
        Stm32wlInterfaceVariant<Output<'static>>,
        Stm32wl,
    >,
    Delay,
    MAX_TX_POWER,
>;
pub type BoardRng = Rng<'static, peripherals::RNG>;

pub fn init() -> embassy_stm32::Peripherals {
    let mut config = embassy_stm32::Config::default();
    {
        use embassy_stm32::rcc::*;
        config.rcc.hse = Some(Hse {
            freq: Hertz(32_000_000),
            mode: HseMode::Bypass,
            prescaler: HsePrescaler::DIV1,
        });
        config.rcc.sys = Sysclk::PLL1_R;
        config.rcc.pll = Some(Pll {
            source: PllSource::HSE,
            prediv: PllPreDiv::DIV2,
            mul: PllMul::MUL6,
            divp: None,
            divq: Some(PllQDiv::DIV2),
            divr: Some(PllRDiv::DIV2),
        });
    }
    embassy_stm32::init(config)
}

pub async fn radio(
    p: embassy_stm32::Peripherals,
) -> (
    lorawan_device::region::Configuration,
    Radio,
    EmbassyTimer,
    BoardRng,
    embassy_stm32::Peri<'static, peripherals::FLASH>,
) {
    // RF switch controls: RX, TX (high-power PA), enable.
    #[cfg(feature = "nucleo-wl55jc")]
    let (rf_rx, rf_tx, rf_en) = (
        Output::new(p.PC4, Level::Low, Speed::High),
        Output::new(p.PC5, Level::Low, Speed::High),
        Some(Output::new(p.PC3, Level::High, Speed::High)),
    );
    #[cfg(feature = "wio-e5-mini")]
    let (rf_rx, rf_tx, rf_en) = (
        Output::new(p.PA4, Level::Low, Speed::High),
        Output::new(p.PA5, Level::Low, Speed::High),
        None,
    );

    let spi = Spi::new_subghz(p.SUBGHZSPI, p.DMA1_CH1, p.DMA1_CH2, Irqs);
    let spi = SubghzSpiDevice(spi);
    let use_high_power_pa = true;
    let config = sx126x::Config {
        chip: Stm32wl { use_high_power_pa },
        tcxo_ctrl: Some(TcxoCtrlVoltage::Ctrl1V7),
        use_dcdc: true,
        rx_boost: false,
    };
    let iv = Stm32wlInterfaceVariant::new(Irqs, use_high_power_pa, Some(rf_rx), Some(rf_tx), rf_en)
        .unwrap();
    let lora = LoRa::new(Sx126x::new(spi, iv, config), true, Delay).await.unwrap();

    let radio: LorawanRadio<_, _, MAX_TX_POWER> = lora.into();
    #[cfg(feature = "us915")]
    let region = {
        let mut us915 = US915::new();
        us915.set_join_bias(Subband::_2);
        us915.into()
    };
    #[cfg(feature = "eu868")]
    let region = region::Configuration::new(Region::EU868);
    (region, radio, EmbassyTimer::new(), Rng::new(p.RNG, Irqs), p.FLASH)
}
