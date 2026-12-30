//! US915 join scenarios on the NUCLEO-WL55JC.
mod common;

use banc_host::DeviceSuite;
use lora_hil_device_steps::STM32WL_DEVEUI as DEVEUI;

include!("common/us915.rs");

fn device_suite() -> DeviceSuite {
    common::device_suite(
        "HIL_FW_CRATE",
        concat!(env!("CARGO_MANIFEST_DIR"), "/../tests-hil-fw").into(),
        "wl55",
    )
}
