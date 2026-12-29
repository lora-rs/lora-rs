//! Exact transaction comparisons against the SWL2001 driver and example HAL.
use super::*;
use crate::{
    LoRa,
    test_fixtures::{Delayer, DummyVariant},
};
use smtc_modem_cores::{
    lr20xx::{self, Context, Status},
    sys::{
        self, lr20xx_system_dio_drive_e::*, lr20xx_system_dio_e::*, lr20xx_system_dio_func_e::*, lr20xx_system_irq_e::*,
    },
};
use std::vec::Vec;
mod fixture;
use fixture::Bus;
type Radio = Lr20xx<Bus, DummyVariant>;
type Reference = Context<Bus>;

fn pair(replies: &[&[u8]]) -> (Radio, Reference) {
    let bus = Bus {
        replies: replies.iter().map(|r| r.to_vec()).collect(),
        ..Bus::default()
    };
    let cfg = Config {
        use_dcdc: false,
        irq_dio: 7,
        tcxo: None,
        rf_switches: &[],
    };
    (Lr20xx::new(bus.clone(), DummyVariant, cfg), Context::new(bus))
}

fn compare(r: &Radio, c: &Reference) {
    assert!(c.inner.replies.is_empty());
    assert_eq!(r.intf.spi, c.inner);
}
fn ok(status: Status) {
    assert_eq!(status, Status::Ok);
}
const LF: u32 = 868_100_000;
const HF: u32 = 2_445_000_000;
fn modulation(r: &Radio, hz: u32) -> ModulationParams {
    r.create_modulation_params(SpreadingFactor::_7, Bandwidth::_125KHz, CodingRate::_4_5, hz)
        .unwrap()
}

fn power(c: &mut Reference, hf: bool, dbm: i32) {
    let entry = &lr20xx::pa_table(hf)[(dbm + if hf { 17 } else { 10 }) as usize];
    ok(c.set_pa_cfg(&sys::lr20xx_radio_common_pa_cfg_t {
        pa_sel: hf.into(),
        pa_lf_mode: sys::lr20xx_radio_common_pa_lf_mode_e::LR20XX_RADIO_COMMON_PA_LF_MODE_FSM,
        pa_lf_slices: entry.pa_lf_slices,
        pa_lf_duty_cycle: if hf { 6 } else { entry.pa_duty_cycle },
        pa_hf_duty_cycle: if hf { entry.pa_duty_cycle } else { 16 },
    }));
    ok(c.set_tx_params(
        entry.half_power,
        sys::lr20xx_radio_common_ramp_time_t_LR20XX_RADIO_COMMON_RAMP_48_US,
    ));
}

#[tokio::test]
async fn pa_tables() {
    for (hz, hf, range) in [(LF, false, -10..=22), (HF, true, -17..=12)] {
        for dbm in range {
            let (mut r, mut c) = pair(&[]);
            let m = modulation(&r, hz);
            r.set_tx_power_and_ramp_time(dbm, Some(&m), true).await.unwrap();
            power(&mut c, hf, dbm);
            compare(&r, &c);
        }
    }
}

#[tokio::test]
async fn reject_power_outside_path_limits() {
    for (hz, min, max) in [(LF, -10, 22), (HF, -17, 12)] {
        let (mut r, c) = pair(&[]);
        let m = modulation(&r, hz);
        for dbm in [i32::MIN, min - 1, max + 1, i32::MAX] {
            assert_eq!(
                r.set_tx_power_and_ramp_time(dbm, Some(&m), true).await,
                Err(RadioError::InvalidOutputPowerForFrequency)
            );
        }
        compare(&r, &c);
    }
}

fn channel(c: &mut Reference, hz: u32, path: u32, calibrate: bool) {
    if calibrate {
        ok(
            c.calibrate_front_end(&[sys::lr20xx_radio_common_front_end_calibration_value_t {
                rx_path: path,
                frequency_in_hertz: hz,
            }]),
        );
    }
    ok(c.set_rf_freq(hz));
    ok(c.set_rx_path(path, 0));
}

