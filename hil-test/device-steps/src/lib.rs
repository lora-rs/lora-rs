//! Device-side steps of the paired HIL scenarios, generic over the radio so
//! the same code runs on every DUT.
#![no_std]

use embedded_hal_async::delay::DelayNs;
use lorawan_device::async_device::radio::{PhyRxTx, Timer};
use lorawan_device::async_device::{Device, JoinMode, JoinResponse, SendResponse, Timings};
use lorawan_device::region::DR;
use lorawan_device::{AppEui, AppKey, DevEui};
use rand_core::RngCore;

/// Test credentials, shared by every DUT and the network fixture. Boards
/// differ in DevEUI only, so bench captures can tell them apart.
pub const APPKEY: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
pub const APPEUI: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 1];

// The WL55 and E5 share a firmware identity on separate RF paths.
pub const STM32WL_DEVEUI: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 1];
pub const L072_DEVEUI: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 2];
pub const LR1110_DEVEUI: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 3];
pub const WIO_DEVEUI: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 4];
pub const LR2021_DEVEUI: [u8; 8] = [0, 0, 0, 0, 0, 0, 0, 5];

/// The uplink every scenario sends once joined.
pub const HEARTBEAT: [u8; 4] = [0xC0, 0xFF, 0xEE, 0x01];
pub const HEARTBEAT_FPORT: u8 = 1;

/// The application downlink the network sends to prove which receive window
/// the device listens in.
pub const MAGIC_DOWNLINK: [u8; 3] = [0xBE, 0xEF, 0x42];
pub const MAGIC_FPORT: u8 = 42;

/// Uplinks sent by [`uplink_walk`]: enough to visit all 8 channels of an
/// EU868 plan with a CFList and leave a few for a lost MAC command exchange.
pub const WALK_UPLINKS: usize = 12;

const JOIN_ATTEMPTS: usize = 5;
const REJECTED_JOIN_ATTEMPTS: usize = 3;
const UPLINK_INTERVAL_MS: u32 = 2_000;

