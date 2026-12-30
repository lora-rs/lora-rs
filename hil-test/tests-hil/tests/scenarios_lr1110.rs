//! US915 join scenarios on the NUCLEO-L476RG with the LR1110 shield.
mod common;

use banc_host::DeviceSuite;
use lora_hil_device_steps::LR1110_DEVEUI as DEVEUI;

include!("common/us915.rs");

fn device_suite() -> DeviceSuite {
    common::device_suite(
        "HIL_FW_CRATE_LR1110",
        concat!(env!("CARGO_MANIFEST_DIR"), "/../tests-hil-fw-lr1110").into(),
        "lr1110",
    )
}
