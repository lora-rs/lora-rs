#![no_std]

#[cfg(all(feature = "nucleo-wl55jc", feature = "wio-e5-mini"))]
compile_error!("pick one board feature");
#[cfg(not(any(feature = "nucleo-wl55jc", feature = "wio-e5-mini")))]
compile_error!("pick a board feature: nucleo-wl55jc or wio-e5-mini");
#[cfg(all(feature = "us915", feature = "eu868"))]
compile_error!("pick one region feature");
#[cfg(not(any(feature = "us915", feature = "eu868")))]
compile_error!("pick a region feature: us915 or eu868");

pub mod iv;
