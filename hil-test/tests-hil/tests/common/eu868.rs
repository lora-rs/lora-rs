// Shared by the EU868 suite binaries. Each supplies its own device_suite().
use common::{channel_plan, join_dlsettings, join_never, join_ok};
use lora_hil_harness::network::{JoinPolicy, RxWindow};
use lora_hil_harness::region::Region;
use lora_hil_harness::scenarios::ChannelPlan;

const REGION: Region = Region::Eu868;

// A board can register device-only checks ahead of the paired cases.
macro_rules! eu868_suite {
    ($($extra:tt)*) => {
        banc_host::paired_suite! {
            device_suite: device_suite(),
            $($extra)*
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
            scenario paired_cflist, device_test: "tests::uplink_walk", |cx, device| {
                channel_plan(&cx, &mut device, ChannelPlan::CfList).await?;
            }
            scenario paired_new_channel, device_test: "tests::uplink_walk", |cx, device| {
                channel_plan(&cx, &mut device, ChannelPlan::NewChannel).await?;
            }
            scenario paired_dl_channel, device_test: "tests::dl_channel", |cx, device| {
                channel_plan(&cx, &mut device, ChannelPlan::DlChannel).await?;
            }
            scenario paired_link_adr, device_test: "tests::uplink_walk_adr", |cx, device| {
                channel_plan(&cx, &mut device, ChannelPlan::LinkAdr).await?;
            }
        }
    };
}