#[tokio::test]
async fn bands_and_front_end_rounding() {
    let (mut r, mut c) = pair(&[]);
    for (hz, path, cal) in [
        (150_000_000, 0, true),
        (433_000_000, 0, true),
        (868_000_000, 0, true),
        (868_000_001, 0, false),
        (LF, 0, false),
        (918_000_000, 0, false),
        (918_000_001, 0, true),
        (960_000_000, 0, false),
        (1_500_000_000, 1, true),
        (2_400_000_000, 1, true),
        (HF, 1, false),
        (2_500_000_000, 1, true),
        (LF, 0, true),
    ] {
        r.set_channel(hz).await.unwrap();
        channel(&mut c, hz, path, cal);
        compare(&r, &c);
    }
}

#[tokio::test]
async fn unsupported_frequencies() {
    let (mut r, c) = pair(&[]);
    for hz in [0, 149_999_999, 960_000_001, 1_499_999_999, 2_500_000_001, u32::MAX] {
        assert!(
            r.create_modulation_params(SpreadingFactor::_7, Bandwidth::_125KHz, CodingRate::_4_5, hz)
                .is_err()
        );
        assert_eq!(r.set_channel(hz).await, Err(RadioError::InvalidBandwidthForFrequency));
    }
    compare(&r, &c);
}

#[tokio::test]
async fn modulation_matrix() {
    // ral_lr20xx_convert_lora_mod_params_from_ral passes LDRO through as PPM.
    // Its narrow-band thresholds differ from the chip's standalone PPM helper.
    use Bandwidth::*;
    for (bw, code, threshold) in [
        (_7KHz, sys::lr20xx_radio_lora_bw_t_LR20XX_RADIO_LORA_BW_7, 5),
        (_10KHz, sys::lr20xx_radio_lora_bw_t_LR20XX_RADIO_LORA_BW_10, 5),
        (_15KHz, sys::lr20xx_radio_lora_bw_t_LR20XX_RADIO_LORA_BW_15, 5),
        (_20KHz, sys::lr20xx_radio_lora_bw_t_LR20XX_RADIO_LORA_BW_20, 5),
        (_31KHz, sys::lr20xx_radio_lora_bw_t_LR20XX_RADIO_LORA_BW_31, 5),
        (_41KHz, sys::lr20xx_radio_lora_bw_t_LR20XX_RADIO_LORA_BW_41, 9),
        (_62KHz, sys::lr20xx_radio_lora_bw_t_LR20XX_RADIO_LORA_BW_62, 10),
        (_125KHz, sys::lr20xx_radio_lora_bw_t_LR20XX_RADIO_LORA_BW_125, 11),
        (_250KHz, sys::lr20xx_radio_lora_bw_t_LR20XX_RADIO_LORA_BW_250, 12),
        (_500KHz, sys::lr20xx_radio_lora_bw_t_LR20XX_RADIO_LORA_BW_500, 13),
    ] {
        use SpreadingFactor::*;
        for (i, sf) in [_5, _6, _7, _8, _9, _10, _11, _12].into_iter().enumerate() {
            use CodingRate::*;
            for (j, cr) in [_4_5, _4_6, _4_7, _4_8].into_iter().enumerate() {
                let (mut r, mut c) = pair(&[]);
                let m = r.create_modulation_params(sf, bw, cr, LF).unwrap();
                r.set_modulation_params(&m).await.unwrap();
                ok(c.lora_set_modulation_params(&sys::lr20xx_radio_lora_mod_params_t {
                    sf: i as u32 + 5,
                    bw: code,
                    cr: j as u32 + 1,
                    ppm: (i + 5 >= threshold).into(),
                }));
                compare(&r, &c);
            }
        }
    }
}

