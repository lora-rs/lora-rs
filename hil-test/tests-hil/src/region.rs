//! What the network side has to know about a LoRaWAN region (RP002) to answer
//! a DUT: where the receive windows are and how the bench gateway listens.

use lora_modulation::{Bandwidth, SpreadingFactor};
use lorawan::parser::{CfList, Frequency};
use lorawan::types::ChannelMask;
use semtech_udp::DataRate;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    Us915,
    Eu868,
}

/// The channels every EU868 device joins on.
pub const EU868_DEFAULT_CHANNELS: [u32; 3] = [868_100_000, 868_300_000, 868_500_000];

/// The other five channels the EU868 bench gateway listens on, handed out in
/// a CFList or one at a time with NewChannelReq.
pub const EU868_EXTRA_CHANNELS: [u32; 5] =
    [867_100_000, 867_300_000, 867_500_000, 867_700_000, 867_900_000];

impl Region {
    /// RX2 datarate a device assumes until told otherwise.
    pub fn default_rx2_dr(self) -> u8 {
        match self {
            Region::Us915 => 8,
            Region::Eu868 => 0,
        }
    }

    /// The CFList needed to keep a joined device on channels the bench
    /// gateway hears. EU868 devices only ever start on such channels.
    pub fn default_cf_list(self) -> Option<CfList> {
        match self {
            // Subband 2 (ch 8-15) and its 500 kHz partner ch 65.
            Region::Us915 => Some(CfList::FixedChannel(ChannelMask::new_from_raw(&[
                0x00, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02,
            ]))),
            Region::Eu868 => None,
        }
    }

    /// Gateway TX power for downlinks, in dBm.
    pub fn downlink_power(self) -> u64 {
        match self {
            Region::Us915 => 27,
            Region::Eu868 => 14,
        }
    }

    /// RX1 frequency and datarate for an uplink, or `None` if the uplink is
    /// not on a channel and datarate of this region.
    pub fn rx1(self, freq_hz: u32, uplink: DataRate, dr_offset: u8) -> Option<(u32, DataRate)> {
        let up = self.uplink_dr(uplink)?;
        match self {
            Region::Us915 => {
                let channel = us915_uplink_channel(freq_hz, uplink.bandwidth())?;
                let dr = (10 + up).saturating_sub(dr_offset).clamp(8, 13);
                Some((923_300_000 + 600_000 * (channel % 8), self.downlink_datarate(dr)?))
            }
            Region::Eu868 => {
                (863_000_000..870_000_000).contains(&freq_hz).then_some(())?;
                Some((freq_hz, self.downlink_datarate(up.saturating_sub(dr_offset))?))
            }
        }
    }

    /// RX2 frequency and datarate for an RX2 DR index.
    pub fn rx2(self, dr: u8) -> Option<(u32, DataRate)> {
        let freq_hz = match self {
            Region::Us915 => 923_300_000,
            Region::Eu868 => 869_525_000,
        };
        Some((freq_hz, self.downlink_datarate(dr)?))
    }

    /// Uplink DR index of a LoRa modulation.
    pub fn uplink_dr(self, datarate: DataRate) -> Option<u8> {
        use {Bandwidth as Bw, SpreadingFactor as Sf};
        match (self, datarate.bandwidth(), datarate.spreading_factor()) {
            (Region::Us915, Bw::_125KHz, Sf::_10) => Some(0),
            (Region::Us915, Bw::_125KHz, Sf::_9) => Some(1),
            (Region::Us915, Bw::_125KHz, Sf::_8) => Some(2),
            (Region::Us915, Bw::_125KHz, Sf::_7) => Some(3),
            (Region::Us915, Bw::_500KHz, Sf::_8) => Some(4),
            (Region::Eu868, Bw::_125KHz, Sf::_12) => Some(0),
            (Region::Eu868, Bw::_125KHz, Sf::_11) => Some(1),
            (Region::Eu868, Bw::_125KHz, Sf::_10) => Some(2),
            (Region::Eu868, Bw::_125KHz, Sf::_9) => Some(3),
            (Region::Eu868, Bw::_125KHz, Sf::_8) => Some(4),
            (Region::Eu868, Bw::_125KHz, Sf::_7) => Some(5),
            (Region::Eu868, Bw::_250KHz, Sf::_7) => Some(6),
            _ => None,
        }
    }