macro_rules! info {
    ($($arg:tt)*) => {{
        #[cfg(feature = "defmt")]
        defmt::info!($($arg)*);
        #[cfg(not(feature = "defmt"))]
        let _ = ($($arg)*);
    }};
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Failure {
    /// No JoinAccept in any attempt.
    NotJoined,
    /// Joined on an accept the device must reject or miss.
    JoinedUnexpectedly,
    /// The stack or radio returned an error.
    Device,
    /// The data rate the scenario needs was refused.
    DataRate,
    /// No application downlink arrived.
    NoDownlink,
    /// An application downlink arrived with the wrong FPort or payload.
    WrongDownlink,
}

pub fn join_mode(deveui: [u8; 8]) -> JoinMode {
    JoinMode::OTAA {
        deveui: DevEui::from(deveui),
        appeui: AppEui::from(APPEUI),
        appkey: AppKey::from(APPKEY),
    }
}

/// One JoinRequest on the air, waiting out the stack's join backoff first so
/// that every call is a real attempt.
pub async fn join_once<R, T, G, D, S>(
    device: &mut Device<R, T, G, 256, 1, S>,
    delay: &mut D,
    mode: &JoinMode,
) -> Result<bool, Failure>
where
    R: PhyRxTx + Timings,
    T: Timer,
    G: RngCore,
    D: DelayNs,
    S: lorawan_device::nvm::NonVolatileStore,
{
    loop {
        match device.join(mode).await {
            Ok(JoinResponse::JoinSuccess) => return Ok(true),
            Ok(JoinResponse::NoJoinAccept) => return Ok(false),
            Ok(JoinResponse::DutyCycleBackoff(remaining_ms)) => {
                info!("join backoff: {} ms", remaining_ms);
                delay.delay_ms(remaining_ms).await;
            }
            Err(_) => return Err(Failure::Device),
        }
    }
}

/// OTAA join, retried: a lost frame is not what these scenarios test.
pub async fn join<R, T, G, D>(
    device: &mut Device<R, T, G>,
    delay: &mut D,
    mode: &JoinMode,
) -> Result<(), Failure>
where
    R: PhyRxTx + Timings,
    T: Timer,
    G: RngCore,
    D: DelayNs,
{
    for attempt in 0..JOIN_ATTEMPTS {
        if join_once(device, delay, mode).await? {
            info!("joined on attempt {}", attempt);
            return Ok(());
        }
        info!("attempt {}: no JoinAccept", attempt);
    }
    Err(Failure::NotJoined)
}

/// Passes only if no attempt joins. The network side separately asserts that
/// no heartbeat decrypts.
pub async fn join_never_accepted<R, T, G, D, S>(
    device: &mut Device<R, T, G, 256, 1, S>,
    delay: &mut D,
    mode: &JoinMode,
) -> Result<(), Failure>
where
    R: PhyRxTx + Timings,
    T: Timer,
    G: RngCore,
    D: DelayNs,
    S: lorawan_device::nvm::NonVolatileStore,
{
    for _ in 0..REJECTED_JOIN_ATTEMPTS {
        if join_once(device, delay, mode).await? {
            return Err(Failure::JoinedUnexpectedly);
        }
    }
    Ok(())
}

/// Turn ADR off and pin the uplink data rate.
pub fn pin_datarate<R, T, G>(device: &mut Device<R, T, G>, dr: DR) -> Result<(), Failure>
where
    R: PhyRxTx + Timings,
    T: Timer,
    G: RngCore,
{
    device.set_adr(false);
    device.set_datarate(dr).map_err(|_| Failure::DataRate)
}

/// Send one heartbeat, waiting out any duty-cycle backoff.
pub async fn heartbeat<R, T, G, D>(
    device: &mut Device<R, T, G>,
    delay: &mut D,
) -> Result<SendResponse, Failure>
where
    R: PhyRxTx + Timings,
    T: Timer,
    G: RngCore,
    D: DelayNs,
{
    loop {
        match device.send(&HEARTBEAT, HEARTBEAT_FPORT, false).await {
            Ok(SendResponse::DutyCycleBackoff(remaining_ms)) => {
                info!("duty-cycle backoff: {} ms", remaining_ms);
                delay.delay_ms(remaining_ms).await;
            }
            Ok(response) => return Ok(response),
            Err(_) => return Err(Failure::Device),
        }
    }
}

/// Send [`WALK_UPLINKS`] heartbeats. The verdict is the network's, from the
/// channels and data rates it hears them on.
pub async fn uplink_walk<R, T, G, D>(
    device: &mut Device<R, T, G>,
    delay: &mut D,
) -> Result<(), Failure>
where
    R: PhyRxTx + Timings,
    T: Timer,
    G: RngCore,
    D: DelayNs,
{
    for _ in 0..WALK_UPLINKS {
        heartbeat(device, delay).await?;
        delay.delay_ms(UPLINK_INTERVAL_MS).await;
    }
    Ok(())
}

/// Send heartbeats until the network's application downlink arrives.
/// Reception proves the device listens where the network told it to.
pub async fn expect_magic_downlink<R, T, G, D>(
    device: &mut Device<R, T, G>,
    delay: &mut D,
) -> Result<(), Failure>
where
    R: PhyRxTx + Timings,
    T: Timer,
    G: RngCore,
    D: DelayNs,
{
    for _ in 0..WALK_UPLINKS {
        heartbeat(device, delay).await?;
        if let Some(downlink) = device.take_downlink() {
            return if downlink.fport == MAGIC_FPORT && downlink.data[..] == MAGIC_DOWNLINK {
                Ok(())
            } else {
                Err(Failure::WrongDownlink)
            };
        }
        delay.delay_ms(UPLINK_INTERVAL_MS).await;
    }
    Err(Failure::NoDownlink)
}