#[tokio::test]
async fn packet_matrix() {
    for (sf, min) in [
        (SpreadingFactor::_5, 12),
        (SpreadingFactor::_6, 12),
        (SpreadingFactor::_7, 6),
    ] {
        for pre in [0, 6, 8, 12, 0x1234, u16::MAX] {
            for len in [0, 1, 128, 255] {
                for bits in 0..8 {
                    let (mut r, mut c) = pair(&[]);
                    let m = r
                        .create_modulation_params(sf, Bandwidth::_500KHz, CodingRate::_4_8, HF)
                        .unwrap();
                    let p = r
                        .create_packet_params(pre, bits & 1 != 0, len, bits & 2 != 0, bits & 4 != 0, &m)
                        .unwrap();
                    r.set_packet_params(&p).await.unwrap();
                    ok(c.lora_set_packet_params(&sys::lr20xx_radio_lora_pkt_params_t {
                        preamble_len_in_symb: pre.max(min),
                        pkt_mode: bits & 1,
                        pld_len_in_bytes: len,
                        crc: bits >> 1 & 1,
                        iq: bits >> 2,
                    }));
                    compare(&r, &c);
                }
            }
        }
    }
}

#[tokio::test]
async fn sync_words() {
    let (mut r, mut c) = pair(&[]);
    for (word, legacy) in [(0x3444, 0x34), (0x1424, 0x12), (0xa4f4, 0xaf)] {
        r.set_lora_sync_word(word).await.unwrap();
        ok(c.lora_set_syncword(legacy));
    }
    assert_eq!(r.set_lora_sync_word(0x0414).await, Err(RadioError::InvalidSyncWord));
    assert_eq!(r.set_lora_sync_word(0x1234).await, Err(RadioError::InvalidSyncWord));
    compare(&r, &c);
}

fn setup(c: &mut Reference, tcxo: bool, word: u8) {
    use sys::lr20xx_system_reg_mode_e::*;
    ok(c.set_reg_mode(if tcxo {
        LR20XX_SYSTEM_REG_MODE_DCDC
    } else {
        LR20XX_SYSTEM_REG_MODE_LDO
    }));
    if tcxo {
        ok(c.set_tcxo_mode(
            sys::lr20xx_system_tcxo_supply_voltage_t_LR20XX_SYSTEM_TCXO_CTRL_1_8V,
            0x01020304,
        ));
    }
    ok(c.cfg_lfclk(sys::lr20xx_system_lfclk_cfg_e::LR20XX_SYSTEM_LFCLK_RC));
    let mut errors = 0;
    ok(c.get_errors(&mut errors));
    if errors != 0 {
        ok(c.clear_errors());
    }
    if tcxo {
        ok(c.calibrate(0x6f));
        ok(c.get_errors(&mut errors));
        assert_eq!(errors, 0);
    }
    ok(c.set_dio_function(
        LR20XX_SYSTEM_DIO_7,
        LR20XX_SYSTEM_DIO_FUNC_IRQ,
        LR20XX_SYSTEM_DIO_DRIVE_NONE,
    ));
    if tcxo {
        for (dio, mask) in [(LR20XX_SYSTEM_DIO_5, 6), (LR20XX_SYSTEM_DIO_11, 24)] {
            let drive = if dio == LR20XX_SYSTEM_DIO_5 {
                LR20XX_SYSTEM_DIO_DRIVE_PULL_UP
            } else {
                LR20XX_SYSTEM_DIO_DRIVE_NONE
            };
            ok(c.set_dio_function(dio, LR20XX_SYSTEM_DIO_FUNC_RF_SWITCH, drive));
            ok(c.set_dio_rf_switch_cfg(dio, mask));
        }
    }
    ok(c.set_pkt_type(sys::lr20xx_radio_common_pkt_type_t_LR20XX_RADIO_COMMON_PKT_TYPE_LORA));
    ok(c.lora_set_syncword(word));
}

fn standby(c: &mut Reference) {
    ok(c.set_standby_mode(sys::lr20xx_system_standby_mode_e::LR20XX_SYSTEM_STANDBY_MODE_RC));
}

fn cold(c: &mut Reference) {
    standby(c);
    setup(c, false, 0x34);
    power(c, false, 0);
    ok(c.set_dio_irq_cfg(LR20XX_SYSTEM_DIO_7, 0));
}

#[tokio::test]
async fn repeated_initialization() {
    let (r, mut c) = pair(&[&[0, 0], &[0, 0], &[0, 0]]);
    let mut lora = LoRa::new(r, true, Delayer).await.unwrap();
    cold(&mut c);
    for mode in [RadioMode::Receive(RxMode::Continuous), RadioMode::Transmit] {
        lora.radio_mode = mode;
        lora.init().await.unwrap();
        cold(&mut c);
    }
    compare(&lora.radio_kind, &c);
}