    /// LoRa modulation of a downlink DR index.
    pub fn downlink_datarate(self, dr: u8) -> Option<DataRate> {
        use {Bandwidth as Bw, SpreadingFactor as Sf};
        let (sf, bw) = match (self, dr) {
            (Region::Us915, 8) => (Sf::_12, Bw::_500KHz),
            (Region::Us915, 9) => (Sf::_11, Bw::_500KHz),
            (Region::Us915, 10) => (Sf::_10, Bw::_500KHz),
            (Region::Us915, 11) => (Sf::_9, Bw::_500KHz),
            (Region::Us915, 12) => (Sf::_8, Bw::_500KHz),
            (Region::Us915, 13) => (Sf::_7, Bw::_500KHz),
            (Region::Eu868, 0) => (Sf::_12, Bw::_125KHz),
            (Region::Eu868, 1) => (Sf::_11, Bw::_125KHz),
            (Region::Eu868, 2) => (Sf::_10, Bw::_125KHz),
            (Region::Eu868, 3) => (Sf::_9, Bw::_125KHz),
            (Region::Eu868, 4) => (Sf::_8, Bw::_125KHz),
            (Region::Eu868, 5) => (Sf::_7, Bw::_125KHz),
            (Region::Eu868, 6) => (Sf::_7, Bw::_250KHz),
            _ => return None,
        };
        Some(DataRate::new(sf, bw))
    }
}

/// The CFList announcing [`EU868_EXTRA_CHANNELS`].
pub fn eu868_cf_list() -> CfList {
    CfList::DynamicChannel(EU868_EXTRA_CHANNELS.map(Frequency::from_hz))
}

fn us915_uplink_channel(freq_hz: u32, bw: Bandwidth) -> Option<u32> {
    let (first, base_hz, spacing_hz, count) = match bw {
        Bandwidth::_125KHz => (0, 902_300_000, 200_000, 64),
        Bandwidth::_500KHz => (64, 903_000_000, 1_600_000, 8),
        _ => return None,
    };
    let offset = freq_hz.checked_sub(base_hz)?;
    let index = offset / spacing_hz;
    (offset % spacing_hz == 0 && index < count).then_some(first + index)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dr(sf: SpreadingFactor, bw: Bandwidth) -> DataRate {
        DataRate::new(sf, bw)
    }

    #[test]
    fn us915_rx1_maps_channel_and_clamps_the_offset() {
        let up = dr(SpreadingFactor::_10, Bandwidth::_125KHz); // DR0
        let rx1 = |freq_hz, offset| Region::Us915.rx1(freq_hz, up, offset).unwrap();
        let bw500 = |sf| dr(sf, Bandwidth::_500KHz);
        // Channel 8 -> downlink channel 0, channel 15 -> downlink channel 7.
        assert_eq!(rx1(903_900_000, 0), (923_300_000, bw500(SpreadingFactor::_10)));
        assert_eq!(rx1(905_300_000, 0), (927_500_000, bw500(SpreadingFactor::_10)));
        assert_eq!(rx1(903_900_000, 2).1, bw500(SpreadingFactor::_12));
        assert_eq!(rx1(903_900_000, 3).1, bw500(SpreadingFactor::_12));
        // Channel 65 -> downlink channel 1.
        let up = dr(SpreadingFactor::_8, Bandwidth::_500KHz);
        assert_eq!(Region::Us915.rx1(904_600_000, up, 0).unwrap().0, 923_900_000);
        // Off the channel grid.
        assert_eq!(Region::Us915.rx1(903_950_000, up, 0), None);
    }

    #[test]
    fn eu868_rx1_reuses_the_uplink_channel_and_floors_the_offset() {
        let up = dr(SpreadingFactor::_7, Bandwidth::_125KHz); // DR5
        let bw125 = |sf| dr(sf, Bandwidth::_125KHz);
        let rx1 = |up, offset| Region::Eu868.rx1(868_300_000, up, offset).unwrap();
        assert_eq!(rx1(up, 0), (868_300_000, up));
        assert_eq!(rx1(up, 2).1, bw125(SpreadingFactor::_9));
        assert_eq!(rx1(bw125(SpreadingFactor::_11), 5).1, bw125(SpreadingFactor::_12));
        assert_eq!(Region::Eu868.rx1(903_900_000, up, 0), None);
    }

    #[test]
    fn rx2_defaults() {
        assert_eq!(
            Region::Us915.rx2(Region::Us915.default_rx2_dr()),
            Some((923_300_000, dr(SpreadingFactor::_12, Bandwidth::_500KHz)))
        );
        assert_eq!(
            Region::Eu868.rx2(Region::Eu868.default_rx2_dr()),
            Some((869_525_000, dr(SpreadingFactor::_12, Bandwidth::_125KHz)))
        );
    }
}
