// Shared by the US915 suites. Each supplies its own device_suite() and DEVEUI.
use common::{join_dlsettings, join_never, join_ok};
use lora_hil_harness::network::{JoinPolicy, RxWindow};
use lora_hil_harness::region::Region;

const REGION: Region = Region::Us915;

banc_host::paired_suite! {
    device_suite: device_suite(),
    scenario paired_join_ok, device_test: "tests::join_ok", |cx, device| {
        join_ok(&cx, &mut device, REGION).await?;
    }
    scenario paired_join_tamper_mic, device_test: "tests::join_never_accepted", |cx, device| {
        join_never(&cx, &mut device, REGION, JoinPolicy::TamperMic).await?;
    }
    scenario paired_join_ignored, device_test: "tests::join_never_accepted", |cx, device| {
        join_never(&cx, &mut device, REGION, JoinPolicy::Ignore).await?;
    }
    scenario paired_join_dlsettings_rx1, device_test: "tests::join_dlsettings", |cx, device| {
        join_dlsettings(&cx, &mut device, REGION, RxWindow::Rx1).await?;
    }
    scenario paired_join_dlsettings_rx2, device_test: "tests::join_dlsettings", |cx, device| {
        join_dlsettings(&cx, &mut device, REGION, RxWindow::Rx2).await?;
    }
}
