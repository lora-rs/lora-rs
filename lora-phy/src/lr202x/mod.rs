//! Dual-band LoRa driver for the Semtech LR202x family.
//!
//! Supply a mode-0 SPI device supporting in-transaction delays for NSS
//! wake and an [InterfaceVariant] for reset, BUSY, IRQ and optional MCU
//! antenna switches. Duty-cycle intervals use 32768 Hz RTC ticks.
//! PA settings target Semtech's reference matching network.
//!
//! The shared modulation types cover SF5 through SF12, bandwidths from
//! 7.81 through 500 kHz and short-interleaver rates 4/5 through 4/8.
//! Both RF paths accept this set. The driver uses native signed sync
//! blocks and the standard LoRa packet engine. SX1276 compatibility mode,
//! long interleaving, multi-SF reception and ranging are outside this API.
//!
//! # Board integration
//!
//! Configure [Config] from the board schematic. The host IRQ pin must
//! match the selected radio DIO. Wait for its active level so a pending
//! interrupt cannot be missed. Use an SPI device that holds NSS low during
//! a delay-only transaction. BUSY stays high during sleep.
//!
//! The LR2021 frequency limits are 150 to 960 MHz and 1500 to 2500 MHz
//! (datasheet rev 1.1, section 3). The example BSP selects its HF PA at
//! 1600 MHz. The chip has no LF path in the 1500 to 1600 MHz interval,
//! so the driver uses HF there. Requested power outside -10 to +22 dBm
//! on LF or -17 to +12 dBm on HF is rejected before programming the PA.
//! Board matching, antenna gain and regional limits can narrow these ranges.
//!
//! # Reference tests
//!
//! SWL2001 supplies the individual C commands and BSP PA tables. The
//! tests compose them in RadioKind order, including calibration when the
//! first channel is known. The SIMO register sequence follows Semtech's
//! [USP v1.0.0 workaround](https://github.com/Lora-net/usp/blob/v1.0.0/smtc_rac_lib/radio_drivers/lr20xx_driver/src/lr20xx_workarounds.c)
//! and runs before RX and CAD, after both modulation and path are known.
//! This also handles the channel-first order used by LoRa::listen.
mod irq;
mod pa;

use crate::{
    interface::SpiInterface,
    mod_params::*,
    mod_traits::{InterfaceVariant, IrqState, RadioKind},
};
use embedded_hal_async::{
    delay::DelayNs,
    spi::{Operation, SpiDevice},
};
use lora_modulation::BaseBandModulationParams;

/// Radio-controlled TCXO settings.
#[derive(Clone, Copy)]
pub struct Tcxo {
    /// Supply in mV. Supported values are 1600, 1700, 1800, 2200, 2400, 2700, 3000 and 3300.
    pub millivolts: u16,
    /// Nonzero gating interval in 32 MHz ticks.
    pub startup_ticks: u32,
}

/// Board wiring and supply configuration.
pub struct Config {
    /// Enable SIMO only on boards with the external inductor.
    pub use_dcdc: bool,
    /// Radio-controlled TCXO, or None for the default crystal settings.
    pub tcxo: Option<Tcxo>,
    /// DIO number connected to the host IRQ input (5 through 11).
    pub irq_dio: u8,
    /// Radio-controlled antenna switches as (DIO, active-high mask).
    /// Bits 0 through 4 select standby, RX LF, TX LF, RX HF and TX HF.
    pub rf_switches: &'static [(u8, u8)],
}

impl Config {
    // Validate board settings before writing any configuration commands.
    fn validate(&self) -> Result<Option<[u8; 7]>, RadioError> {
        let irq = self.irq_dio;
        if !(5..=11).contains(&irq) {
            return Err(RadioError::InvalidConfiguration);
        }
        let mut used = 1u16 << irq;
        for &(dio, mask) in self.rf_switches {
            if !(5..=11).contains(&dio) || used & (1 << dio) != 0 || mask > 31 {
                return Err(RadioError::InvalidConfiguration);
            }
            used |= 1 << dio;
        }
        let Some(tcxo) = self.tcxo else { return Ok(None) };
        let voltage = [1600, 1700, 1800, 2200, 2400, 2700, 3000, 3300]
            .iter()
            .position(|&v| v == tcxo.millivolts)
            .ok_or(RadioError::InvalidConfiguration)?;
        if tcxo.startup_ticks == 0 {
            return Err(RadioError::InvalidConfiguration);
        }
        let [a, b, c, d] = tcxo.startup_ticks.to_be_bytes();
        Ok(Some([1, 0x20, voltage as u8, a, b, c, d]))
    }
}

