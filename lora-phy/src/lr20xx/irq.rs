use super::{IrqState, RadioError, RadioMode};
const PREAMBLE: u32 = 1 << 5;
const CAD_DETECTED: u32 = 1 << 7;
const HEADER_ERROR: u32 = 1 << 9;
pub(super) const ERROR: u32 = 1 << 16;
const CMD_ERROR: u32 = 1 << 17;
const FAULTS: u32 = ERROR | CMD_ERROR;
const RX_DONE: u32 = 1 << 18;
const TX_DONE: u32 = 1 << 19;
const CAD_DONE: u32 = 1 << 20;
const TIMEOUT: u32 = 1 << 21;
const CRC_ERROR: u32 = 1 << 22;
const LENGTH_ERROR: u32 = 1 << 23;

pub(super) fn mask(mode: Option<RadioMode>) -> u32 {
    match mode {
        Some(RadioMode::Transmit) => FAULTS | TX_DONE | TIMEOUT,
        Some(RadioMode::Receive(_)) => FAULTS | PREAMBLE | RX_DONE | TIMEOUT | CRC_ERROR | HEADER_ERROR | LENGTH_ERROR,
        Some(RadioMode::ChannelActivityDetection) => FAULTS | CAD_DONE | CAD_DETECTED,
        _ => 0,
    }
}

pub(super) fn decode(mode: RadioMode, flags: u32) -> Result<Option<IrqState>, RadioError> {
    use RadioMode::*;
    let has = |mask| flags & mask != 0;
    Ok(match mode {
        Transmit | Receive(_) | ChannelActivityDetection if has(FAULTS) => {
            return Err(RadioError::InvalidConfiguration);
        }
        Receive(_) if has(CRC_ERROR) => return Err(RadioError::CrcError),
        Receive(_) if has(HEADER_ERROR | LENGTH_ERROR) => return Err(RadioError::HeaderError),
        Receive(_) if has(RX_DONE) => Some(IrqState::Done),
        Receive(_) if has(TIMEOUT) => return Err(RadioError::ReceiveTimeout),
        Receive(_) if has(PREAMBLE) => Some(IrqState::PreambleReceived),
        Transmit if has(TX_DONE) => Some(IrqState::Done),
        Transmit if has(TIMEOUT) => return Err(RadioError::TransmitTimeout),
        ChannelActivityDetection if has(CAD_DONE) && has(CAD_DETECTED) => Some(IrqState::CadDetected),
        ChannelActivityDetection if has(CAD_DONE) => Some(IrqState::Done),
        _ => None,
    })
}
