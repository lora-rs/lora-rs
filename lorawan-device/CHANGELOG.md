# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and this project adheres to [Semantic Versioning](https://semver.org/).

## Unreleased

- AS923: the 400 ms uplink dwell-time limit applies from boot until the
  network gives the actual one with TXParamSetupReq, so data uplinks start at
  DR2 instead of DR0. Under the downlink limit RX1 opens at DR2 or above
  (RP002 Table 64)
- AU915: the 400 ms uplink dwell-time limit applies from boot until the
  network lifts it with TXParamSetupReq (RP002 2.8.2). Data uplinks start at
  DR2 instead of DR0, with the payload sizes of the limit (11 bytes of
  application payload at DR2)
- TXParamSetupReq is handled in the regions that define it (AU915 and AS923):
  the dwell-time limits and MaxEIRP are applied, and TXParamSetupAns is sent
  until a downlink is received. It was ignored without an answer
- The 400 ms uplink dwell-time limit is honored when it is in force: the
  payload sizes defined for it apply, and a data rate with none (AU915 and
  AS923 DR0 and DR1) is refused from LinkADRReq and `set_datarate` and is not
  reached by the ADR backoff
- A TXPower set by LinkADRReq is treated as an EIRP like the region default:
  the antenna gain is taken off it and the board's power limit applies. It was
  used as the radio power as-is, which could exceed the board limit