#[tokio::test]
async fn tcxo_dcdc_and_antenna_switches() {
    let (mut r, mut c) = pair(&[&[0, 1], &[0, 0]]);
    r.config.use_dcdc = true;
    r.config.tcxo = Some(Tcxo {
        millivolts: 1800,
        startup_ticks: 0x01020304,
    });
    r.config.rf_switches = &[(5, 6), (11, 24)];
    r.init_lora(0x1424).await.unwrap();
    setup(&mut c, true, 0x12);
    compare(&r, &c);
}

#[tokio::test]
async fn invalid_board_settings() {
    for (millivolts, startup_ticks) in [(1800, 0), (1900, 100)] {
        let (mut r, c) = pair(&[]);
        r.config.tcxo = Some(Tcxo {
            millivolts,
            startup_ticks,
        });
        assert_eq!(r.init_lora(0x3444).await, Err(RadioError::InvalidConfiguration));
        compare(&r, &c);
    }
    for (irq, switches) in [
        (4, &[][..]),
        (12, &[]),
        (7, &[(7, 0)]),
        (7, &[(6, 32)]),
        (7, &[(8, 1), (8, 2)]),
    ] {
        let (mut r, c) = pair(&[]);
        r.config.irq_dio = irq;
        r.config.rf_switches = switches;
        assert_eq!(r.init_lora(0x3444).await, Err(RadioError::InvalidConfiguration));
        compare(&r, &c);
    }
}

#[tokio::test]
async fn failed_calibration_and_command_status() {
    let (mut r, _) = pair(&[&[0, 1], &[0, 32]]);
    r.config.tcxo = Some(Tcxo {
        millivolts: 3300,
        startup_ticks: 32000,
    });
    assert_eq!(r.init_lora(0x3444).await, Err(RadioError::InvalidConfiguration));
    for status in [0, 2, 4, 255] {
        let (mut r, _) = pair(&[&[0, 0]]);
        r.intf.spi.status = Some(status);
        assert_eq!(r.get_rssi().await, Err(RadioError::OpError(status)));
    }
}

#[tokio::test]
async fn sleep_and_wakeup() {
    for warm in [true, false] {
        let (mut r, mut c) = pair(&[]);
        r.set_channel(LF).await.unwrap();
        channel(&mut c, LF, 0, true);
        r.set_sleep(warm, &mut Delayer).await.unwrap();
        ok(c.set_sleep_mode(
            &sys::lr20xx_system_sleep_cfg_t {
                is_ram_retention_enabled: warm,
                is_clk_32k_enabled: false,
            },
            0,
        ));
        r.ensure_ready(RadioMode::Sleep).await.unwrap();
        ok(c.wakeup());
        // GPIO-only in the reference. Our SpiDevice holds NSS without clocks.
        c.inner.wake = 1;
        r.set_standby().await.unwrap();
        standby(&mut c);
        r.set_channel(LF).await.unwrap();
        channel(&mut c, LF, 0, !warm);
        compare(&r, &c);
    }
}

fn rx_setup(c: &mut Reference, n: u8) {
    ok(c.set_rx_timeout_stop_event(true));
    ok(c.lora_configure_timeout_by_number_of_symbols(n));
    ok(c.fifo_clear_rx());
    ok(c.clear_irq_status(u32::MAX));
}