// lr20xx_system_set_dio_function specifies pull-up for DIO5 in sleep.
fn dio_function(dio: u8, function: u8) -> [u8; 4] {
    let drive = if dio == 5 { 2 } else { 0 };
    [1, 0x12, dio, function << 4 | drive]
}

/// Asynchronous LR202x LoRa radio.
///
/// The LR2022 should work with this driver, but has not been tested on hardware.
pub struct Lr202x<SPI, IV> {
    intf: SpiInterface<SPI, IV>,
    config: Config,
    sleeping: bool,
    calibrated_hz: Option<u32>,
    channel: Option<u32>,
}

fn high_band(hz: u32) -> Result<bool, RadioError> {
    match hz {
        150_000_000..=960_000_000 => Ok(false),
        1_500_000_000..=2_500_000_000 => Ok(true),
        _ => Err(RadioError::InvalidBandwidthForFrequency),
    }
}

impl<SPI: SpiDevice, IV: InterfaceVariant> Lr202x<SPI, IV> {
    /// Construct the radio without accessing the bus.
    pub fn new(spi: SPI, iv: IV, config: Config) -> Self {
        Self {
            intf: SpiInterface::new(spi, iv),
            config,
            sleeping: false,
            calibrated_hz: None,
            channel: None,
        }
    }

    async fn write(&mut self, cmd: &[u8]) -> Result<(), RadioError> {
        self.intf.write(cmd, false).await
    }

    // A response follows BUSY and two status bytes under a fresh NSS.
    async fn response<const N: usize>(&mut self, cmd: &[u8]) -> Result<[u8; N], RadioError> {
        self.write(cmd).await?;
        let mut data = [0; N];
        let mut status = [0; 2];
        self.intf
            .spi
            .transaction(&mut [Operation::TransferInPlace(&mut status), Operation::Read(&mut data)])
            .await
            .map_err(|_| RadioError::SPI)?;
        self.intf.iv.wait_on_busy().await?;
        if status[0] >> 1 != 3 {
            return Err(RadioError::OpError(status[0]));
        }
        Ok(data)
    }

    // LR2021 rev 1.1 section 22.6 and USP v1.0.0 lr20xx_workarounds_dcdc_configure.
    // Apply after modulation and path selection. The following SetRfFrequency
    // latches the new switcher frequency.
    async fn configure_simo(&mut self) -> Result<(), RadioError> {
        if !self.config.use_dcdc {
            return Ok(());
        }
        let hz = self.channel.ok_or(RadioError::InvalidConfiguration)?;
        let adc = u32::from_be_bytes(self.response(&[1, 6, 0xf4, 2, 0, 1]).await?);
        let path = u32::from_be_bytes(self.response(&[1, 6, 0xf4, 4, 0x30, 1]).await?);
        let decimation = (adc >> 8) & 7;
        let wide = path & 3 != 1 && matches!(decimation, 1 | 2);
        let (rise, fall) = if wide { (0xb0, 0x0d) } else { (0xf0, 0x0f) };
        for (mask, value) in [(0xf0, rise), (0x0f, fall)] {
            self.write(&[1, 5, 0xf2, 0, 0x24, 0, mask, 0, 0, 0, value, 0, 0])
                .await?;
        }
        // 4.3 or 2.8 MHz scaled by 2^20 / 10^6 as in the reference.
        let code: u32 = if decimation == 1 { 4_508_877 } else { 2_936_012 };
        self.intf
            .write_with_payload(&[1, 4, 0x80, 0, 0x4c], &code.to_be_bytes(), false)
            .await?;
        self.intf.write_with_payload(&[2, 0], &hz.to_be_bytes(), false).await
    }
}

impl<SPI: SpiDevice, IV: InterfaceVariant> RadioKind for Lr202x<SPI, IV> {
    const SUPPORTS_WARM_START: bool = true;
    const SUPPORTS_TIMED_SINGLE_RX: bool = true;
    const MAX_SINGLE_RX_SYMBOLS: u16 = 255;

    async fn reset(&mut self, delay: &mut impl DelayNs) -> Result<(), RadioError> {
        self.intf.iv.reset(delay).await?;
        self.sleeping = false;
        self.calibrated_hz = None;
        self.channel = None;
        Ok(())
    }

    async fn ensure_ready(&mut self, _mode: RadioMode) -> Result<(), RadioError> {
        // LoRa::init can pass the mode from before a hardware reset.
        if self.sleeping {
            self.intf
                .spi
                .transaction(&mut [Operation::DelayNs(1_000_000)])
                .await
                .map_err(|_| RadioError::SPI)?;
            self.sleeping = false;
        }
        self.intf.iv.wait_on_busy().await
    }

