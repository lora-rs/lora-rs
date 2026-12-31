# Hardware-in-the-loop tests

These crates run the `lorawan-device` stack on real boards, through the
`lora-phy` drivers, against a real gateway. They are excluded from the
workspace and are not published.

## How it works

Each radio scenario requires two independent verdicts.

- **Device side**: an [embedded-test] case, flashed and run on the board
  through probe-rs. The runner checks for a successful exit and exactly one
  passing result with the requested name.
- **Network side**: a scripted network server on the host. It talks to the
  bench gateway's packet forwarder over Semtech UDP, decides how to answer
  each uplink, and checks what it saw on the air.

The LR2021 radio smoke test and the flash round trip run entirely on the
device. The other persistence tests keep the network fixture and rig lock
across both boots.

For negative joins, a gateway acknowledgment confirms the gateway accepted
the downlink for transmission. The device reports whether it joined.
These checks cannot establish whether the radio received a rejected frame.

The suites use the [banc] runner. It takes a lock on the rig so that one
board is active at a time, starts the device test once the network side is
ready, and attaches the network events to any failure. The boards and the
gateway share a conducted RF path (attenuators and a splitter), so runs are
repeatable and nothing is radiated.

Which board sits on which probe comes from a rig config file named by
`BANC_RIG`, not from this tree. Without one, every scenario reports
`ignored`.

## Hardware under test

| Board | MCU | Radio | `lora-phy` driver | Region | Suite | Scenarios |
|---|---|---|---|---|---|---|
| NUCLEO-WL55JC | STM32WL55 | SX1262 (in the SoC) | `sx126x` | US915 | `scenarios` | join |
| NUCLEO-WL55JC | STM32WL55 | SX1262 (in the SoC) | `sx126x` | US915 | `nvm` | persistence |
| B-L072Z-LRWAN1 | STM32L072 | SX1276 | `sx127x` | US915 | `scenarios_l072` | join |
| NUCLEO-L476RG + LR1110MB1DxS | STM32L476 | LR1110 | `lr1110` | US915 | `scenarios_lr1110` | join |
| Wio-E5 mini | STM32WLE5 | SX1262 (in the SoC) | `sx126x` | EU868 | `scenarios_e5` | join, channel plan |
| Wio Tracker L1 | nRF52840 | SX1262 | `sx126x` | EU868 | `scenarios_wio` | join, channel plan |
| Wio-LR2021 Dev Kit | ESP32-S3 | LR2021 | `lr202x` | EU868 | `scenarios_lr2021` | radio smoke, join, channel plan |

Both benches use an SX1302 concentrator as the gateway. The US915 one
listens on sub-band 2.

## Scenarios

**Radio smoke** (Wio-LR2021 only)

`radio_smoke` initializes the LR2021, performs channel activity detection
after warm and cold sleep, and reads RSSI without transmitting.

**Join** (5):

| Scenario | What must happen |
|---|---|
| `paired_join_ok` | The device joins over OTAA and the network decrypts its first uplink. |
| `paired_join_tamper_mic` | The gateway acknowledges a JoinAccept with a bad MIC. The device never joins. |
| `paired_join_ignored` | The network never answers. The device never joins. |
| `paired_join_dlsettings_rx1` | The JoinAccept sets a nonstandard RX1 data rate offset and RX delay. The device receives a downlink sent only where those settings put RX1. |
| `paired_join_dlsettings_rx2` | The same for the RX2 data rate. |

**Channel plan** (4, EU868):

| Scenario | What must happen |
|---|---|
| `paired_cflist` | The device transmits on the channels the JoinAccept CFList added. |
| `paired_new_channel` | The device transmits on a channel added by NewChannelReq. |
| `paired_dl_channel` | The device listens in RX1 on the frequency DlChannelReq assigned. |
| `paired_link_adr` | The device transmits only on the one channel, and at the data rate, that LinkADRReq set. |

**Persistence** (3, NUCLEO-WL55JC):