#[tokio::test]
async fn simo_workaround_and_path_changes() {
    // SWL2001's ral_lr20xx_init sets 2.8 MHz unconditionally. Datasheet
    // section 22.6 and Semtech USP v1.0.0 select timing and frequency
    // from ADC decimation and path. Reissue the requested Hz directly,
    // avoiding a lossy conversion back from the PLL register.
    for (dec, path, rise, fall, freq) in [
        (0, 0, 15, 15, 2800000),
        (1, 0, 11, 13, 4300000),
        (2, 0, 11, 13, 2800000),
        (3, 0, 15, 15, 2800000),
        (5, 0, 15, 15, 2800000),
        (2, 1, 15, 15, 2800000),
    ] {
        let (mut r, mut c) = pair(&[&[0, 0, dec, 0], &[0, 0, 0, path]]);
        r.config.use_dcdc = true;
        let hz = if path == 1 { HF } else { LF };
        r.set_channel(hz).await.unwrap();
        r.do_rx(RxMode::Continuous).await.unwrap();
        channel(&mut c, hz, path.into(), true);
        let mut reg = 0;
        ok(c.read_register(0xf40200, &mut reg));
        assert_eq!(reg, u32::from(dec) << 8);
        ok(c.read_register(0xf40430, &mut reg));
        assert_eq!(reg, u32::from(path));
        ok(c.write_regmem32_mask(0xf20024, 15 << 20, rise << 20));
        ok(c.write_regmem32_mask(0xf20024, 15 << 16, fall << 16));
        ok(c.write_register(0x80004c, (freq as f32 * 1.048576) as u32));
        ok(c.set_rf_freq(hz));
        rx_setup(&mut c, 0);
        ok(c.set_rx_with_timeout_in_rtc_step(0xffffff));
        compare(&r, &c);
    }
}

#[tokio::test]
async fn rx_timer_modes() {
    let (mut r, mut c) = pair(&[]);
    for symbols in [1, 8, 127, 255] {
        r.do_rx(RxMode::Single(symbols)).await.unwrap();
        rx_setup(&mut c, symbols as u8);
        ok(c.set_rx(0));
    }
    for ms in [1, 30, 1000, 131072, 511999] {
        r.do_rx(RxMode::SingleMs(ms)).await.unwrap();
        rx_setup(&mut c, 0);
        ok(c.set_rx(ms));
    }
    r.do_rx(RxMode::Continuous).await.unwrap();
    rx_setup(&mut c, 0);
    ok(c.set_rx_with_timeout_in_rtc_step(0xffffff));
    r.do_rx(RxMode::DutyCycle(DutyCycleParams {
        rx_time: 0x123456,
        sleep_time: 0xabcdee,
    }))
    .await
    .unwrap();
    rx_setup(&mut c, 0);
    ok(c.set_rx_duty_cycle_with_timing_in_rtc_step(0x123456, 0xabcdee, 0));
    compare(&r, &c);
}

#[tokio::test]
async fn invalid_timeouts() {
    let (mut r, c) = pair(&[]);
    for mode in [
        RxMode::Single(256),
        RxMode::SingleMs(0),
        RxMode::SingleMs(512000),
        RxMode::SingleMs(u32::MAX),
        RxMode::DutyCycle(DutyCycleParams {
            rx_time: 1,
            sleep_time: 1 << 24,
        }),
    ] {
        assert_eq!(r.do_rx(mode).await, Err(RadioError::InvalidConfiguration));
    }
    compare(&r, &c);
}

#[tokio::test]
async fn tx_fifo_and_start() {
    let (mut r, mut c) = pair(&[]);
    for n in [0, 1, 128, 255] {
        let payload: Vec<u8> = (0..n).collect();
        r.set_payload(&payload).await.unwrap();
        r.do_tx().await.unwrap();
        ok(c.fifo_clear_tx());
        ok(c.fifo_write_tx(&payload));
        ok(c.clear_irq_status(u32::MAX));
        ok(c.set_tx(0));
        compare(&r, &c);
    }
    assert_eq!(
        r.set_payload(&[0; 256]).await,
        Err(RadioError::PayloadSizeUnexpected(256))
    );
    r.set_tx_continuous_wave_mode().await.unwrap();
    ok(c.set_tx_test_mode(sys::lr20xx_radio_common_tx_test_mode_t_LR20XX_RADIO_COMMON_TX_TEST_MODE_CONTINUOUS_WAVE));
    compare(&r, &c);
}