- AU915: Join-Requests use DR2 on the 125 kHz channels and DR6 on the 500 kHz
  channels, instead of the US915 datarates DR0 and DR4 (#513)
- nb_device: a frame the device rejects (bad MIC, another network's frame) no
  longer ends the receive windows. Since the NbTrans retransmission change it
  put the device back to idle: RX2 was skipped and the uplink never completed
- Security: nb_device: with the `multicast` feature enabled, any data frame on
  FPort 201..=205 heard in a receive window, also one from another network,
  panicked the device, as did a downlink for the device on FPort 200. Reported
  by Marco Heite (@marco8154)
- multicast: a frame is handed to the multicast layer only when it is addressed
  to one of the device's groups (FPort range) or when a McKEKey is set (remote
  setup FPort). Frames for the device's own address on FPort 201..=205 are
  regular downlinks again, and enabling the `multicast` feature changes nothing
  for a device that does not set multicast up, nb_device included
- Security: multicast: reject replayed multicast downlinks. A frame with FCnt 0
  was accepted at any time and moved the session counter back to 0, so recorded
  frames of a group could be played back. The device now accepts the first frame
  from minMcFCnt on (included), then only counters that advance, up to maxMcFCnt
  (included), and rebuilds the 32-bit counter from the 16 bits on the wire.
  Reported by Marco Heite (@marco8154)
- multicast: the frame at maxMcFCnt is delivered to the application; it is
  reported as `MulticastResponse::SessionExpired` and its payload is taken with
  `take_downlink()`. It used to be dropped
- Breaking (unreleased API): `multicast::Session::fcnt_down` is now
  `next_fcnt_down`, the lowest counter the session still accepts. To continue a
  session after a reset, build it with the last received FCnt plus one
- Breaking: `RfConfig::bb` is now `RfConfig::modulation`, a `Modulation` that
  is LoRa, FSK or LR-FHSS. A `PhyRxTx` implementation gets the LoRa parameters
  with `rf.modulation.lora()`
- Add `PhyRxTx::MODULATION_SUPPORT` (LoRa only by default) for a radio to
  declare FSK and LR-FHSS support. A data rate is usable only when the radio
  covers a whole RP002 data rate option of the region
- Breaking: AS923 and EU433 no longer accept DR6 on a LoRa-only radio, since
  DR6 is part of the DR0 to DR7 option, which also needs FSK (DR7)
- A data rate set with `Device::set_datarate` (ADR disabled) is kept across
  joins, limited to what the default channels support. Enabling ADR again
  hands the data rate back to the network
- Add optional non-volatile storage to `async_device::Device` (`nvm` module).
  With a store (`Device::restore`, `Device::restore_with_seed`) the device
  follows the LoRaWAN 1.0.4 join rules: a persisted monotonic DevNonce and a
  JoinNonce replay check. Without a store nothing changes
- certification:
  - `DutFPort224DisableReq` - persist the FPort 224 state in the identity
  - Handle `SwitchClassReq`
- Add `Device::device_class()`, reporting the device class as
  `lorawan::types::DeviceClass` (Class A, B, or C). Defaults to Class A.
- class-c: `join()` owns the join-completion procedure in `async_device`
  - confirmed uplinks repeat until the network's first downlink
  - when the network never answers within the repetition bound, `join()`
    reports the new `JoinResponse::JoinTimeout`: the session stays usable,
    but the application should join again
  - when duty-cycle limits still block a completion uplink, `join()` reports
    the new `JoinResponse::CompletionDeferred`: the session is established,
    so the application waits out the backoff and keeps using it instead of
    joining again
  - Add `join_with_completion_timeout()` which limits the cumulative
    duty-cycle wait a completion may spend, in seconds. A zero limit lifts
    it and the join runs as `join()` does
  - previously the application had to send the confirmed uplinks itself
- Add `device.take_payload_dropped()` which signals the application to handle
  cases where pending MAC answers do not fit in FOpts, are sent automatically
  in FPort 0, and the application payload is dropped
- Breaking: `send()` reports new error variants:
  - `mac::Error::PayloadTooLarge` when the application payload exceeds the
    current data rate's maximum. Previously an oversized frame was emitted or
    panicked past the radio buffer
  - `mac::Error::DataOnFPortZero` when the application sends data on FPort 0,
    reserved for MAC commands
- Breaking: `join()` reports new error variants:
  - `mac::Error::DevNonceExhausted` when the persisted DevNonce counter
    reaches `u16::MAX`, so the identity can no longer join
- Breaking: add `SendResponse::DutyCycleBackoff` and
  `JoinResponse::DutyCycleBackoff`, returned when a `send()` or `join()` is
  refused by duty-cycle silence. They carry the remaining milliseconds, and
  the application waits them out before retrying
- Move to Rust edition 2024 (requires Rust 1.85+)
- Add per-datarate receive-window timing to the async radio interface
- Deprecate NewSKey in favor of more commonly used NwkSKey
- Rename the defmt feature to defmt-03
- Add `class-c` feature flag
- Enable Adaptive Data Rate (ADR) by default: uplink FCtrl ADR bit, ADRACKReq
  after `ADR_ACK_LIMIT` missed downlinks, and data-rate backoff after
  `ADR_ACK_DELAY`. Controllable via `Device::set_adr` / `get_adr`.
- Add RU864 region (`region-ru864` feature)
- Add NbTrans automatic retransmission handling in `async_device` and
  `nb_device`. Confirmed uplinks wait `RETRANSMIT_TIMEOUT` before each repeat
  and before reporting `NoAck`, so `send()` returns later when no ACK arrives
- Breaking: `async_device::Timer` methods take `&self`; `at` and `delay_ms`
  return `impl Future` instead of being `async fn`
- Add `async_device::Timer::now_ms`: the monotonic milliseconds since the
  timer was created, or `None` when the timer keeps no clock
- Add join retransmission backoff per TS001 §7 (Table 56).
- Breaking: `async_device::radio::PhyRxTx::tx` returns `Result<(), _>`. The
  `u32` was added to the RX window delays, and every radio returned 0; use
  `RxWindowTiming::offset_ms` to shift the windows
- Track the regional duty-cycle band budgets (EU868 ETSI sub-bands,
  EU433/AS923/RU864 sub-bands): per-band airtime over a sliding 1-hour
  window. Channel selection skips exhausted bands. The budgets are only
  enforced when the timer provides a clock
- Implement network-enforced duty-cycle support managed via `DutyCycleReq`
- `async_device` waits out an owed duty-cycle silence instead of leaving a
  transmission pending, for device-internal answers (package answers,
  immediate acks) and for each NbTrans repetition of an application uplink.
  A class C immediate ack is dropped rather than sent when the owed silence
  would outlast the answer deadline

## [v0.12.1]

- Allow multiple RXC frames during RXC window ([#217](https://github.com/lora-rs/lora-rs/pull/217))
- Individually feature-gate all regions ([#216](https://github.com/lora-rs/lora-rs/pull/236))
- Fix log macro for error ([commit](https://github.com/lora-rs/lora-rs/pull/256/commits/99cb10b77baf0f1c51ae97b1830a80b4873864e1))

## [v0.12.0]

- Fixes bug related to FCntUp and confirmed uplink ([#182](https://github.com/lora-rs/lora-rs/pull/182))
- Extend PhyRxTx to support antenna gain and max power ([#159](https://github.com/lora-rs/lora-rs/pull/159))
- Implement Class C functionality for async_device ([#158](https://github.com/lora-rs/lora-rs/pull/159))
- Implement rapid subband acquisition, aka "Join Bias" for US915 & AU915
  ([#110](https://github.com/lora-rs/lora-rs/pull/110) / [#170](https://github.com/lora-rs/lora-rs/pull/170) )
- Develops `async_device` API to provide `JoinResponse` and `SendResponse` (#[144](https://github.com/lora-rs/lora-rs/pull/144))
- Develops `nb_device` API around sending a join to be consistent with  `async_device` (#[144](https://github.com/lora-rs/lora-rs/pull/144))
- Refactor `external-lora-phy` in `lorawan-device` as `lorawan-radio` in `lora-phy` ([#189](https://github.com/lora-rs/lora-rs/pull/189))
- Add `Timer` implementation based on embassy-time ([#171](https://github.com/lora-rs/lora-rs/pull/171))
- Use radio timeout for end of RX1 and RX2 windows; preamble detection cancels timeout ([#204](https://github.com/lora-rs/lora-rs/pull/204))
- Remove `async` feature-flag as async fn in traits is stable 

Change tracking starting at version 0.11.0.