    async fn set_standby(&mut self) -> Result<(), RadioError> {
        if self.sleeping {
            self.ensure_ready(RadioMode::Sleep).await?;
        }
        self.intf.iv.disable_rf_switch().await?;
        self.write(&[1, 0x28, 0]).await
    }

    async fn set_sleep(&mut self, warm: bool, delay: &mut impl DelayNs) -> Result<(), RadioError> {
        self.intf.iv.disable_rf_switch().await?;
        self.intf.write(&[1, 0x27, (warm as u8) << 1, 0, 0, 0, 0], true).await?;
        self.sleeping = true;
        if !warm {
            self.calibrated_hz = None;
            self.channel = None;
        }
        delay.delay_us(500).await;
        Ok(())
    }

    async fn init_lora(&mut self, sync_word: u16) -> Result<(), RadioError> {
        let tcxo = self.config.validate()?;
        let irq = self.config.irq_dio;
        self.calibrated_hz = None;
        self.channel = None;
        self.write(&[1, 0x21, if self.config.use_dcdc { 2 } else { 0 }]).await?;
        if let Some(cmd) = tcxo {
            self.write(&cmd).await?;
        }
        self.write(&[1, 0x18, 0]).await?;
        if self.response::<2>(&[1, 0x10]).await? != [0, 0] {
            self.write(&[1, 0x11]).await?;
        }
        if self.config.tcxo.is_some() {
            // Recalibrate all blocks with the external reference running.
            self.write(&[1, 0x22, 0x6f]).await?;
            if self.response::<2>(&[1, 0x10]).await? != [0, 0] {
                return Err(RadioError::InvalidConfiguration);
            }
        }
        self.write(&dio_function(irq, 1)).await?;
        for &(dio, mask) in self.config.rf_switches {
            self.write(&dio_function(dio, 2)).await?;
            self.write(&[1, 0x13, dio, mask]).await?;
        }
        self.write(&[2, 7, 0]).await?;
        self.set_lora_sync_word(sync_word).await
    }

    async fn set_lora_sync_word(&mut self, word: u16) -> Result<(), RadioError> {
        let sync = sync_word_to_legacy(word)?;
        // lr20xx_radio_lora_set_syncword requires a nonzero first block.
        if sync & 0xf0 == 0 {
            return Err(RadioError::InvalidSyncWord);
        }
        self.write(&[2, 0x23, sync]).await
    }

    fn create_modulation_params(
        &self,
        spreading_factor: SpreadingFactor,
        bandwidth: Bandwidth,
        coding_rate: CodingRate,
        frequency_in_hz: u32,
    ) -> Result<ModulationParams, RadioError> {
        high_band(frequency_in_hz)?;
        let low_data_rate_optimize =
            BaseBandModulationParams::low_data_rate_optimize(spreading_factor, bandwidth) as u8;
        Ok(ModulationParams {
            spreading_factor,
            bandwidth,
            coding_rate,
            frequency_in_hz,
            low_data_rate_optimize,
        })
    }

    fn create_packet_params(
        &self,
        preamble_length: u16,
        implicit_header: bool,
        payload_length: u8,
        crc_on: bool,
        iq_inverted: bool,
        m: &ModulationParams,
    ) -> Result<PacketParams, RadioError> {
        let minimum = if m.spreading_factor.factor() <= 6 { 12 } else { 6 };
        Ok(PacketParams {
            preamble_length: preamble_length.max(minimum),
            implicit_header,
            payload_length,
            crc_on,
            iq_inverted,
        })
    }

    async fn set_modulation_params(&mut self, m: &ModulationParams) -> Result<(), RadioError> {
        use Bandwidth::*;
        let bw = match m.bandwidth {
            _7KHz => 0,
            _10KHz => 8,
            _15KHz => 1,
            _20KHz => 9,
            _31KHz => 2,
            _41KHz => 10,
            _62KHz => 3,
            _125KHz => 4,
            _250KHz => 5,
            _500KHz => 6,
        };
        let sf = m.spreading_factor.factor() as u8;
        let cr = m.coding_rate.denom() as u8 - 4;
        self.write(&[2, 0x20, sf << 4 | bw, cr << 4 | m.low_data_rate_optimize])
            .await
    }

    async fn set_packet_params(&mut self, p: &PacketParams) -> Result<(), RadioError> {
        let [hi, lo] = p.preamble_length.to_be_bytes();
        let flags = (p.implicit_header as u8) << 2 | (p.crc_on as u8) << 1 | p.iq_inverted as u8;
        self.write(&[2, 0x21, hi, lo, p.payload_length, flags]).await
    }