| Scenario | What must happen |
|---|---|
| `flash_round_trip` | The flash-backed store reads back exactly what was saved to it. |
| `dev_nonce_across_reset` | After a reset, the device rejoins with the next DevNonce. |
| `reject_replay_across_reset` | After reset, the gateway acknowledges a repeated JoinNonce and the device never rejoins. |

## Crates

| Crate | Role |
|---|---|
| `tests-hil` | Host side: the network fixture and one suite per board. |
| `device-steps` | The device side of each scenario, generic over the radio. Shared by all firmware crates. |
| `tests-hil-fw` | Firmware for the STM32WL boards. Board and region are cargo features. |
| `tests-hil-fw-l072` | Firmware for the B-L072Z-LRWAN1. |
| `tests-hil-fw-lr1110` | Firmware for the NUCLEO-L476RG with the LR1110 shield. |
| `tests-hil-fw-wio` | Firmware for the Wio Tracker L1. See its [README](tests-hil-fw-wio/README.md). |
| `tests-hil-fw-lr2021` | [Wio-LR2021 firmware and Xtensa build instructions](tests-hil-fw-lr2021/README.md). |

## Following a test

For `paired_join_dlsettings_rx2`, the board suite in `tests-hil/tests/`
selects a firmware target and calls the shared driver in `tests/common/`.
Banc acquires the rig lease. The driver binds the Semtech UDP harness,
attaches Banc's relay for a gateway of kind `udp-relay`, and waits for
the packet forwarder's PULL_DATA registration before flashing.

The board runs the join and receive steps in `device-steps`. The host
network in `tests-hil/src/` sends a JoinAccept with custom RX2 settings,
decrypts the first uplink and schedules a reply in that window. The host
checks the gateway's acknowledgment for the matching downlink. The board
must also receive the reply. Banc keeps the fixture alive until the device
verdict and records both sides under `BANC_ARTIFACTS`.

The rig provides probe-rs serve and the Banc daemon. GitHub runs the
network and suite on its runner. Local runs use the same Pi lease over
the LAN. The relay carries opaque UDP payloads and return addresses.
LoRaWAN decisions stay in the host and device crates.

## Running

To test the network fixture and compile all suites without using a rig,
run these commands from the repository root.

```sh
cd hil-test/tests-hil
cargo test --locked --lib
cargo test --locked --tests --no-run
```

For hardware, install probe-rs 0.32.0 with the remote feature and the
matching Banc adapter, then select the rig and suite. From the repo root

```sh
cd hil-test/tests-hil
cargo install --locked banc-host@0.0.7 --bin banc-probe-runner
../ci/build-firmware.sh EU868
BANC_RIG=/path/to/banc-rig.toml cargo test --locked --test scenarios_e5 -- --test-threads 1
```

A suite builds and flashes its firmware crate, so it overwrites whatever
is on the board.

## Running hardware in CI

The Rust workflow tests the host fixture and builds six ARM images and one
ESP32-S3 image on every PR without rig credentials. After it passes, `HIL
bench` runs both regions automatically if the PR author and the actor who
triggered CI both have write access to this repository. This includes
personal forks.

For other PRs, anyone with write access can review the firmware and build
changes, wait for green CI, then post **`/hil`** as a new PR comment.
This flashes real boards. Each new revision needs fresh approval. If the
build has expired after seven days, rerun all software jobs first.

Only the `main` branch can use the `hil-rig` GitHub environment. The
workflow on `main` checks permissions and pins the tested commit. For
forks and comment requests it takes the ARM and Xtensa firmware artifacts
from the matching build. Only EU868 downloads the Xtensa artifact. Host
tests, scripts and rig configs come from `main`, so fork changes to those
files get software checks only. Automatic runs on in-repository PRs use
the author's pinned revision for both sides. Relevant pushes to `main` and
manual dispatches on `main` also run HIL.

GitHub-hosted runners reach the benches over authenticated tunnels, one
job per region. Look for the `HIL bench` commit status on the tested SHA.
`ci/run.py` compares discovered cases with each suite's `results.jsonl`
and writes the job summary. Check the per-region artifact for evidence
logs. Missing results or skipped cases fail the job.

[embedded-test]: https://github.com/probe-rs/embedded-test
[banc]: https://github.com/lthiery/banc
