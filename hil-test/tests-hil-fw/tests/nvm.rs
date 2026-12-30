//! The host runs a fresh seed test before each restore test. Each
//! invocation of probe-rs resets the core and preserves the identity page.
#![no_std]
#![no_main]

use defmt_rtt as _;
mod common;
#[path = "common/flash.rs"]
mod flash;

#[embedded_test::tests]
mod tests {
    use super::{
        common::{self, BoardRng, Radio, DEVEUI},
        flash::Store,
    };
    use embassy_stm32::flash::Flash;
    use embassy_time::Delay;
    use lora_hil_device_steps as steps;
    use lorawan_device::async_device::{Device, EmbassyTimer};
    use lorawan_device::nvm::{NonVolatileStoreSync, NvmRegion::Identity, MAX_BLOB_LEN};

    #[test]
    fn flash_round_trip() {
        let mut store = Store(Flash::new_blocking(common::init().FLASH));
        store.wipe().unwrap();
        let mut buf = [0; MAX_BLOB_LEN];
        assert_eq!(store.load(Identity, &mut buf).unwrap(), None);
        for bytes in [&[0xa5; MAX_BLOB_LEN][..], b"short"] {
            store.save(Identity, bytes).unwrap();
            buf.fill(0);
            assert_eq!(store.load(Identity, &mut buf).unwrap(), Some(bytes.len()));
            assert_eq!(&buf[..bytes.len()], bytes);
            assert!(buf[bytes.len()..].iter().all(|&b| b == 0));
        }
    }

    type Dut = Device<Radio, EmbassyTimer, BoardRng, 256, 1, Store>;

    async fn boot(wipe: bool) -> Dut {
        let (region, radio, timer, rng, flash) = common::radio(common::init()).await;
        let mut store = Store(Flash::new_blocking(flash));
        if wipe {
            store.wipe().unwrap();
        }
        Device::restore(region, radio, timer, rng, store).await.unwrap()
    }

    async fn join(mut device: Dut) {
        assert!(steps::join_once(&mut device, &mut Delay, &steps::join_mode(DEVEUI))
            .await
            .unwrap());
    }

    #[test]
    #[timeout(60)]
    async fn seed() {
        join(boot(true).await).await;
    }

    #[test]
    #[timeout(60)]
    async fn rejoin() {
        join(boot(false).await).await;
    }

    #[test]
    #[timeout(150)]
    async fn reject_replay() {
        let mut device = boot(false).await;
        steps::join_never_accepted(&mut device, &mut Delay, &steps::join_mode(DEVEUI))
            .await
            .unwrap();
    }
}