    async fn calibrate_image(&mut self, hz: u32) -> Result<(), RadioError> {
        let steps = hz.div_ceil(4_000_000);
        let point = (u16::from(high_band(hz)?) << 15) | steps as u16;
        let [hi, lo] = point.to_be_bytes();
        self.write(&[1, 0x23, hi, lo]).await?;
        self.calibrated_hz = Some(steps * 4_000_000);
        Ok(())
    }

    async fn set_channel(&mut self, hz: u32) -> Result<(), RadioError> {
        let path = high_band(hz)? as u8;
        // lr20xx_radio_common_calibrate_front_end recommends staying within
        // 50 MHz of the actual calibration point. This also covers band changes.
        if self.calibrated_hz.is_none_or(|center| hz.abs_diff(center) > 50_000_000) {
            self.calibrate_image(hz).await?;
        }
        self.intf.write_with_payload(&[2, 0], &hz.to_be_bytes(), false).await?;
        self.write(&[2, 1, path, 0]).await?;
        self.channel = Some(hz);
        Ok(())
    }

    async fn set_tx_power_and_ramp_time(
        &mut self,
        power: i32,
        m: Option<&ModulationParams>,
        _prep: bool,
    ) -> Result<(), RadioError> {
        let hf = match m {
            Some(m) => high_band(m.frequency_in_hz)?,
            None => false,
        };
        let (table, min) = if hf { (&pa::HF[..], -17) } else { (&pa::LF[..], -10) };
        if !(min..min + table.len() as i32).contains(&power) {
            return Err(RadioError::InvalidOutputPowerForFrequency);
        }
        let (half_dbm, duty, slices) = table[(power - min) as usize];
        let (lf_duty, hf_duty) = if hf { (6, duty) } else { (duty, 16) };
        self.write(&[2, 2, (hf as u8) << 7, lf_duty << 4 | slices, hf_duty])
            .await?;
        self.write(&[2, 3, half_dbm as u8, 5]).await
    }

    async fn set_tx_rx_buffer_base_address(&mut self, tx: usize, rx: usize) -> Result<(), RadioError> {
        // Separate hardware FIFOs have no programmable base.
        if (tx, rx) != (0, 0) {
            return Err(RadioError::InvalidBaseAddress(tx, rx));
        }
        Ok(())
    }

    async fn set_payload(&mut self, data: &[u8]) -> Result<(), RadioError> {
        if data.len() > 255 {
            return Err(RadioError::PayloadSizeUnexpected(data.len()));
        }
        self.write(&[1, 0x1f]).await?;
        self.intf.write_with_payload(&[0, 2], data, false).await
    }

    async fn do_tx(&mut self) -> Result<(), RadioError> {
        self.clear_irq_status().await?;
        self.intf.iv.enable_rf_switch_tx().await?;
        self.write(&[2, 0x0d, 0, 0, 0]).await
    }

    async fn set_tx_continuous_wave_mode(&mut self) -> Result<(), RadioError> {
        self.intf.iv.enable_rf_switch_tx().await?;
        self.write(&[2, 0x0e, 2]).await
    }

    async fn do_rx(&mut self, mode: RxMode) -> Result<(), RadioError> {
        let (symbols, ticks) = match mode {
            RxMode::Single(n) => (u8::try_from(n).map_err(|_| RadioError::InvalidConfiguration)?, 0),
            RxMode::SingleMs(ms) => {
                // Reserve 0 (no timeout) and 0xffffff (continuous) for their own modes.
                if !(1..=511_999).contains(&ms) {
                    return Err(RadioError::InvalidConfiguration);
                }
                // SWL2001 multiplies by 32768UL. Widen before multiplying so
                // 32-bit targets also handle windows of 131072 ms and longer.
                (0, (u64::from(ms) * 32768 / 1000) as u32)
            }
            RxMode::Continuous => (0, 0xffffff),
            RxMode::DutyCycle(p) => {
                if !(1..=0xffffff).contains(&p.rx_time) || !(1..=0xffffff).contains(&p.sleep_time) {
                    return Err(RadioError::InvalidConfiguration);
                }
                (0, 0)
            }
        };
        self.configure_simo().await?;
        self.write(&[2, 9, 1]).await?;
        self.write(&[2, 0x22, symbols, 0]).await?;
        self.write(&[1, 0x1e]).await?;
        self.clear_irq_status().await?;
        self.intf.iv.enable_rf_switch_rx().await?;
        if let RxMode::DutyCycle(p) = mode {
            let [_, a, b, c] = p.rx_time.to_be_bytes();
            let [_, d, e, f] = p.sleep_time.to_be_bytes();
            self.write(&[2, 0x10, a, b, c, d, e, f, 0]).await
        } else {
            let [_, a, b, c] = ticks.to_be_bytes();
            self.write(&[2, 0x0c, a, b, c]).await
        }
    }

