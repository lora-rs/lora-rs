//! The network script and verdict of each scenario that needs more than a
//! plain join, shared across board suites.

use crate::checks::{Events, expect, mac_accepted, uplinks_confined, uplinks_cover};
use crate::network::{
    DispatchId, DlChannel, HarnessEvent, JoinAcceptParams, NetworkConfig, RxWindow, UplinkResponse,
};
use crate::region::{EU868_DEFAULT_CHANNELS, EU868_EXTRA_CHANNELS, Region, eu868_cf_list};
use lora_hil_device_steps::{MAGIC_DOWNLINK, MAGIC_FPORT};
use lorawan::maccommandcreator::{DlChannelReqCreator, LinkADRReqCreator, NewChannelReqCreator};
use lorawan::parser::Frequency;
use lorawan::types::{ChannelMask, DR, DataRateRange};
use std::time::Duration;

/// The JoinAccept carries nonstandard receive parameters and the network
/// answers heartbeats with a downlink that follows them.
pub fn dl_settings(region: Region, window: RxWindow) -> NetworkConfig {
    let (dl_settings, rx_delay) = match (region, window) {
        // RX1DROffset 2: DR0 uplink -> DR8 instead of DR10 on US915, and
        // DR5 uplink -> DR3 on EU868. RxDelay 3.
        (_, RxWindow::Rx1) => (0x20 | region.default_rx2_dr(), 3),
        // RX2 DR10 instead of DR8.
        (Region::Us915, RxWindow::Rx2) => (0x0A, 1),
        // RX2 DR3 instead of DR0.
        (Region::Eu868, RxWindow::Rx2) => (0x03, 1),
    };
    let base = NetworkConfig::new(region);
    NetworkConfig {
        join_params: JoinAcceptParams { dl_settings, rx_delay, ..base.join_params },
        uplink_response: Some(magic_downlink(window, None)),
        ..base
    }
}

fn magic_downlink(window: RxWindow, dl_channel: Option<DlChannel>) -> UplinkResponse {
    UplinkResponse { payload: MAGIC_DOWNLINK.to_vec(), fport: MAGIC_FPORT, window, dl_channel }
}

/// Ways an EU868 network changes a device's channel plan.
#[derive(Clone, Copy, Debug)]
pub enum ChannelPlan {
    /// A type-0 CFList adds five channels at join.
    CfList,
    /// NewChannelReq adds a fourth channel.
    NewChannel,
    /// DlChannelReq moves RX1 of the first channel to another frequency.
    /// The device's own verdict is receiving a downlink there.
    DlChannel,
    /// LinkADRReq restricts the device to one channel at DR5.
    LinkAdr,
}

const NEW_CHANNEL_HZ: u32 = EU868_EXTRA_CHANNELS[0];
const DL_CHANNEL: DlChannel =
    DlChannel { uplink_hz: EU868_DEFAULT_CHANNELS[0], downlink_hz: EU868_EXTRA_CHANNELS[4] };
const ADR_CHANNEL: usize = 2;
const ADR_DR: u8 = 5;
/// Enough uplinks that a device hopping over the three default channels
/// cannot stay on one by chance: the stack visits all of them in turn.
const ADR_UPLINKS: usize = 6;

impl ChannelPlan {
    pub fn network(self) -> NetworkConfig {
        let mut config = NetworkConfig::new(Region::Eu868);
        match self {
            ChannelPlan::CfList => config.join_params.cf_list = Some(eu868_cf_list()),
            ChannelPlan::NewChannel => {
                let mut req = NewChannelReqCreator::new();
                req.set_channel_index(3)
                    .set_frequency(Frequency::from_hz(NEW_CHANNEL_HZ).as_wire_bytes())
                    .set_data_rate_range(DataRateRange::new_range(DR::_0, DR::_5));
                config.mac_request = Some(req.build().to_vec());
            }
            ChannelPlan::DlChannel => {
                let mut req = DlChannelReqCreator::new();
                req.set_channel_index(0)
                    .set_frequency(Frequency::from_hz(DL_CHANNEL.downlink_hz).as_wire_bytes());
                config.mac_request = Some(req.build().to_vec());
                config.uplink_response = Some(magic_downlink(RxWindow::Rx1, Some(DL_CHANNEL)));
            }
            ChannelPlan::LinkAdr => {
                let mut mask = ChannelMask::<2>::new_from_raw(&[0, 0]);
                mask.set_channel(ADR_CHANNEL, true);
                let mut req = LinkADRReqCreator::new();
                req.set_data_rate(ADR_DR)
                    .and_then(|req| req.set_tx_power(1))
                    .expect("in range")
                    .set_channel_mask(mask)
                    .set_redundancy(1);
                config.mac_request = Some(req.build().to_vec());
            }
        }
        config
    }

    /// Return the application downlink whose gateway ACK the bench must check, if any.
    pub async fn verdict(
        self,
        events: &mut Events,
        deadline: Duration,
    ) -> Result<Option<DispatchId>, String> {
        match self {
            ChannelPlan::CfList => {
                let channels = [&EU868_DEFAULT_CHANNELS[..], &EU868_EXTRA_CHANNELS[..]].concat();
                uplinks_cover(events, &channels, deadline).await?;
            }
            ChannelPlan::NewChannel => {
                mac_accepted(events, &[0x07, 0x03], deadline).await?;
                uplinks_cover(events, &[NEW_CHANNEL_HZ], deadline).await?;
            }
            ChannelPlan::DlChannel => {
                mac_accepted(events, &[0x0A, 0x03], deadline).await?;
                let scheduled = expect(events, "downlink on the moved RX1", deadline, |e| {
                    matches!(e, HarnessEvent::DataDownlinkScheduled { freq_hz, .. }
                        if *freq_hz == DL_CHANNEL.downlink_hz)
                })
                .await?;
                let HarnessEvent::DataDownlinkScheduled { id, .. } = scheduled else {
                    unreachable!()
                };
                return Ok(Some(id));
            }
            ChannelPlan::LinkAdr => {
                mac_accepted(events, &[0x03, 0x07], deadline).await?;
                let datarate = Region::Eu868.downlink_datarate(ADR_DR).expect("a LoRa DR");
                let channel = EU868_DEFAULT_CHANNELS[ADR_CHANNEL];
                uplinks_confined(events, channel, datarate, ADR_UPLINKS, deadline).await?;
            }
        }
        Ok(None)
    }
}