#[tokio::test]
async fn rx_fifo_direct_reads() {
    for n in [0u8, 1, 17, 255] {
        let payload: Vec<_> = (0..n).collect();
        let (mut r, mut c) = pair(&[&[0, n]]);
        if n != 0 {
            r.intf.spi.replies.push_back(payload.clone());
            c.inner.replies.push_back(payload);
        }
        let p = r
            .create_packet_params(8, false, 0, true, false, &modulation(&r, LF))
            .unwrap();
        let mut buf = [0x5a; 256];
        let mut expected = buf;
        let mut size = 0;
        ok(c.get_rx_packet_length(&mut size));
        if size != 0 {
            ok(c.fifo_read_rx(&mut expected[..size as usize]));
        }
        assert_eq!(u16::from(r.get_rx_payload(&p, &mut buf).await.unwrap()), size);
        assert_eq!(buf, expected);
        compare(&r, &c);
    }
}

#[tokio::test]
async fn rx_length_checks_before_fifo_access() {
    for (len, cap) in [(17u16, 16), (256, 300), (0x102, 300)] {
        let (mut r, mut c) = pair(&[&len.to_be_bytes()]);
        let p = r
            .create_packet_params(8, false, 255, true, false, &modulation(&r, LF))
            .unwrap();
        assert_eq!(
            r.get_rx_payload(&p, &mut vec![0; cap]).await,
            Err(RadioError::PayloadSizeMismatch(len.into(), cap.min(255)))
        );
        ok(c.get_rx_packet_length(&mut 0));
        ok(c.fifo_clear_rx());
        compare(&r, &c);
    }
}

#[tokio::test]
async fn packet_and_instantaneous_status() {
    for raw in [0, 1, 127, 128, 255] {
        for flags in 0..4 {
            let (mut r, mut c) = pair(&[&[0x11, 9, raw, 91, 55, flags], &[raw, flags]]);
            let mut status = empty_status();
            ok(c.lora_get_packet_status(&mut status));
            let packet = r.get_rx_packet_status().await.unwrap();
            assert_eq!(packet.snr.quarter_db(), i16::from(status.snr_pkt_raw));
            assert_eq!(
                packet.rssi.quarter_dbm(),
                4 * status.rssi_pkt_in_dbm - 2 * i16::from(status.rssi_pkt_half_dbm_count)
            );
            let mut dbm = 0;
            ok(c.get_rssi_inst(&mut dbm, &mut 0));
            assert_eq!(r.get_rssi().await.unwrap(), dbm);
            compare(&r, &c);
        }
    }
}

const FAULTS: u32 = LR20XX_SYSTEM_IRQ_ERROR as u32 | LR20XX_SYSTEM_IRQ_CMD_ERROR as u32;
const TX_DONE: u32 = LR20XX_SYSTEM_IRQ_TX_DONE as u32;
const RX_DONE: u32 = LR20XX_SYSTEM_IRQ_RX_DONE as u32;
const TIMEOUT: u32 = LR20XX_SYSTEM_IRQ_TIMEOUT as u32;
const PREAMBLE: u32 = LR20XX_SYSTEM_IRQ_PREAMBLE_DETECTED as u32;
const HEADER: u32 = LR20XX_SYSTEM_IRQ_LORA_HEADER_ERROR as u32;
const CRC: u32 = LR20XX_SYSTEM_IRQ_CRC_ERROR as u32;
const LENGTH: u32 = LR20XX_SYSTEM_IRQ_LEN_ERROR as u32;
const CAD: u32 = LR20XX_SYSTEM_IRQ_CAD_DONE as u32;
const DETECTED: u32 = LR20XX_SYSTEM_IRQ_CAD_DETECTED as u32;

#[tokio::test]
async fn irq_routing() {
    use RadioMode::*;
    let (mut r, mut c) = pair(&[]);
    for (mode, bits) in [
        (Some(Transmit), FAULTS | TX_DONE | TIMEOUT),
        (
            Some(Receive(RxMode::Continuous)),
            FAULTS | PREAMBLE | RX_DONE | CRC | HEADER | LENGTH | TIMEOUT,
        ),
        (Some(ChannelActivityDetection), FAULTS | CAD | DETECTED),
        (Some(Sleep), 0),
        (Some(Standby), 0),
        (Some(Listen), 0),
        (Some(FrequencySynthesis), 0),
        (None, 0),
    ] {
        r.set_irq_params(mode).await.unwrap();
        ok(c.set_dio_irq_cfg(LR20XX_SYSTEM_DIO_7, bits));
        compare(&r, &c);
    }
}