    async fn get_rx_payload(&mut self, p: &PacketParams, buffer: &mut [u8]) -> Result<u8, RadioError> {
        let len = u16::from_be_bytes(self.response(&[2, 0x12]).await?) as usize;
        // In explicit mode a zero limit accepts any LoRa packet length.
        let limit = if !p.implicit_header && p.payload_length == 0 {
            255
        } else {
            p.payload_length as usize
        };
        let capacity = buffer.len().min(limit);
        if len > capacity || (p.implicit_header && len != limit) {
            self.write(&[1, 0x1e]).await?;
            return Err(RadioError::PayloadSizeMismatch(len, capacity));
        }
        if len > 0 {
            self.intf.read(&[0, 1], &mut buffer[..len]).await?;
        }
        Ok(len as u8)
    }

    async fn get_rx_packet_status(&mut self) -> Result<PacketStatus, RadioError> {
        let [_, _, snr, rssi, _, flags] = self.response(&[2, 0x2a]).await?;
        Ok(PacketStatus {
            rssi: Rssi::from_quarter_dbm(-4 * i16::from(rssi) - i16::from(flags & 2)),
            snr: Snr::from_quarter_db(i16::from(snr as i8)),
        })
    }

    async fn get_rssi(&mut self) -> Result<i16, RadioError> {
        let [dbm, _] = self.response(&[2, 0x0b]).await?;
        Ok(-i16::from(dbm))
    }

    async fn do_cad(&mut self, m: &ModulationParams) -> Result<(), RadioError> {
        self.configure_simo().await?;
        // Four-symbol thresholds from ral_lr20xx_get_lora_cad_det_peak.
        let peak = [51, 51, 51, 54, 56, 60, 60, 64][m.spreading_factor.factor() as usize - 5];
        self.write(&[2, 0x27, 4, 0, 0, 0, 0, 0, peak]).await?;
        self.clear_irq_status().await?;
        self.intf.iv.enable_rf_switch_rx().await?;
        self.write(&[2, 0x28]).await
    }

    async fn set_irq_params(&mut self, mode: Option<RadioMode>) -> Result<(), RadioError> {
        let [a, b, c, d] = irq::mask(mode).to_be_bytes();
        self.write(&[1, 0x15, self.config.irq_dio, a, b, c, d]).await
    }

    async fn await_irq(&mut self) -> Result<(), RadioError> {
        self.intf.iv.await_irq().await
    }

    async fn clear_irq_status(&mut self) -> Result<(), RadioError> {
        self.write(&[1, 0x16, 255, 255, 255, 255]).await
    }

    async fn get_irq_state(&mut self, mode: RadioMode) -> Result<Option<IrqState>, RadioError> {
        self.process_irq_event(mode, false).await
    }

    async fn process_irq_event(&mut self, mode: RadioMode, clear: bool) -> Result<Option<IrqState>, RadioError> {
        let flags = if clear {
            // Atomic snapshot avoids losing an RxDone between read and clear.
            self.response(&[1, 0x17]).await?
        } else {
            let mut status = [0; 6];
            self.intf
                .spi
                .transfer_in_place(&mut status)
                .await
                .map_err(|_| RadioError::SPI)?;
            self.intf.iv.wait_on_busy().await?;
            let [_, _, a, b, c, d] = status;
            [a, b, c, d]
        };
        let flags = u32::from_be_bytes(flags);
        let event = irq::decode(mode, flags);
        if clear {
            if flags & irq::ERROR != 0 {
                let errors = u16::from_be_bytes(self.response(&[1, 0x10]).await?);
                warn!("LR202x system errors {=u16:04x}", errors);
                self.write(&[1, 0x11]).await?;
            }
            match (&mode, &event) {
                // LR2021 datasheet section 5.3.1. Even CRC-invalid bytes
                // accumulate in the FIFO between continuous RX packets.
                (RadioMode::Receive(RxMode::Continuous), Err(RadioError::CrcError)) => self.write(&[1, 0x1e]).await?,
                (RadioMode::Transmit, Ok(Some(IrqState::Done))) => self.intf.iv.disable_rf_switch().await?,
                _ => {}
            }
        }
        event
    }
}

#[cfg(test)]
mod test;
