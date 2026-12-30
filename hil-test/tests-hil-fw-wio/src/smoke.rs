//! RAM-only radio initialization and SPI readback. Stays in standby.
#![no_std]
#![no_main]

mod board;

use board::{init, RADIO};
use defmt_rtt as _;
use embassy_time::{with_timeout, Delay, Duration};
use embedded_hal_async::spi::SpiDevice;
use lora_phy::{sx126x::Sx126x, LoRa};

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    semihosting::process::abort()
}

#[embassy_executor::main]
async fn main(_spawner: embassy_executor::Spawner) {
    let (mut spi, iv, _) = init();
    let radio = Sx126x::new(&mut spi, iv, RADIO);
    with_timeout(Duration::from_secs(3), LoRa::new(radio, true, Delay))
        .await
        .expect("radio busy timeout")
        .expect("radio initialization failed");

    // ReadRegister, LoRa sync word MSB/LSB at 0x0740, one dummy byte.
    let mut frame = [0x1d, 0x07, 0x40, 0, 0, 0];
    spi.transfer_in_place(&mut frame).await.unwrap();
    let word = u16::from_be_bytes([frame[4], frame[5]]);
    defmt::info!("SX1262 sync word {=u16:#06x}", word);
    assert_eq!(word, 0x3444);
    // GetDeviceErrors returns a status byte followed by the error flags.
    // This includes oscillator startup and calibration failures.
    let mut errors = [0x17, 0, 0, 0];
    spi.transfer_in_place(&mut errors).await.unwrap();
    let flags = u16::from_be_bytes([errors[2], errors[3]]);
    defmt::info!("SX1262 device errors {=u16:#06x}", flags);
    assert_eq!(flags, 0);
    semihosting::process::exit(0);
}
