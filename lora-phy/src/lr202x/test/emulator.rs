//! Transaction-level LR2021 model. IRQs become visible only through the
//! configured DIO mask. A missing BUSY wait fails on the next bus access.
use super::*;
use crate::test_fixtures::SpiError;
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
struct State {
    sleeping: bool,
    busy: bool,
    response: Option<Vec<u8>>,
    mask: u32,
    irq: u32,
    sync: Option<u8>,
    rx: bool,
    tx_fifo: Vec<u8>,
    rx_fifo: Vec<u8>,
    sent: Vec<Vec<u8>>,
    cad_busy: bool,
    resets: usize,
    wakes: usize,
    calibrations: usize,
    switch: Option<bool>,
}

#[derive(Clone, Default)]
struct Chip(Rc<RefCell<State>>);

impl Chip {
    async fn start(&self) -> LoRa<Lr202x<Self, Self>, Delayer> {
        let config = Config {
            use_dcdc: false,
            tcxo: None,
            irq_dio: 7,
            rf_switches: &[],
        };
        LoRa::new(Lr202x::new(self.clone(), self.clone(), config), true, Delayer)
            .await
            .unwrap()
    }

    fn inject(&self, payload: &[u8], irq: u32) {
        let mut s = self.0.borrow_mut();
        assert!(s.rx);
        s.rx_fifo.extend_from_slice(payload);
        s.irq |= irq;
    }
}

impl InterfaceVariant for Chip {
    async fn reset(&mut self, _: &mut impl DelayNs) -> Result<(), RadioError> {
        let mut s = self.0.borrow_mut();
        *s = State {
            busy: true,
            resets: s.resets + 1,
            ..State::default()
        };
        Ok(())
    }
    async fn wait_on_busy(&mut self) -> Result<(), RadioError> {
        let mut s = self.0.borrow_mut();
        assert!(!s.sleeping, "BUSY stays asserted until NSS wake");
        s.busy = false;
        Ok(())
    }
    async fn await_irq(&mut self) -> Result<(), RadioError> {
        let s = self.0.borrow();
        assert_ne!(s.mask & s.irq, 0, "waiting for an unasserted DIO");
        Ok(())
    }
    async fn enable_rf_switch_rx(&mut self) -> Result<(), RadioError> {
        self.0.borrow_mut().switch = Some(false);
        Ok(())
    }
    async fn enable_rf_switch_tx(&mut self) -> Result<(), RadioError> {
        self.0.borrow_mut().switch = Some(true);
        Ok(())
    }
    async fn disable_rf_switch(&mut self) -> Result<(), RadioError> {
        self.0.borrow_mut().switch = None;
        Ok(())
    }
}

