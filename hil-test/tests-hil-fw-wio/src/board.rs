//! Wio Tracker L1, nRF52840 with an SX1262 on SPIM3.
use embassy_nrf::config::{Debug, HfclkSource};
use embassy_nrf::gpio::{Input, Level, Output, OutputDrive, Pull};
use embassy_nrf::mode::Async;
use embassy_nrf::rng::{self, Rng};
use embassy_nrf::{bind_interrupts, peripherals, spim};
use embassy_time::Delay;
use embedded_hal_bus::spi::ExclusiveDevice;
use lora_phy::iv::GenericSx126xInterfaceVariant;
use lora_phy::sx126x::{self, Sx1262, TcxoCtrlVoltage};

bind_interrupts!(struct Irqs {
    SPIM3 => spim::InterruptHandler<peripherals::SPI3>;
    RNG => rng::InterruptHandler<peripherals::RNG>;
});

pub type Spi = ExclusiveDevice<spim::Spim<'static>, Output<'static>, Delay>;
pub type Interface = GenericSx126xInterfaceVariant<Output<'static>, Input<'static>>;
pub type BoardRng = Rng<'static, Async>;

// DIO2 controls TX, the MCU drives RXEN, and DIO3 supplies the TCXO.
pub const RADIO: sx126x::Config<Sx1262> = sx126x::Config {
    chip: Sx1262,
    tcxo_ctrl: Some(TcxoCtrlVoltage::Ctrl1V8),
    use_dcdc: true,
    rx_boost: false,
};

pub fn init() -> (Spi, Interface, BoardRng) {
    let mut config = embassy_nrf::config::Config::default();
    config.hfclk_source = HfclkSource::ExternalXtal;
    config.debug = Debug::NotConfigured;
    let p = embassy_nrf::init(config);
    let nss = Output::new(p.P1_14, Level::High, OutputDrive::Standard);
    let reset = Output::new(p.P1_07, Level::High, OutputDrive::Standard);
    let dio1 = Input::new(p.P0_07, Pull::Down);
    let busy = Input::new(p.P1_10, Pull::None);
    let rxen = Output::new(p.P1_08, Level::Low, OutputDrive::Standard);
    let mut config = spim::Config::default();
    config.frequency = spim::Frequency::M8;
    let bus = spim::Spim::new(p.SPI3, Irqs, p.P0_30, p.P0_03, p.P0_28, config);
    let spi = ExclusiveDevice::new(bus, nss, Delay).unwrap();
    let iv = Interface::new(reset, dio1, busy, Some(rxen), None).unwrap();
    (spi, iv, Rng::new(p.RNG, Irqs))
}
