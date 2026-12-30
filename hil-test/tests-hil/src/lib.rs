//! Network-side HIL fixture for lora-rs: a Semtech-UDP front end around
//! [`network::Network`], which services OTAA joins from the bench DUT and
//! emits typed events so host-side tests can assert on the RF/crypto path.

pub mod checks;
pub mod network;
pub mod region;
pub mod scenarios;

use network::{Downlink, HarnessEvent, Network, NetworkConfig, Uplink};
use semtech_udp::pull_resp::{self, PhyData, Time};
use semtech_udp::push_data::RxPk;
use semtech_udp::server_runtime::{Error, Event, UdpRuntime};
use semtech_udp::{CodingRate, MacAddress, Modulation, tx_ack};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::sync::mpsc;

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

pub struct Harness {
    udp: UdpRuntime,
    network: Network,
}

impl Harness {
    /// Bind the Semtech-UDP server and return the harness plus its event stream.
    pub async fn bind(
        addr: SocketAddr,
        config: NetworkConfig,
        expected_deveui: [u8; 8],
    ) -> Result<(Self, mpsc::UnboundedReceiver<HarnessEvent>), Box<dyn std::error::Error>> {
        let udp = UdpRuntime::new(addr).await?;
        let (network, events) = Network::new(config, expected_deveui);
        Ok((Self { udp, network }, events))
    }

    /// Service gateway traffic forever.
    pub async fn run(&mut self) {
        loop {
            match self.udp.recv().await {
                Event::NewClient((mac, addr)) => {
                    println!("gateway connected: {mac} from {addr}");
                    self.network.emit(HarnessEvent::GatewayConnected { mac });
                }
                Event::UpdateClient((mac, addr)) => {
                    println!("gateway readdressed: {mac} from {addr}");
                }
                Event::ClientDisconnected((mac, addr)) => {
                    println!("gateway disconnected: {mac} {addr}");
                }
                Event::PacketReceived(rxpk, mac) => {
                    println!(
                        "uplink from {mac}: {:.3} MHz {:?} rssi {} snr {} tmst {} [{}]",
                        rxpk.frequency(),
                        rxpk.datarate(),
                        rxpk.channel_rssi(),
                        rxpk.snr(),
                        rxpk.timestamp(),
                        hex(rxpk.data()),
                    );
                    if let Some(downlink) = self.network.handle_uplink(&uplink(&rxpk)) {
                        self.dispatch(downlink, mac);
                    }
                }
                Event::StatReceived(stat, mac) => {
                    println!("stat from {mac}: {stat:?}");
                }
                Event::UnableToParseUdpFrame(err, buf) => {
                    println!("parse error: {err} ({} bytes)", buf.len());
                }
                Event::NoClientWithMac(_pkt, mac) => {
                    println!("no client with mac {mac:?}");
                }
            }
        }
    }

    /// Hand a downlink to the gateway as a PULL_RESP and report the TX_ACK
    /// outcome as an event.
    fn dispatch(&mut self, downlink: Downlink, mac: MacAddress) {
        let txpk = pull_resp::TxPk {
            time: Time::by_tmst(downlink.tmst),
            freq: f64::from(downlink.freq_hz) / 1e6,
            rfch: 0,
            powe: self.network.region().downlink_power(),
            modu: Modulation::LORA,
            datr: downlink.datarate,
            codr: Some(CodingRate::_4_5),
            ipol: true,
            data: PhyData::new(downlink.data),
            fdev: None,
            prea: None,
            ncrc: Some(true),
        };
        let prepared_send = self.udp.prepare_downlink(txpk, mac);
        let events = self.network.events();
        tokio::spawn(async move {
            let result = match prepared_send.dispatch(Some(Duration::from_secs(10))).await {
                Ok(_) | Err(Error::Ack(tx_ack::Error::AdjustedTransmitPower(_, _))) => Ok(()),
                Err(e) => Err(format!("{e:?}")),
            };
            let _ = events.send(HarnessEvent::DispatchResult { id: downlink.id, result });
        });
    }
}

fn uplink(rxpk: &RxPk) -> Uplink {
    Uplink {
        data: rxpk.data().clone(),
        freq_hz: (rxpk.frequency() * 1e6).round() as u32,
        datarate: rxpk.datarate(),
        rssi: rxpk.channel_rssi(),
        tmst: rxpk.timestamp(),
    }
}
