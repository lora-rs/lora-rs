//! Wio-LR2021 development kit, ESP32-S3 with a PCA9535 reset line.
use embedded_hal_bus::spi::ExclusiveDevice;
use esp_hal::{
    Async, Blocking,
    delay::Delay,
    gpio::{Input, InputConfig, Level, Output, OutputConfig, Pull},
    i2c::master::I2c,
    spi::master::{Config as SpiConfig, Spi},
    time::{Instant, Rate},
};
use lora_phy::{
    DelayNs, LoRa,
    lr202x::{Config, Lr202x, Tcxo},
    mod_params::*,
    mod_traits::InterfaceVariant,
};

// Single-radio test image. All waits run on the same polled executor.
pub struct Timer;
impl DelayNs for Timer {
    async fn delay_ns(&mut self, ns: u32) {
        Delay::new().delay_nanos(ns);
    }
}

pub struct Pins {
    io: I2c<'static, Blocking>,
    busy: Input<'static>,
    irq: Input<'static>,
}

impl Pins {
    // PCA9535 port 1 bit 5 drives LR2021 NRESET. Preserve all other outputs.
    fn update(&mut self, register: u8, high: bool) -> Result<(), RadioError> {
        let mut data = [0];
        self.io.write_read(0x21, &[register], &mut data).map_err(|_| RadioError::Reset)?;
        let value = (data[0] & !0x20)
            | if high {
                0x20
            } else {
                0
            };
        self.io.write(0x21, &[register, value]).map_err(|_| RadioError::Reset)
    }
}

impl InterfaceVariant for Pins {
    async fn reset(&mut self, d: &mut impl DelayNs) -> Result<(), RadioError> {
        self.update(3, false)?;
        self.update(7, false)?;
        d.delay_ms(2).await;
        self.update(3, true)?;
        d.delay_ms(5).await;
        Ok(())
    }
    async fn wait_on_busy(&mut self) -> Result<(), RadioError> {
        let start = Instant::now();
        while self.busy.is_high() {
            if start.elapsed().as_millis() > 250 {
                return Err(RadioError::Busy);
            }
        }
        Ok(())
    }
    async fn await_irq(&mut self) -> Result<(), RadioError> {
        let start = Instant::now();
        while self.irq.is_low() {
            if start.elapsed().as_millis() > 3500 {
                return Err(RadioError::Irq);
            }
        }
        Ok(())
    }
    async fn enable_rf_switch_tx(&mut self) -> Result<(), RadioError> {
        Ok(())
    }
    async fn enable_rf_switch_rx(&mut self) -> Result<(), RadioError> {
        Ok(())
    }
    async fn disable_rf_switch(&mut self) -> Result<(), RadioError> {
        Ok(())
    }
}

pub type Radio = Lr202x<ExclusiveDevice<Spi<'static, Async>, Output<'static>, Timer>, Pins>;

pub async fn init() -> LoRa<Radio, Timer> {
    let p = esp_hal::init(esp_hal::Config::default());
    let io = I2c::new(p.I2C0, Default::default()).unwrap().with_sda(p.GPIO47).with_scl(p.GPIO48);
    let busy = Input::new(p.GPIO7, InputConfig::default().with_pull(Pull::Up));
    let irq = Input::new(p.GPIO45, InputConfig::default().with_pull(Pull::Down));
    let cs = Output::new(p.GPIO40, Level::High, OutputConfig::default());
    let bus = Spi::new(p.SPI2, SpiConfig::default().with_frequency(Rate::from_mhz(4)))
        .unwrap()
        .with_sck(p.GPIO4)
        .with_miso(p.GPIO5)
        .with_mosi(p.GPIO6)
        .into_async();
    let device = ExclusiveDevice::new(bus, cs, Timer).unwrap();
    let config = Config {
        use_dcdc: true,
        tcxo: Some(Tcxo { millivolts: 3300, startup_ticks: 96000 }),
        irq_dio: 8,
        rf_switches: &[],
    };
    LoRa::new(Lr202x::new(device, Pins { io, busy, irq }, config), true, Timer).await.unwrap()
}

// Class A only. The radio and receive-window timer share one polled task.
pub struct Clock(pub Instant);

impl lorawan_device::async_device::radio::Timer for Clock {
    fn reset(&mut self) {
        self.0 = Instant::now();
    }

    async fn at(&self, millis: u64) {
        self.delay_ms(millis.saturating_sub(self.0.elapsed().as_millis())).await;
    }

    async fn delay_ms(&self, millis: u64) {
        let start = Instant::now();
        while start.elapsed().as_millis() < millis {
            embassy_futures::yield_now().await;
        }
    }

    async fn now_ms(&self) -> Option<u64> {
        Some(Instant::now().duration_since_epoch().as_millis())
    }
}