impl embedded_hal::spi::ErrorType for Chip {
    type Error = SpiError;
}
impl SpiDevice for Chip {
    async fn transaction(&mut self, ops: &mut [Operation<'_, u8>]) -> Result<(), SpiError> {
        let mut s = self.0.borrow_mut();
        if s.sleeping {
            assert!(matches!(ops, [Operation::DelayNs(1_000_000)]));
            s.sleeping = false;
            s.wakes += 1;
            return Ok(());
        }
        assert!(!s.busy);
        s.busy = true;
        if let Some(reply) = s.response.take() {
            let [Operation::TransferInPlace(status), Operation::Read(data)] = ops else {
                panic!("missing response phase")
            };
            status.copy_from_slice(&[6, 1]);
            data.copy_from_slice(&reply);
            return Ok(());
        }
        match ops {
            [Operation::Write([0, 1]), Operation::Read(buf)] => {
                buf.copy_from_slice(&s.rx_fifo);
                s.rx_fifo.clear();
            }
            [Operation::TransferInPlace(buf)] => {
                buf[..2].copy_from_slice(&[5, 4]);
                buf[2..].copy_from_slice(&s.irq.to_be_bytes());
            }
            _ => {
                let mut cmd = Vec::new();
                for op in ops {
                    let Operation::Write(b) = op else {
                        panic!("expected write")
                    };
                    cmd.extend_from_slice(b);
                }
                match cmd.as_slice() {
                    [1, 0x28, 0] => {
                        s.rx = false;
                        assert_eq!(s.switch, None);
                    }
                    [1, 0x27, retention, ..] => {
                        s.sleeping = true;
                        s.rx = false;
                        assert_eq!(s.switch, None);
                        if *retention == 0 {
                            s.sync = None;
                            s.mask = 0;
                        }
                    }
                    [1, 0x10] => s.response = Some(vec![0; 2]),
                    [1, 0x23, ..] => s.calibrations += 1,
                    [1, 0x15, 7, a, b, c, d] => s.mask = u32::from_be_bytes([*a, *b, *c, *d]),
                    [1, 0x16, a, b, c, d] => s.irq &= !u32::from_be_bytes([*a, *b, *c, *d]),
                    [1, 0x17] => {
                        s.response = Some(s.irq.to_be_bytes().to_vec());
                        s.irq = 0;
                    }
                    [1, 0x1e] => s.rx_fifo.clear(),
                    [1, 0x1f] => s.tx_fifo.clear(),
                    [0, 2, data @ ..] => s.tx_fifo.extend_from_slice(data),
                    [2, 0x23, w] => s.sync = Some(*w),
                    [2, 0x0d, ..] => {
                        assert_eq!(s.switch, Some(true));
                        assert_eq!(s.sync, Some(0x34));
                        let pkt = core::mem::take(&mut s.tx_fifo);
                        s.sent.push(pkt);
                        s.irq |= TX_DONE;
                    }
                    [2, 0x0c, ..] => {
                        assert_eq!(s.switch, Some(false));
                        assert!(s.sync.is_some());
                        s.rx = true;
                    }
                    [2, 0x12] => s.response = Some((s.rx_fifo.len() as u16).to_be_bytes().to_vec()),
                    [2, 0x2a] => s.response = Some(vec![1, 3, 0xf9, 91, 80, 2]),
                    [2, 0x28] => {
                        assert_eq!(s.switch, Some(false));
                        s.irq = CAD | if s.cad_busy { DETECTED } else { 0 };
                    }
                    [1, 0x12 | 0x18 | 0x21, ..] | [2, 0..=3 | 7 | 9 | 0x20..=0x22 | 0x27, ..] => (),
                    _ => panic!("unexpected command {cmd:x?}"),
                }
            }
        }
        Ok(())
    }
}

#[tokio::test]
async fn tx_rx_and_reset_while_receiving() {
    let chip = Chip::default();
    let mut l = chip.start().await;
    let m = l
        .create_modulation_params(SpreadingFactor::_7, Bandwidth::_125KHz, CodingRate::_4_5, LF)
        .unwrap();
    let mut tx = l.create_tx_packet_params(8, false, true, false, &m).unwrap();
    l.prepare_for_tx(&m, &mut tx, 14, b"abc").await.unwrap();
    l.tx().await.unwrap();
    assert_eq!(chip.0.borrow().switch, None);
    assert_eq!(chip.0.borrow().sent, [b"abc"]);
    let p = l.create_rx_packet_params(8, false, 255, true, false, &m).unwrap();
    l.prepare_for_rx(RxMode::Continuous, &m, &p).await.unwrap();
    l.start_rx().await.unwrap();
    chip.inject(b"xyz", RX_DONE | PREAMBLE);
    l.wait_for_irq().await.unwrap();
    assert!(l.get_irq_state().await.unwrap() == Some(IrqState::Done));
    let mut buf = [0; 3];
    let (n, status) = l.complete_rx(&p, &mut buf).await.unwrap();
    assert_eq!(n, 3);
    assert_eq!(&buf, b"xyz");
    assert_eq!(status.rssi.quarter_dbm(), -366);
    assert_eq!(status.snr.quarter_db(), -7);
    assert_eq!(chip.0.borrow().irq, 0);
    l.init().await.unwrap();
    assert_eq!(chip.0.borrow().resets, 2);
}

#[tokio::test]
async fn warm_cold_and_band_change() {
    let chip = Chip::default();
    let mut l = chip.start().await;
    for (freq, warm, calibrations) in [(LF, true, 1), (LF, true, 1), (HF, true, 2), (HF, false, 3)] {
        l.sleep(warm).await.unwrap();
        let m = l
            .create_modulation_params(SpreadingFactor::_8, Bandwidth::_250KHz, CodingRate::_4_5, freq)
            .unwrap();
        let p = l.create_rx_packet_params(8, false, 255, true, false, &m).unwrap();
        l.prepare_for_rx(RxMode::Single(10), &m, &p).await.unwrap();
        l.start_rx().await.unwrap();
        assert_eq!(chip.0.borrow().calibrations, calibrations);
    }
    assert_eq!(chip.0.borrow().wakes, 4);
}

#[tokio::test]
async fn cad_and_timeout_recovery() {
    let chip = Chip::default();
    let mut l = chip.start().await;
    let m = l
        .create_modulation_params(SpreadingFactor::_12, Bandwidth::_125KHz, CodingRate::_4_5, LF)
        .unwrap();
    let p = l.create_rx_packet_params(8, false, 255, true, true, &m).unwrap();
    l.prepare_for_rx(RxMode::SingleMs(100), &m, &p).await.unwrap();
    l.start_rx().await.unwrap();
    chip.inject(&[], TIMEOUT);
    assert!(matches!(
        l.complete_rx(&p, &mut [0; 16]).await,
        Err(RadioError::ReceiveTimeout)
    ));
    for busy in [true, false] {
        chip.0.borrow_mut().cad_busy = busy;
        l.prepare_for_cad(&m).await.unwrap();
        assert_eq!(l.cad(&m).await.unwrap(), busy);
        assert_eq!(chip.0.borrow().switch, None);
    }
}

#[tokio::test]
async fn crc_failure_does_not_prefix_next_continuous_packet() {
    let chip = Chip::default();
    let mut l = chip.start().await;
    let m = l
        .create_modulation_params(SpreadingFactor::_7, Bandwidth::_125KHz, CodingRate::_4_5, LF)
        .unwrap();
    let p = l.create_rx_packet_params(8, false, 255, true, false, &m).unwrap();
    l.prepare_for_rx(RxMode::Continuous, &m, &p).await.unwrap();
    l.start_rx().await.unwrap();
    chip.inject(b"bad", CRC | RX_DONE);
    let mut buf = [0; 3];
    assert!(matches!(l.complete_rx(&p, &mut buf).await, Err(RadioError::CrcError)));
    chip.inject(b"new", RX_DONE);
    let (len, _) = l.complete_rx(&p, &mut buf).await.unwrap();
    assert_eq!(len, 3);
    assert_eq!(&buf, b"new");
}
