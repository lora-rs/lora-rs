use super::*;
use crate::test_fixtures::SpiError;
use std::{collections::VecDeque, vec::Vec};

/// One frame per NSS assertion. Keep the read length separate from MOSI
/// so a FIFO read cannot accidentally compare equal to a split response.
#[derive(Clone, Default, Debug, PartialEq)]
pub(super) struct Bus {
    pub frames: Vec<(Vec<u8>, usize)>,
    pub replies: VecDeque<Vec<u8>>,
    pub wake: usize,
    pub status: Option<u8>,
}

impl Bus {
    fn record(&mut self, ops: &mut [Operation<'_, u8>]) {
        let mut bytes = vec![];
        let mut count = 0;
        for op in ops {
            match op {
                Operation::Write(b) => {
                    assert_eq!(count, 0);
                    bytes.extend_from_slice(b);
                }
                Operation::TransferInPlace(b) if b.len() == 2 => {
                    bytes.extend_from_slice(b);
                    b.copy_from_slice(&[self.status.unwrap_or(6), 0x12]);
                }
                Operation::TransferInPlace(b) => {
                    assert_eq!(**b, [0; 6]);
                    count += b.len();
                    b.copy_from_slice(&self.replies.pop_front().expect("unprimed direct read"));
                }
                Operation::Read(b) => {
                    count += b.len();
                    b.copy_from_slice(&self.replies.pop_front().expect("unprimed response"));
                }
                Operation::DelayNs(1_000_000) => {
                    self.wake += 1;
                    return;
                }
                _ => panic!("unexpected SPI operation"),
            }
        }
        self.frames.push((bytes, count));
    }
}

impl embedded_hal::spi::ErrorType for Bus {
    type Error = SpiError;
}
impl embedded_hal::spi::SpiDevice for Bus {
    fn transaction(&mut self, ops: &mut [Operation<'_, u8>]) -> Result<(), SpiError> {
        self.record(ops);
        Ok(())
    }
}
impl SpiDevice for Bus {
    async fn transaction(&mut self, ops: &mut [Operation<'_, u8>]) -> Result<(), SpiError> {
        self.record(ops);
        Ok(())
    }
}
