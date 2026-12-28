#![deny(rust_2018_idioms)]
#![cfg_attr(not(test), no_std)]
#![doc = include_str!("../README.md")]

#[cfg_attr(feature = "defmt-03", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Channel width. Lower values increase time on air, but may be able to find clear frequencies.
pub enum Bandwidth {
    _7KHz,
    _10KHz,
    _15KHz,
    _20KHz,
    _31KHz,
    _41KHz,
    _62KHz,
    _125KHz,
    _250KHz,
    _500KHz,
}

impl Bandwidth {
    pub const fn hz(self) -> u32 {
        match self {
            Bandwidth::_7KHz => 7810u32,
            Bandwidth::_10KHz => 10420u32,
            Bandwidth::_15KHz => 15630u32,
            Bandwidth::_20KHz => 20830u32,
            Bandwidth::_31KHz => 31250u32,
            Bandwidth::_41KHz => 41670u32,
            Bandwidth::_62KHz => 62500u32,
            Bandwidth::_125KHz => 125000u32,
            Bandwidth::_250KHz => 250000u32,
            Bandwidth::_500KHz => 500000u32,
        }
    }
}

impl From<Bandwidth> for u32 {
    fn from(value: Bandwidth) -> Self {
        value.hz()
    }
}

#[cfg_attr(feature = "defmt-03", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Controls the chirp rate. Lower values are slower bandwidth (longer time on air), but more robust.
pub enum SpreadingFactor {
    _5,
    _6,
    _7,
    _8,
    _9,
    _10,
    _11,
    _12,
}

impl SpreadingFactor {
    pub const fn factor(self) -> u32 {
        match self {
            SpreadingFactor::_5 => 5,
            SpreadingFactor::_6 => 6,
            SpreadingFactor::_7 => 7,
            SpreadingFactor::_8 => 8,
            SpreadingFactor::_9 => 9,
            SpreadingFactor::_10 => 10,
            SpreadingFactor::_11 => 11,
            SpreadingFactor::_12 => 12,
        }
    }
}

impl From<SpreadingFactor> for u32 {
    fn from(sf: SpreadingFactor) -> Self {
        sf.factor()
    }
}

#[cfg_attr(feature = "defmt-03", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Controls the forward error correction. Higher values are more robust, but reduces the ratio
/// of actual data in transmissions.
pub enum CodingRate {
    _4_5,
    _4_6,
    _4_7,
    _4_8,
}

impl CodingRate {
    pub const fn denom(&self) -> u32 {
        match self {
            CodingRate::_4_5 => 5,
            CodingRate::_4_6 => 6,
            CodingRate::_4_7 => 7,
            CodingRate::_4_8 => 8,
        }
    }
}

/// How a packet is framed at SF6.
///
/// Two generations of transceivers both call a spreading factor "SF6", but
/// frame the packet differently and cannot receive each other. SF5 only exists
/// with the [`Sf6Framing::FineSync`] rules, and SF7 to SF12 are the same
/// everywhere, so this only matters at SF6.
#[cfg_attr(feature = "defmt-03", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sf6Framing {
    /// The rules of SF7 to SF12, as the SX127x transmits it (datasheet
    /// section 4.1.1.7).
    Legacy,
    /// The rules of SF5: a sync word that is 2 symbols longer, and 8 more bits
    /// in the first 8 symbols. This is what the SX126x and the LR11xx transmit.
    FineSync,
}

/// The packet settings that, with the modulation and the payload length, set
/// the time on air.
#[cfg_attr(feature = "defmt-03", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketFormat {
    /// Number of preamble symbols, without the sync word.
    pub preamble: u16,
    /// Whether the packet carries an explicit header.
    pub explicit_header: bool,
    /// Whether the payload is followed by a CRC.
    pub crc: bool,
    /// Framing used at SF6.
    pub sf6: Sf6Framing,
}

impl PacketFormat {
    /// A LoRaWAN uplink: 8 preamble symbols, explicit header, CRC on.
    ///
    /// LoRaWAN does not use SF6 or below, so the framing choice has no effect.
    pub const LORAWAN_UPLINK: Self =
        Self { preamble: 8, explicit_header: true, crc: true, sf6: Sf6Framing::FineSync };
}

