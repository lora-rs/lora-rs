# Wio-LR2021 Dev Kit on EU868

The ESP32-S3 runs the LR2021 through `lora_phy::lr202x::Lr202x`. The rig
target is `lr2021`, selected by the serial number of the built-in USB JTAG
probe. DevEUI is `00:00:00:00:00:00:00:05`.

Use the 16 MiB board with the original bootloader and 6 MiB factory app
partition at 0x10000. **Running a test overwrites the factory app.**
The runner keeps the ELF for probe-rs to discover embedded-test cases.
It appends the DIO 80 MHz app image and uses the binary loader to skip
the ELF and write only the app. CI builds both files before taking the
lease. The hardware runner never runs a converter from a fork.

## Running with the CI toolchain

From the repository root on x86-64 Linux, install the host tools in the
[HIL instructions](../README.md#running) and set `BANC_RIG` to the EU rig.
Build with the pinned Espressif compiler, Rust sources, linker and esptool
in a fresh temporary directory. The build needs curl, jq, xz and Python
with venv support.

```sh
work=$(mktemp -d)
RUNNER_TEMP="$work" HIL_EXPORT="$work/images" hil-test/ci/build-lr2021.sh
cd hil-test/tests-hil
HIL_IMAGES="$work/images" cargo test --locked --test scenarios_lr2021 -- --exact radio_smoke
```

The smoke test needs no gateway and sends no packets. Connect the
attenuated sub-GHz path to the EU868 gateway before running the full
suite. It adds the same nine join and channel-plan scenarios as the Wio
Tracker L1 and Wio-E5 mini.

```sh
HIL_IMAGES="$work/images" cargo test --locked --test scenarios_lr2021 -- --test-threads 1
```
