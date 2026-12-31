//! EU868 on the Wio Tracker L1 (nRF52840 + SX1262). Running this suite
//! flashes the board and needs an RF connection to the gateway.
mod common;

use banc_host::DeviceSuite;
use lora_hil_device_steps::WIO_DEVEUI as DEVEUI;

include!("common/eu868.rs");

eu868_suite! {}

fn device_suite() -> DeviceSuite {
    common::device_suite(
        "HIL_FW_CRATE_WIO",
        concat!(env!("CARGO_MANIFEST_DIR"), "/../tests-hil-fw-wio").into(),
        "wio",
    )
}
