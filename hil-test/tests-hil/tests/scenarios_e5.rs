//! Two-sided HIL scenarios for the Wio-E5 mini DUT (STM32WLE5JC) on the
//! EU868 rig: the join scenarios of scenarios.rs plus the ways a network
//! changes a dynamic channel plan. The device side is ../tests-hil-fw built
//! for this board and region; the rig target is named "e5".

mod common;

use banc_host::DeviceSuite;
use lora_hil_device_steps::STM32WL_DEVEUI as DEVEUI;

include!("common/eu868.rs");

eu868_suite! {}

fn device_suite() -> DeviceSuite {
    let mut suite = common::device_suite(
        "HIL_FW_CRATE_E5",
        concat!(env!("CARGO_MANIFEST_DIR"), "/../tests-hil-fw").into(),
        "e5",
    );
    suite
        .cargo_args
        .extend(["--no-default-features", "--features", "wio-e5-mini,eu868"].map(Into::into));
    suite
}