#[tokio::test]
async fn peek_and_atomic_irq_decode() {
    use IrqState::*;
    use RadioMode::*;
    let rx = Receive(RxMode::Single(8));
    for (mode, bits, result) in [
        (rx, PREAMBLE, Ok(Some(PreambleReceived))),
        (rx, PREAMBLE | RX_DONE, Ok(Some(Done))),
        (rx, CRC | RX_DONE, Err(RadioError::CrcError)),
        (rx, HEADER, Err(RadioError::HeaderError)),
        (rx, LENGTH, Err(RadioError::HeaderError)),
        (rx, TIMEOUT | PREAMBLE, Err(RadioError::ReceiveTimeout)),
        (rx, TX_DONE, Ok(None)),
        (Transmit, TX_DONE, Ok(Some(Done))),
        (Transmit, TIMEOUT, Err(RadioError::TransmitTimeout)),
        (Transmit, 0, Ok(None)),
        (ChannelActivityDetection, DETECTED, Ok(None)),
        (ChannelActivityDetection, CAD | DETECTED, Ok(Some(CadDetected))),
        (ChannelActivityDetection, CAD, Ok(Some(Done))),
        (Standby, TX_DONE | RX_DONE | CAD, Ok(None)),
        (
            Transmit,
            LR20XX_SYSTEM_IRQ_CMD_ERROR as u32,
            Err(RadioError::InvalidConfiguration),
        ),
    ] {
        let [a, b, c, d] = bits.to_be_bytes();
        let (mut r, mut reference) = pair(&[&[5, 0x12, a, b, c, d], &[a, b, c, d]]);
        let mut mask = 0;
        ok(reference.get_irq_status(&mut mask));
        assert_eq!(mask, bits);
        assert!(r.get_irq_state(mode).await == result, "peek {bits:x}");
        ok(reference.get_and_clear_irq_status(&mut mask));
        assert_eq!(mask, bits);
        assert!(r.process_irq_event(mode, true).await == result, "clear {bits:x}");
        compare(&r, &reference);
    }
}

#[tokio::test]
async fn cad_thresholds() {
    use SpreadingFactor::*;
    for (sf, peak) in [
        (_5, 51),
        (_6, 51),
        (_7, 51),
        (_8, 54),
        (_9, 56),
        (_10, 60),
        (_11, 60),
        (_12, 64),
    ] {
        let (mut r, mut c) = pair(&[]);
        let m = r
            .create_modulation_params(sf, Bandwidth::_125KHz, CodingRate::_4_5, LF)
            .unwrap();
        r.do_cad(&m).await.unwrap();
        ok(c.lora_configure_cad_params(&sys::lr20xx_radio_lora_cad_params_t {
            cad_symb_nb: 4,
            pnr_delta: 0,
            cad_exit_mode: 0,
            cad_timeout_in_pll_step: 0,
            cad_detect_peak: peak,
        }));
        ok(c.clear_irq_status(u32::MAX));
        ok(c.lora_set_cad());
        compare(&r, &c);
    }
}

mod emulator;

#[tokio::test]
async fn clear_corrupt_continuous_payload_only_on_acknowledgment() {
    let flags = (CRC | RX_DONE).to_be_bytes();
    let (mut r, mut c) = pair(&[&flags]);
    assert!(matches!(
        r.process_irq_event(RadioMode::Receive(RxMode::Continuous), true).await,
        Err(RadioError::CrcError)
    ));
    ok(c.get_and_clear_irq_status(&mut 0));
    ok(c.fifo_clear_rx());
    compare(&r, &c);
}

