//! US915 join scenarios on the B-L072Z-LRWAN1.
mod common;

use banc_host::DeviceSuite;
use lora_hil_device_steps::L072_DEVEUI as DEVEUI;

include!("common/us915.rs");

fn device_suite() -> DeviceSuite {
    common::device_suite(
        "HIL_FW_CRATE_L072",
        concat!(env!("CARGO_MANIFEST_DIR"), "/../tests-hil-fw-l072").into(),
        "l072",
    )
}
