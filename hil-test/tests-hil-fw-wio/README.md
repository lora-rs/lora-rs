# Wio Tracker L1 on the EU868 bench

This target uses the Tracker L1 nRF52840 and SX1262 wiring. The XIAO
add-on has a different pinout. The board on the bench has P0.09 and
P0.10 configured as GPIO and P0.18 as reset in UICR.

## SPI smoke test

From this directory with BANC_RIG set to the EU868 rig, use a banc CLI
that supports named targets. Take the rig lock before running the probe.

```sh
target_env=$(banc target env wio) && eval "$target_env" &&
    banc exec -- cargo run --locked --release --offline --bin smoke
```

The smoke binary runs from RAM. It initializes the SX1262 in standby,
checks the public LoRaWAN sync word (0x3444) and reads the device errors
(0x0000 on success). It does not start RX or TX. It resets the MCU, so
the installed application stops running.

## RF suite

Connect the RF path to the EU868 gateway before running this suite.
The join test ELF starts at flash address zero. Running the suite
overwrites the installed firmware, including any SoftDevice at that address.
To build the test without touching the board, use
`cargo test --release --offline --test join --no-run`.

From the sibling tests-hil directory with BANC_RIG set to the EU868 rig:

```sh
cargo test --release --offline --locked --test scenarios_wio -- --test-threads 1
```

The host runs the same nine join and channel-plan scenarios as scenarios_e5.
The Wio uses DevEUI 00:00:00:00:00:00:00:04.
