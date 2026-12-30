//! EU868 on the Wio-LR2021 (ESP32-S3 + LR2021).
mod common;

use banc_host::DeviceSuite;
use lora_hil_device_steps::LR2021_DEVEUI as DEVEUI;

include!("common/eu868.rs");

eu868_suite! {
    scenario radio_smoke, |_cx, device| {
        device.start();
    }
}

fn device_suite() -> DeviceSuite {
    common::device_suite(
        "HIL_FW_CRATE_LR2021",
        concat!(env!("CARGO_MANIFEST_DIR"), "/../tests-hil-fw-lr2021").into(),
        "lr2021",
    )
}