#[tokio::test]
async fn complete_tx_then_rx_command_stream() {
    let (r, mut c) = pair(&[
        &[0, 0],
        &TX_DONE.to_be_bytes(),
        &PREAMBLE.to_be_bytes(),
        &RX_DONE.to_be_bytes(),
        &[0, 3],
        b"ack",
        &[0x11, 3, 8, 80, 84, 0],
    ]);
    let m = modulation(&r, LF);
    let mut l = LoRa::new(r, true, Delayer).await.unwrap();
    let mut tx = l.create_tx_packet_params(8, false, true, false, &m).unwrap();
    l.prepare_for_tx(&m, &mut tx, 14, b"ping").await.unwrap();
    l.tx().await.unwrap();
    let rx = l.create_rx_packet_params(8, false, 255, true, true, &m).unwrap();
    l.prepare_for_rx(RxMode::Single(8), &m, &rx).await.unwrap();
    let mut buf = [0; 3];
    let (len, status) = l.rx(&rx, &mut buf).await.unwrap();
    assert_eq!(&buf, b"ack");
    assert_eq!(len, 3);
    assert_eq!(status.rssi.dbm(), -80);

    cold(&mut c);
    ok(
        c.calibrate_front_end(&[sys::lr20xx_radio_common_front_end_calibration_value_t {
            rx_path: 0,
            frequency_in_hertz: LF,
        }]),
    );
    let modulation = sys::lr20xx_radio_lora_mod_params_t {
        sf: 7,
        bw: sys::lr20xx_radio_lora_bw_t_LR20XX_RADIO_LORA_BW_125,
        cr: 1,
        ppm: 0,
    };
    let mut packet = sys::lr20xx_radio_lora_pkt_params_t {
        preamble_len_in_symb: 8,
        pkt_mode: 0,
        pld_len_in_bytes: 4,
        crc: 1,
        iq: 0,
    };
    ok(c.lora_set_modulation_params(&modulation));
    power(&mut c, false, 14);
    ok(c.lora_set_packet_params(&packet));
    channel(&mut c, LF, 0, false);
    ok(c.fifo_clear_tx());
    ok(c.fifo_write_tx(b"ping"));
    ok(c.set_dio_irq_cfg(LR20XX_SYSTEM_DIO_7, FAULTS | TX_DONE | TIMEOUT));
    ok(c.clear_irq_status(u32::MAX));
    ok(c.set_tx(0));
    ok(c.get_and_clear_irq_status(&mut 0));

    packet.iq = 1;
    packet.pld_len_in_bytes = 255;
    ok(c.lora_set_modulation_params(&modulation));
    ok(c.lora_set_packet_params(&packet));
    channel(&mut c, LF, 0, false);
    ok(c.set_dio_irq_cfg(
        LR20XX_SYSTEM_DIO_7,
        FAULTS | PREAMBLE | RX_DONE | CRC | HEADER | LENGTH | TIMEOUT,
    ));
    rx_setup(&mut c, 8);
    ok(c.set_rx(0));
    ok(c.get_and_clear_irq_status(&mut 0));
    ok(c.get_and_clear_irq_status(&mut 0));
    ok(c.get_rx_packet_length(&mut 0));
    ok(c.fifo_read_rx(&mut [0; 3]));
    ok(c.lora_get_packet_status(&mut empty_status()));
    compare(&l.radio_kind, &c);
}

fn empty_status() -> sys::lr20xx_radio_lora_packet_status_t {
    sys::lr20xx_radio_lora_packet_status_t {
        packet_length_bytes: 0,
        crc: 0,
        cr: 0,
        detector: 0,
        rssi_pkt_in_dbm: 0,
        rssi_pkt_half_dbm_count: 0,
        snr_pkt_raw: 0,
        rssi_signal_pkt_in_dbm: 0,
        rssi_signal_pkt_half_dbm_count: 0,
    }
}

#[tokio::test]
async fn read_and_clear_system_errors_on_irq() {
    let irq = (LR20XX_SYSTEM_IRQ_ERROR as u32).to_be_bytes();
    let (mut r, mut c) = pair(&[&irq, &[0, 4]]);
    assert!(matches!(
        r.process_irq_event(RadioMode::Transmit, true).await,
        Err(RadioError::InvalidConfiguration)
    ));
    ok(c.get_and_clear_irq_status(&mut 0));
    ok(c.get_errors(&mut 0));
    ok(c.clear_errors());
    compare(&r, &c);
}
