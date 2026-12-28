# lora-modulation

[![Latest Version]][crates.io]
[![Docs]][doc.rs]

A minimal crate for providing LoRa modulation characteristics of:
* Bandwidth
* Spreading factor
* Coding rate

Provides utility for calculating time on air.

## Usage

```rust
use lora_modulation::{
    Bandwidth, BaseBandModulationParams, CodingRate, PacketFormat, Sf6Framing, SpreadingFactor,
};

let length = 12;
let params = BaseBandModulationParams::new(SpreadingFactor::_9, Bandwidth::_125KHz, CodingRate::_4_5);
let packet = PacketFormat {
    preamble: 8,
    explicit_header: true,
    crc: true,
    // only matters at SF6: `Legacy` for an SX127x, `FineSync` for an SX126x or an LR11xx
    sf6: Sf6Framing::FineSync,
};
let time_on_air = params.time_on_air_us(&packet, length);

// Time on air is 144.384 ms
assert_eq!(time_on_air, 144384);
```

```rust
use lora_modulation::{BaseBandModulationParams, SpreadingFactor, Bandwidth, CodingRate};

let symbols = 14;
let params = BaseBandModulationParams::new(SpreadingFactor::_12, Bandwidth::_125KHz, CodingRate::_4_5);
let timeout = params.symbols_to_ms(symbols);

// Timeout is 458 ms
assert_eq!(timeout, 458);
```

[Latest Version]: https://img.shields.io/crates/v/lora-modulation.svg
[crates.io]: https://crates.io/crates/lora-modulation
[Docs]: https://docs.rs/lora-modulation/badge.svg
[doc.rs]: https://docs.rs/lora-modulation