/// LoRa modulation parameters barring frequency
#[cfg_attr(feature = "defmt-03", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BaseBandModulationParams {
    pub sf: SpreadingFactor,
    pub bw: Bandwidth,
    pub cr: CodingRate,
    /// low data rate optimization, see SX127x datasheet section 4.1.1.6
    pub ldro: bool,
    /// eagerly pre-calculated symbol duration in microseconds
    t_sym_us: u32,
}

impl BaseBandModulationParams {
    /// Create a set of parameters. Low data rate optimization is derived from
    /// `sf` and `bw`, see [`Self::low_data_rate_optimize`].
    pub const fn new(sf: SpreadingFactor, bw: Bandwidth, cr: CodingRate) -> Self {
        let t_sym_us = 2u32.pow(sf.factor()) * 1_000_000 / bw.hz();
        let ldro = Self::low_data_rate_optimize(sf, bw);
        Self { sf, bw, cr, ldro, t_sym_us }
    }

    /// Whether low data rate optimization (LDRO) is used for the given `sf` and `bw`.
    ///
    /// This is the table Semtech's reference stack uses for all of its LoRa
    /// transceivers (`ral_compute_lora_ldro` in SWL2001). The datasheets describe
    /// it as "symbol duration of 16.38 ms or longer", which is what the 62.5 kHz
    /// to 250 kHz rows follow; the narrower bandwidths turn it on for every SF
    /// instead. Both ends of a link must agree on this bit, so match the reference.
    pub const fn low_data_rate_optimize(sf: SpreadingFactor, bw: Bandwidth) -> bool {
        match bw {
            Bandwidth::_500KHz => false,
            Bandwidth::_250KHz => matches!(sf, SpreadingFactor::_12),
            Bandwidth::_125KHz => matches!(sf, SpreadingFactor::_11 | SpreadingFactor::_12),
            Bandwidth::_62KHz => {
                matches!(sf, SpreadingFactor::_10 | SpreadingFactor::_11 | SpreadingFactor::_12)
            }
            Bandwidth::_41KHz => matches!(
                sf,
                SpreadingFactor::_9
                    | SpreadingFactor::_10
                    | SpreadingFactor::_11
                    | SpreadingFactor::_12
            ),
            Bandwidth::_31KHz
            | Bandwidth::_20KHz
            | Bandwidth::_15KHz
            | Bandwidth::_10KHz
            | Bandwidth::_7KHz => true,
        }
    }

    /// Convert a millisecond duration to symbols, rounding up so the resulting
    /// symbol count never represents less than the requested duration.
    pub const fn delay_in_symbols_ceil(&self, delay_in_ms: u32) -> u16 {
        let delay_us = delay_in_ms as u64 * 1_000;
        let symbols = delay_us.div_ceil(self.t_sym_us as u64);
        if symbols > u16::MAX as u64 {
            u16::MAX
        } else {
            symbols as u16
        }
    }

    /// Duration of one symbol in microseconds.
    pub const fn symbol_duration_us(&self) -> u32 {
        self.t_sym_us
    }

    pub const fn symbols_to_ms(&self, symbols: u32) -> u32 {
        (self.t_sym_us * symbols) / 1_000
    }

