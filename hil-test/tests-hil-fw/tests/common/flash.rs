//! Bench fixture for resets between completed writes. Erase then write is
//! not atomic across a power cut. The linker reserves the last page in nvm.x.
use embassy_stm32::flash::{Blocking, Error, Flash, WRITE_SIZE};
use lorawan_device::nvm::{NonVolatileStoreSync, NvmRegion, MAX_BLOB_LEN};

const END: u32 = 256 * 1024;
const PAGE: u32 = END - 2048;
const SIZE: usize = (1 + MAX_BLOB_LEN).next_multiple_of(WRITE_SIZE);

pub struct Store(pub Flash<'static, Blocking>);

impl Store {
    pub fn wipe(&mut self) -> Result<(), Error> {
        self.0.blocking_erase(PAGE, END)
    }
}

impl NonVolatileStoreSync for Store {
    type Error = Error;

    fn save(&mut self, region: NvmRegion, bytes: &[u8]) -> Result<(), Error> {
        assert_eq!(region, NvmRegion::Identity);
        assert!(bytes.len() <= MAX_BLOB_LEN);
        let mut record = [0xff; SIZE];
        record[0] = bytes.len() as u8;
        record[1..][..bytes.len()].copy_from_slice(bytes);
        self.wipe()?;
        self.0.blocking_write(PAGE, &record)
    }

    fn load(&mut self, region: NvmRegion, buf: &mut [u8]) -> Result<Option<usize>, Error> {
        assert_eq!(region, NvmRegion::Identity);
        let mut record = [0; SIZE];
        self.0.blocking_read(PAGE, &mut record)?;
        let len = usize::from(record[0]);
        if len > MAX_BLOB_LEN {
            return Ok(None);
        }
        buf[..len].copy_from_slice(&record[1..][..len]);
        Ok(Some(len))
    }
}