    /// Time on air of a packet with a payload of `len` bytes, in microseconds.
    ///
    /// This is the formula of Semtech's reference drivers in SWL2001
    /// (`lr11xx_radio_get_lora_time_on_air_numerator`), with the SX127x
    /// datasheet's rules at SF6 for [`Sf6Framing::Legacy`].
    pub const fn time_on_air_us(&self, packet: &PacketFormat, len: u8) -> u64 {
        let sf = self.sf.factor() as i32;
        let cr = self.cr.denom() as u64;

        let fine_sync = matches!(
            (self.sf, packet.sf6),
            (SpreadingFactor::_5, _) | (SpreadingFactor::_6, Sf6Framing::FineSync)
        );
        let header_bits = if packet.explicit_header {
            20
        } else {
            0
        };
        let crc_bits = if packet.crc {
            16
        } else {
            0
        };
        let bits = 8 * len as i32 + crc_bits - 4 * sf + header_bits;

        // Fine sync makes the sync word 2 symbols longer and fits 8 more bits
        // into the first 8 symbols.
        let (bits, sync_quarter_symb) = if fine_sync {
            (bits, 25)
        } else {
            (bits + 8, 17)
        };
        // LDRO leaves 2 bits less per symbol, at every spreading factor.
        let bits_per_block = if self.ldro {
            4 * (sf - 2)
        } else {
            4 * sf
        };
        // Short payloads fit into the first 8 symbols, `bits` is not positive then.
        let blocks = if bits > 0 {
            (bits as u64).div_ceil(bits_per_block as u64)
        } else {
            0
        };
        let payload_symb_nb = 8 + blocks * cr;

        (4 * packet.preamble as u64 + sync_quarter_symb + 4 * payload_symb_nb)
            * self.t_sym_us as u64
            / 4
    }
}

/// LR-FHSS coding rate
#[cfg_attr(feature = "defmt-03", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LrFhssCodingRate {
    /// Code rate 1/3: 16 info bits per payload hop.
    _1_3,
    /// Code rate 2/3: 32 info bits per payload hop.
    _2_3,
}

/// The modulation of a LoRaWAN datarate.
#[cfg_attr(feature = "defmt-03", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Modulation {
    /// LoRa
    LoRa(BaseBandModulationParams),
    /// FSK (50 kbps, 25 kHz freq deviation, BT 1.0)
    // TODO: add parameters, though LoRaWAN only uses single modulation?
    Fsk,
    /// LR-FHSS, uplink only
    LrFhss(LrFhssCodingRate),
}

impl Modulation {
    /// The LoRa baseband parameters, if this is a LoRa modulation.
    pub const fn lora(&self) -> Option<&BaseBandModulationParams> {
        match self {
            Modulation::LoRa(bb) => Some(bb),
            Modulation::Fsk | Modulation::LrFhss(_) => None,
        }
    }

    /// Time on air of a LoRaWAN frame with the given MAC payload length, in
    /// microseconds.
    ///
    /// LoRa uses [`PacketFormat::LORAWAN_UPLINK`].
    ///
    /// TODO: FSK and LR-FHSS (RP002-1.0.3 Table 110 and Figure 6)
    pub fn time_on_air_us(&self, mac_payload_len: u8) -> u64 {
        match self {
            Modulation::LoRa(bb) => {
                bb.time_on_air_us(&PacketFormat::LORAWAN_UPLINK, mac_payload_len)
            }
            Modulation::Fsk => unimplemented!("FSK time on air"),
            Modulation::LrFhss(_) => unimplemented!("LR-FHSS time on air"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LORAWAN_OVERHEAD: u8 = 13;
    // the shortest t_sym
    const SF5BW500: BaseBandModulationParams =
        BaseBandModulationParams::new(SpreadingFactor::_5, Bandwidth::_500KHz, CodingRate::_4_5);

    // EU868 DR6
    const SF7BW250: BaseBandModulationParams =
        BaseBandModulationParams::new(SpreadingFactor::_7, Bandwidth::_250KHz, CodingRate::_4_5);
    // EU868 DR5
    const SF7BW125: BaseBandModulationParams =
        BaseBandModulationParams::new(SpreadingFactor::_7, Bandwidth::_125KHz, CodingRate::_4_5);
    // EU868 DR4
    const SF8BW125: BaseBandModulationParams =
        BaseBandModulationParams::new(SpreadingFactor::_8, Bandwidth::_125KHz, CodingRate::_4_5);
    // EU868 DR3
    const SF9BW125: BaseBandModulationParams =
        BaseBandModulationParams::new(SpreadingFactor::_9, Bandwidth::_125KHz, CodingRate::_4_5);
    // EU868 DR2
    const SF10BW125: BaseBandModulationParams =
        BaseBandModulationParams::new(SpreadingFactor::_10, Bandwidth::_125KHz, CodingRate::_4_5);
    // EU868 DR1
    const SF11BW125: BaseBandModulationParams =
        BaseBandModulationParams::new(SpreadingFactor::_11, Bandwidth::_125KHz, CodingRate::_4_5);
    // EU868 DR0
    const SF12BW125: BaseBandModulationParams =
        BaseBandModulationParams::new(SpreadingFactor::_12, Bandwidth::_125KHz, CodingRate::_4_5);

    fn lorawan_airtime_us(params: &BaseBandModulationParams, app_payload_length: u8) -> u64 {
        params.time_on_air_us(&PacketFormat::LORAWAN_UPLINK, LORAWAN_OVERHEAD + app_payload_length)
    }

    /// Explicit header, CRC on, SX126x and LR11xx framing at SF6.
    const fn preamble(preamble: u16) -> PacketFormat {
        PacketFormat { preamble, ..PacketFormat::LORAWAN_UPLINK }
    }

    const IMPLICIT: PacketFormat =
        PacketFormat { explicit_header: false, ..PacketFormat::LORAWAN_UPLINK };

    #[test]
    fn modulation_time_on_air_matches_the_lora_frame() {
        let app_payload_length = 25;
        assert_eq!(
            82_176,
            Modulation::LoRa(SF7BW125).time_on_air_us(LORAWAN_OVERHEAD + app_payload_length)
        );
    }

    #[test]
    #[should_panic]
    fn fsk_time_on_air_is_not_implemented_yet() {
        Modulation::Fsk.time_on_air_us(58);
    }

    #[test]
    #[should_panic]
    fn lr_fhss_time_on_air_is_not_implemented_yet() {
        Modulation::LrFhss(LrFhssCodingRate::_1_3).time_on_air_us(58);
    }

    // data for time-on-air tests is verified against:
    // * https://www.thethingsnetwork.org/airtime-calculator
    // * https://avbentem.github.io/airtime-calculator/ttn/

    // The expected values of the next two tests come from
    // `sx126x_get_lora_time_on_air_numerator` in SWL2001.

    #[test]
    fn time_on_air_of_payloads_within_the_first_8_symbols() {
        // preamble + sync word + 8 symbols, without any further block
        let min = 663_552;
        assert_eq!(min, SF12BW125.time_on_air_us(&preamble(8), 0));
        assert_eq!(min, SF12BW125.time_on_air_us(&IMPLICIT, 3));
        assert_eq!(min + 5 * 32_768, SF12BW125.time_on_air_us(&preamble(8), 1));
        assert_eq!(min + 5 * 32_768, SF12BW125.time_on_air_us(&IMPLICIT, 4));
        assert_eq!(min / 2, SF11BW125.time_on_air_us(&preamble(8), 0));
    }

    #[test]
    fn time_on_air_sf5_sf6() {
        let sf6bw500 = BaseBandModulationParams::new(
            SpreadingFactor::_6,
            Bandwidth::_500KHz,
            CodingRate::_4_5,
        );
        assert_eq!(5_200, SF5BW500.time_on_air_us(&preamble(12), 25));
        assert_eq!(9_120, sf6bw500.time_on_air_us(&preamble(12), 25));
    }

    /// SF5 and SF6 with LDRO, which the narrow bandwidths turn on. The values
    /// are those of `lr11xx_radio_get_lora_time_on_air_numerator` in SWL2001,
    /// and what an SX126x and an LR1110 take to transmit these packets.
    #[test]
    fn time_on_air_sf5_sf6_with_ldro() {
        let sf5bw31 =
            BaseBandModulationParams::new(SpreadingFactor::_5, Bandwidth::_31KHz, CodingRate::_4_5);
        let sf6bw31 =
            BaseBandModulationParams::new(SpreadingFactor::_6, Bandwidth::_31KHz, CodingRate::_4_5);
        assert!(sf5bw31.ldro && sf6bw31.ldro);
        // 66.25, 201.25 and 701.25 symbols of 1024 us
        assert_eq!(67_840, sf5bw31.time_on_air_us(&preamble(12), 10));
        assert_eq!(206_080, sf5bw31.time_on_air_us(&preamble(12), 50));
        assert_eq!(718_080, sf5bw31.time_on_air_us(&preamble(12), 200));
        // 56.25, 156.25 and 531.25 symbols of 2048 us
        assert_eq!(115_200, sf6bw31.time_on_air_us(&preamble(12), 10));
        assert_eq!(320_000, sf6bw31.time_on_air_us(&preamble(12), 50));
        assert_eq!(1_088_000, sf6bw31.time_on_air_us(&preamble(12), 200));
    }

    /// The SX127x keeps the rules of SF7 to SF12 at SF6. The values follow its
    /// datasheet (section 4.1.1.7) and match what an SX1276 takes to transmit
    /// these packets; it only sends SF6 with an implicit header.
    #[test]
    fn time_on_air_sf6_legacy_framing() {
        let sf6bw125 = BaseBandModulationParams::new(
            SpreadingFactor::_6,
            Bandwidth::_125KHz,
            CodingRate::_4_5,
        );
        let legacy = PacketFormat { sf6: Sf6Framing::Legacy, ..IMPLICIT };
        let legacy = PacketFormat { preamble: 12, ..legacy };
        let fine_sync = PacketFormat { sf6: Sf6Framing::FineSync, ..legacy };
        // 12 + 4.25 + 8 + 5 * ceil((80 + 16 - 24 + 8) / 24) = 44.25 symbols of 512 us
        assert_eq!(22_656, sf6bw125.time_on_air_us(&legacy, 10));
        // 12 + 6.25 + 8 + 5 * ceil((80 + 16 - 24) / 24) = 41.25 symbols
        assert_eq!(21_120, sf6bw125.time_on_air_us(&fine_sync, 10));

        // the framing choice is ignored at the other spreading factors
        for params in [SF5BW500, SF7BW125, SF12BW125] {
            assert_eq!(
                params.time_on_air_us(&legacy, 10),
                params.time_on_air_us(&fine_sync, 10),
                "{:?}",
                params.sf
            );
        }
    }

    #[test]
    fn time_on_air_without_crc() {
        let no_crc = PacketFormat { crc: false, ..PacketFormat::LORAWAN_UPLINK };
        // 16 bits less: 8 + 4.25 + 8 + 5 * ceil((8 * 38 - 28 + 8 + 20) / 28) = 75.25
        // symbols of 1024 us, against 80.25 with the CRC
        assert_eq!(77_056, SF7BW125.time_on_air_us(&no_crc, 38));
        assert_eq!(82_176, SF7BW125.time_on_air_us(&PacketFormat::LORAWAN_UPLINK, 38));
    }

    #[test]
    fn time_on_air_does_not_overflow() {
        let sf12bw7 =
            BaseBandModulationParams::new(SpreadingFactor::_12, Bandwidth::_7KHz, CodingRate::_4_8);
        // (65535 + 4.25 + 8 + 8 * 51) symbols of 524_455 us, more than a u32 holds
        assert_eq!(34_590_560_638, sf12bw7.time_on_air_us(&preamble(u16::MAX), 255));
    }

    #[test]
    fn ldro_matches_semtech_table() {
        use Bandwidth::*;
        use SpreadingFactor::*;
        let bws =
            [_7KHz, _10KHz, _15KHz, _20KHz, _31KHz, _41KHz, _62KHz, _125KHz, _250KHz, _500KHz];
        // rows are SF5..SF12, columns follow `bws`
        let expected = [
            (_5, [1, 1, 1, 1, 1, 0, 0, 0, 0, 0]),
            (_6, [1, 1, 1, 1, 1, 0, 0, 0, 0, 0]),
            (_7, [1, 1, 1, 1, 1, 0, 0, 0, 0, 0]),
            (_8, [1, 1, 1, 1, 1, 0, 0, 0, 0, 0]),
            (_9, [1, 1, 1, 1, 1, 1, 0, 0, 0, 0]),
            (_10, [1, 1, 1, 1, 1, 1, 1, 0, 0, 0]),
            (_11, [1, 1, 1, 1, 1, 1, 1, 1, 0, 0]),
            (_12, [1, 1, 1, 1, 1, 1, 1, 1, 1, 0]),
        ];
        for (sf, row) in expected {
            for (bw, want) in bws.iter().zip(row) {
                let params = BaseBandModulationParams::new(sf, *bw, CodingRate::_4_5);
                assert_eq!(params.ldro, want == 1, "ldro for {sf:?}/{bw:?}");
                assert_eq!(BaseBandModulationParams::low_data_rate_optimize(sf, *bw), want == 1);
            }
        }
    }

    #[test]
    fn ldro_on_the_16_384ms_diagonal() {
        // Every cell on this diagonal has the same symbol duration (2^sf / bw
        // with sf + log2(500 kHz / bw) = 13), so LDRO must not depend on how
        // the bandwidth constants are rounded.
        use Bandwidth::*;
        use SpreadingFactor::*;
        for (sf, bw) in
            [(_7, _7KHz), (_8, _15KHz), (_9, _31KHz), (_10, _62KHz), (_11, _125KHz), (_12, _250KHz)]
        {
            let params = BaseBandModulationParams::new(sf, bw, CodingRate::_4_5);
            assert!(params.ldro, "ldro for {sf:?}/{bw:?}");
            assert!(params.symbol_duration_us().abs_diff(16_384) <= 8, "{sf:?}/{bw:?}");
        }
        assert_eq!(SF11BW125.symbol_duration_us(), 16_384);
    }

    #[test]
    fn delay_in_symbols_ceil_never_shortens_the_delay() {
        assert_eq!(1, SF7BW125.delay_in_symbols_ceil(1));
        assert_eq!(2, SF7BW125.delay_in_symbols_ceil(2));
        assert_eq!(u16::MAX, SF5BW500.delay_in_symbols_ceil(u32::MAX));
    }

    #[test]
    fn time_on_air() {
        let length = 25;
        assert_eq!(41_088, lorawan_airtime_us(&SF7BW250, length));
        assert_eq!(82_176, lorawan_airtime_us(&SF7BW125, length));
        assert_eq!(143_872, lorawan_airtime_us(&SF8BW125, length));
        assert_eq!(267_264, lorawan_airtime_us(&SF9BW125, length));
        assert_eq!(493_568, lorawan_airtime_us(&SF10BW125, length));
        assert_eq!(1_069_056, lorawan_airtime_us(&SF11BW125, length));
        assert_eq!(1_974_272, lorawan_airtime_us(&SF12BW125, length));

        let length = 26;
        assert_eq!(41_088, lorawan_airtime_us(&SF7BW250, length));
        assert_eq!(82_176, lorawan_airtime_us(&SF7BW125, length));
        assert_eq!(154_112, lorawan_airtime_us(&SF8BW125, length));
        assert_eq!(267_264, lorawan_airtime_us(&SF9BW125, length));
        assert_eq!(493_568, lorawan_airtime_us(&SF10BW125, length));
        assert_eq!(1_069_056, lorawan_airtime_us(&SF11BW125, length));
        assert_eq!(1_974_272, lorawan_airtime_us(&SF12BW125, length));

        let length = 27;
        assert_eq!(41_088, lorawan_airtime_us(&SF7BW250, length));
        assert_eq!(82_176, lorawan_airtime_us(&SF7BW125, length));
        assert_eq!(154_112, lorawan_airtime_us(&SF8BW125, length));
        assert_eq!(287_744, lorawan_airtime_us(&SF9BW125, length));
        assert_eq!(534_528, lorawan_airtime_us(&SF10BW125, length));
        assert_eq!(1_069_056, lorawan_airtime_us(&SF11BW125, length));
        assert_eq!(1_974_272, lorawan_airtime_us(&SF12BW125, length));

        let length = 28;
        assert_eq!(43_648, lorawan_airtime_us(&SF7BW250, length));
        assert_eq!(87_296, lorawan_airtime_us(&SF7BW125, length));
        assert_eq!(154_112, lorawan_airtime_us(&SF8BW125, length));
        assert_eq!(287_744, lorawan_airtime_us(&SF9BW125, length));
        assert_eq!(534_528, lorawan_airtime_us(&SF10BW125, length));
        assert_eq!(1_150_976, lorawan_airtime_us(&SF11BW125, length));
        assert_eq!(2_138_112, lorawan_airtime_us(&SF12BW125, length));
    }
}
