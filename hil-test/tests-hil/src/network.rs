//! The network server the DUT talks to, without any I/O: uplinks in, at most
//! one scheduled downlink out per uplink, typed events on the side. The UDP
//! front end ([`crate::Harness`]) drives it.

use crate::hex;
use crate::region::Region;
use lora_hil_device_steps::APPKEY;
use lorawan::creator::{DataFrame, JoinAccept, Payload};
use lorawan::default_crypto::{DefaultCrypto, DefaultNetworkCrypto};
use lorawan::keys::{AES128, AppSKey, Crypto, NetworkCrypto, NwkSKey};
use lorawan::parser::{
    CfList, DataFrameType, DecryptedDataPayload, DecryptedJoinAcceptPayload, DevAddr, DevNonce,
    FrmPayload, JoinNonce, NetId, PhyPayload, parse as parse_lorawan,
};
use lorawan::types::DLSettings;
use semtech_udp::{DataRate, MacAddress};
use tokio::sync::mpsc;

pub const APP_KEY: AES128 = AES128(APPKEY);
pub const DEV_ADDR: DevAddr = DevAddr::from_wire_bytes(*b"HIL\x01");
pub const NET_ID: NetId = NetId::from_wire_bytes([0x00, 0x00, 0x01]);

const JOIN_ACCEPT_DELAY1_US: u32 = 5_000_000;

/// What the network should do with incoming JoinRequests.
#[derive(Clone, Debug, Default)]
pub enum JoinPolicy {
    /// Validate the MIC and answer with a well-formed JoinAccept.
    #[default]
    Accept,
    /// Stay silent: for tests asserting join failure on the device.
    Ignore,
    /// Answer with a JoinAccept whose MIC is corrupted: device must reject it.
    TamperMic,
}

/// Parameters carried by the JoinAccept, settable per scenario to validate
/// that the device actually adopts them.
#[derive(Clone, Debug)]
pub struct JoinAcceptParams {
    /// DLSettings byte: RX1DROffset in bits 6:4, RX2 datarate in bits 3:0.
    pub dl_settings: u8,
    /// RECEIVE_DELAY1 in seconds; RX2 opens one second later.
    pub rx_delay: u8,
    pub cf_list: Option<CfList>,
}

/// Which RX window a post-join data downlink targets.
#[derive(Clone, Copy, Debug)]
pub enum RxWindow {
    Rx1,
    Rx2,
}

/// An application downlink sent in answer to every MIC-valid data uplink,
/// timed and datarated from the `JoinAcceptParams`. A device that did not
/// adopt those parameters listens in the wrong place and misses it.
#[derive(Clone, Debug)]
pub struct UplinkResponse {
    pub payload: Vec<u8>,
    pub fport: u8,
    pub window: RxWindow,
    /// After a DlChannelReq: answer only uplinks on this channel, with RX1
    /// moved to the frequency the request named.
    pub dl_channel: Option<DlChannel>,
}

#[derive(Clone, Copy, Debug)]
pub struct DlChannel {
    pub uplink_hz: u32,
    pub downlink_hz: u32,
}

/// JoinNonce of the first accept and how to answer subsequent requests.
#[derive(Clone, Copy, Debug)]
pub enum JoinNonces {
    CountFrom(u32),
    Repeat(u32),
}

/// The script one scenario runs the network with.
#[derive(Clone, Debug)]
pub struct NetworkConfig {
    pub region: Region,
    pub policy: JoinPolicy,
    pub join_nonces: JoinNonces,
    pub join_params: JoinAcceptParams,
    /// One MAC command (CID and payload) sent in RX1 of each data uplink
    /// until the device answers it. Takes precedence over `uplink_response`.
    pub mac_request: Option<Vec<u8>>,
    pub uplink_response: Option<UplinkResponse>,
}

impl NetworkConfig {
    /// A plain network for `region`: accepts joins with the region's default
    /// parameters and sends nothing after that.
    pub fn new(region: Region) -> Self {
        Self {
            region,
            policy: JoinPolicy::Accept,
            join_nonces: JoinNonces::CountFrom(1),
            join_params: JoinAcceptParams {
                dl_settings: region.default_rx2_dr(),
                rx_delay: 1,
                cf_list: region.default_cf_list(),
            },
            mac_request: None,
            uplink_response: None,
        }
    }
}

/// Unique within a fixture, even if two packets have the same gateway timestamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DispatchId(pub(crate) u64);

/// Typed events for test assertions. Every event also carries enough detail
/// to debug a failed run from the transcript.
#[derive(Debug)]
pub enum HarnessEvent {
    GatewayConnected {
        mac: MacAddress,
    },
    JoinRequestReceived {
        dev_nonce: [u8; 2],
        freq_hz: u32,
        rssi: i32,
    },
    /// A JoinRequest whose MIC failed validation (foreign or corrupt).
    JoinRequestBadMic,
    JoinAcceptScheduled {
        id: DispatchId,
        join_nonce: u32,
        freq_hz: u32,
        tmst: u32,
    },
    /// TX_ACK (or power-adjusted ack) from the gateway for our downlink.
    DispatchResult {
        id: DispatchId,
        result: Result<(), String>,
    },
    /// The device's answer to `NetworkConfig::mac_request`, from the FOpts of
    /// the uplink reported by the `HeartbeatDecrypted` that follows.
    MacAnswer {
        f_opts: Vec<u8>,
    },
    HeartbeatDecrypted {
        fcnt: u32,
        fport: u8,
        payload: Vec<u8>,
        freq_hz: u32,
        datarate: DataRate,
    },
    /// The configured MAC command handed to the gateway.
    MacRequestScheduled {
        id: DispatchId,
        fcnt_down: u32,
        freq_hz: u32,
        tmst: u32,
    },
    /// Post-join data downlink handed to the gateway (see `UplinkResponse`).
    DataDownlinkScheduled {
        id: DispatchId,
        fcnt_down: u32,
        freq_hz: u32,
        tmst: u32,
    },
    /// Data uplink for our DevAddr that failed MIC (stale session?).
    DataBadMic {
        fcnt: u32,
    },
    /// Traffic from a device that isn't ours (busy RF neighborhood).
    ForeignTraffic,
}

/// An uplink as the gateway reports it. `tmst` is the gateway's microsecond
/// clock at the end of the frame.
#[derive(Clone, Debug)]
pub struct Uplink {
    pub data: Vec<u8>,
    pub freq_hz: u32,
    pub datarate: DataRate,
    pub rssi: i32,
    pub tmst: u32,
}

/// A downlink for the gateway to transmit when its clock reads `tmst`.
#[derive(Clone, Debug)]
pub struct Downlink {
    pub id: DispatchId,
    pub data: Vec<u8>,
    pub freq_hz: u32,
    pub datarate: DataRate,
    pub tmst: u32,
}

struct Session {
    nwk_skey: NwkSKey,
    app_skey: AppSKey,
    fcnt_down: u32,
}

pub struct Network {
    expected_deveui: [u8; 8],
    last_dispatch: u64,
    config: NetworkConfig,
    session: Option<Session>,
    mac_answered: bool,
    events: mpsc::UnboundedSender<HarnessEvent>,
}

/// Build the encrypted JoinAccept PHYPayload and the session keys it implies.
fn build_join_accept(
    join_nonce: JoinNonce,
    dev_nonce: DevNonce,
    params: &JoinAcceptParams,
    tamper_mic: bool,
) -> Result<(Vec<u8>, NwkSKey, AppSKey), String> {
    let accept = JoinAccept {
        join_nonce,
        net_id: NET_ID,
        dev_addr: DEV_ADDR,
        dl_settings: DLSettings::new(params.dl_settings),
        rx_delay: params.rx_delay,
        c_f_list: params.cf_list.clone(),
    };
    let crypto = DefaultNetworkCrypto::new(&APP_KEY);
    let mut buf = [0u8; 33];
    let mut phy = accept.build_into(&mut buf, &crypto).map_err(|e| format!("{e:?}"))?.to_vec();

    // Read our own frame back the way the device will, for the session keys.
    let device_crypto = DefaultCrypto::new(&APP_KEY);
    let mut round_trip = phy.clone();
    let decrypted = DecryptedJoinAcceptPayload::decrypt_in_place(&mut round_trip, &device_crypto)
        .map_err(|e| format!("{e:?}"))?;
    let nwk_skey = decrypted.derive_nwkskey(dev_nonce, &device_crypto);
    let app_skey = decrypted.derive_appskey(dev_nonce, &device_crypto);

    if tamper_mic {
        tamper(&mut phy, &device_crypto, &crypto);
    }
    Ok((phy, nwk_skey, app_skey))
}

/// Flip a MIC byte under the encryption, leaving every other field intact.
/// The network encrypts with the AES decrypt primitive, so the device-side
/// encrypt primitive opens the last block.
fn tamper(phy: &mut [u8], device_crypto: &DefaultCrypto, crypto: &DefaultNetworkCrypto) {
    let mic = phy.len() - 4;
    let block = phy.len() - 16;
    device_crypto.encrypt_block(&mut phy[block..]);
    phy[mic] ^= 0xFF;
    crypto.decrypt_block(&mut phy[block..]);
}

impl Network {
    pub fn new(
        config: NetworkConfig,
        expected_deveui: [u8; 8],
    ) -> (Self, mpsc::UnboundedReceiver<HarnessEvent>) {
        let (events, rx) = mpsc::unbounded_channel();
        (
            Self {
                expected_deveui,
                last_dispatch: 0,
                config,
                session: None,
                mac_answered: false,
                events,
            },
            rx,
        )
    }

    pub fn region(&self) -> Region {
        self.config.region
    }

    /// A handle for reporting what happens to downlinks after they leave.
    pub fn events(&self) -> mpsc::UnboundedSender<HarnessEvent> {
        self.events.clone()
    }

    pub fn emit(&self, ev: HarnessEvent) {
        println!("harness: {ev:?}");
        let _ = self.events.send(ev);
    }

    pub fn handle_uplink(&mut self, uplink: &Uplink) -> Option<Downlink> {
        let mut bytes = uplink.data.clone();
        match parse_lorawan(bytes.as_mut_slice()) {
            Ok(PhyPayload::JoinRequest(request)) => {
                // All bench devices share a key. An unrelated join must never
                // replace the session or count as a request from this DUT.
                if request.dev_eui().as_wire_bytes() != &self.expected_deveui {
                    self.emit(HarnessEvent::ForeignTraffic);
                    return None;
                }
                if !request.validate_mic(&DefaultCrypto::new(&APP_KEY)) {
                    self.emit(HarnessEvent::JoinRequestBadMic);
                    return None;
                }
                self.handle_join(request.dev_nonce(), uplink)
            }
            Ok(PhyPayload::Data(_)) => self.handle_data(uplink),
            Ok(other) => {
                println!("  unexpected uplink type: {other:?}");
                self.emit(HarnessEvent::ForeignTraffic);
                None
            }
            Err(e) => {
                println!("  unparseable LoRaWAN payload ({e:?}): {}", hex(&uplink.data));
                self.emit(HarnessEvent::ForeignTraffic);
                None
            }
        }
    }

    fn next_dispatch(&mut self) -> DispatchId {
        self.last_dispatch += 1;
        DispatchId(self.last_dispatch)
    }

    fn handle_join(&mut self, dev_nonce: DevNonce, uplink: &Uplink) -> Option<Downlink> {
        self.emit(HarnessEvent::JoinRequestReceived {
            dev_nonce: *dev_nonce.as_wire_bytes(),
            freq_hz: uplink.freq_hz,
            rssi: uplink.rssi,
        });
        let tamper = match self.config.policy {
            JoinPolicy::Accept => false,
            JoinPolicy::TamperMic => true,
            JoinPolicy::Ignore => return None,
        };

        // JoinAccept RX1 always uses offset 0: the accept itself is what
        // carries any nonstandard RX1DROffset to the device.
        let (freq_hz, datarate) = self.rx1(uplink, 0)?;
        let join_nonce = match self.config.join_nonces {
            JoinNonces::CountFrom(ref mut next) => {
                let current = *next;
                *next += 1;
                current
            }
            JoinNonces::Repeat(value) => value,
        };
        assert!(join_nonce <= 0xff_ffff);
        let accept = build_join_accept(
            JoinNonce::from_value(join_nonce),
            dev_nonce,
            &self.config.join_params,
            tamper,
        );
        let (data, nwk_skey, app_skey) = match accept {
            Ok(accept) => accept,
            Err(e) => {
                println!("  failed to build JoinAccept: {e}");
                return None;
            }
        };

        self.session = Some(Session { nwk_skey, app_skey, fcnt_down: 0 });
        self.mac_answered = false;
        let tmst = uplink.tmst.wrapping_add(JOIN_ACCEPT_DELAY1_US);
        let id = self.next_dispatch();
        self.emit(HarnessEvent::JoinAcceptScheduled { id, join_nonce, freq_hz, tmst });
        Some(Downlink { id, data, freq_hz, datarate, tmst })
    }

    fn handle_data(&mut self, uplink: &Uplink) -> Option<Downlink> {
        let mut bytes = uplink.data.clone();
        let Ok(PhyPayload::Data(data)) = parse_lorawan(bytes.as_mut_slice()) else { return None };
        let fhdr = data.fhdr();
        let Some(session) = self.session.as_ref().filter(|_| fhdr.dev_addr() == DEV_ADDR) else {
            self.emit(HarnessEvent::ForeignTraffic);
            return None;
        };
        let fcnt = u32::from(fhdr.fcnt());
        let nwk_crypto = DefaultCrypto::new(session.nwk_skey.inner());
        let app_crypto = DefaultCrypto::new(session.app_skey.inner());
        if !data.validate_mic(&nwk_crypto, fcnt) {
            self.emit(HarnessEvent::DataBadMic { fcnt });
            return None;
        }
        let fport = data.f_port().unwrap_or(0);
        let f_opts = fhdr.f_opts().to_vec();
        let payload = match DecryptedDataPayload::decrypt_in_place(
            bytes.as_mut_slice(),
            Some(&nwk_crypto),
            Some(&app_crypto),
            fcnt,
        ) {
            Ok(decrypted) => match decrypted.frm_payload() {
                FrmPayload::Data(bytes) => bytes.to_vec(),
                _ => Vec::new(),
            },
            Err(e) => {
                println!("  data uplink decrypt failed: {e:?}");
                return None;
            }
        };

        // A request and its answer share a CID.
        let pending = self.config.mac_request.clone().filter(|_| !self.mac_answered);
        let answered = pending.as_ref().is_some_and(|request| f_opts.first() == Some(&request[0]));
        if answered {
            self.mac_answered = true;
            self.emit(HarnessEvent::MacAnswer { f_opts });
        }
        self.emit(HarnessEvent::HeartbeatDecrypted {
            fcnt,
            fport,
            payload,
            freq_hz: uplink.freq_hz,
            datarate: uplink.datarate,
        });

        if let Some(request) = pending.filter(|_| !answered) {
            return self.send_mac_request(&request, uplink);
        }
        let response = self.config.uplink_response.clone()?;
        self.respond_to_uplink(&response, uplink)
    }

    fn send_mac_request(&mut self, request: &[u8], uplink: &Uplink) -> Option<Downlink> {
        let (freq_hz, datarate) = self.rx1(uplink, self.rx1_dr_offset())?;
        let tmst = uplink.tmst.wrapping_add(self.rx1_delay_us());
        let (fcnt_down, data) = self.build_data_downlink(Payload::MacCommands(request))?;
        let id = self.next_dispatch();
        self.emit(HarnessEvent::MacRequestScheduled { id, fcnt_down, freq_hz, tmst });
        Some(Downlink { id, data, freq_hz, datarate, tmst })
    }

    fn respond_to_uplink(&mut self, resp: &UplinkResponse, uplink: &Uplink) -> Option<Downlink> {
        if resp.dl_channel.is_some_and(|ch| ch.uplink_hz != uplink.freq_hz) {
            return None;
        }
        let (freq_hz, datarate, delay_us) = match resp.window {
            RxWindow::Rx1 => {
                let (freq_hz, datarate) = self.rx1(uplink, self.rx1_dr_offset())?;
                let freq_hz = resp.dl_channel.map_or(freq_hz, |ch| ch.downlink_hz);
                (freq_hz, datarate, self.rx1_delay_us())
            }
            RxWindow::Rx2 => {
                let dr = self.config.join_params.dl_settings & 0x0F;
                let Some((freq_hz, datarate)) = self.config.region.rx2(dr) else {
                    println!("  RX2 DR{dr} unsupported, no downlink");
                    return None;
                };
                (freq_hz, datarate, self.rx1_delay_us() + 1_000_000)
            }
        };
        let tmst = uplink.tmst.wrapping_add(delay_us);
        let f_port = core::num::NonZeroU8::new(resp.fport).expect("application FPort");
        let (fcnt_down, data) =
            self.build_data_downlink(Payload::Data { f_port, data: &resp.payload })?;
        let id = self.next_dispatch();
        self.emit(HarnessEvent::DataDownlinkScheduled { id, fcnt_down, freq_hz, tmst });
        Some(Downlink { id, data, freq_hz, datarate, tmst })
    }

    /// Build the session's next downlink, consuming an FCntDown.
    fn build_data_downlink(&mut self, payload: Payload<'_>) -> Option<(u32, Vec<u8>)> {
        let session = self.session.as_mut()?;
        let fcnt = session.fcnt_down;
        let frame = DataFrame {
            frame_type: DataFrameType::UnconfirmedDown,
            dev_addr: DEV_ADDR,
            fcnt,
            payload,
            ..Default::default()
        };
        let mut buf = [0u8; 64];
        let nwk_crypto = DefaultCrypto::new(session.nwk_skey.inner());
        let app_crypto = DefaultCrypto::new(session.app_skey.inner());
        match frame.build_into(&mut buf, &nwk_crypto, Some(&app_crypto)) {
            Ok(phy) => {
                session.fcnt_down += 1;
                Some((fcnt, phy.to_vec()))
            }
            Err(e) => {
                println!("  data downlink build failed: {e:?}");
                None
            }
        }
    }

    fn rx1(&self, uplink: &Uplink, dr_offset: u8) -> Option<(u32, DataRate)> {
        let rx1 = self.config.region.rx1(uplink.freq_hz, uplink.datarate, dr_offset);
        if rx1.is_none() {
            println!(
                "  {} Hz {:?} is not a {:?} uplink, no downlink",
                uplink.freq_hz, uplink.datarate, self.config.region
            );
        }
        rx1
    }

    fn rx1_dr_offset(&self) -> u8 {
        (self.config.join_params.dl_settings >> 4) & 0x07
    }

    fn rx1_delay_us(&self) -> u32 {
        u32::from(self.config.join_params.rx_delay.max(1)) * 1_000_000
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region::{EU868_EXTRA_CHANNELS, eu868_cf_list};

    const JOIN_NONCE: JoinNonce = JoinNonce::from_wire_bytes([1, 0, 0]);
    const DEV_NONCE: DevNonce = DevNonce::from_wire_bytes([0x3D, 0xA8]);

    fn accept(params: &JoinAcceptParams, tamper: bool) -> Vec<u8> {
        build_join_accept(JOIN_NONCE, DEV_NONCE, params, tamper).unwrap().0
    }

    #[test]
    fn us915_accept_pins_subband_2() {
        let mut phy = accept(&NetworkConfig::new(Region::Us915).join_params, false);
        assert_eq!(phy.len(), 33);
        let crypto = DefaultCrypto::new(&APP_KEY);
        let decrypted =
            DecryptedJoinAcceptPayload::check_mic_and_decrypt_in_place(&mut phy, &crypto).unwrap();
        assert_eq!(decrypted.dev_addr(), DEV_ADDR);
        let Some(CfList::FixedChannel(mask)) = decrypted.c_f_list() else {
            panic!("expected type-1 CFList, got {:?}", decrypted.c_f_list());
        };
        for ch in 0..72 {
            let expected = (8..16).contains(&ch) || ch == 65;
            assert_eq!(mask.is_enabled(ch).unwrap(), expected, "channel {ch}");
        }
    }

    #[test]
    fn eu868_accept_carries_a_frequency_list_only_when_asked() {
        let mut params = NetworkConfig::new(Region::Eu868).join_params;
        assert_eq!(accept(&params, false).len(), 17);

        params.cf_list = Some(eu868_cf_list());
        let mut phy = accept(&params, false);
        let crypto = DefaultCrypto::new(&APP_KEY);
        let decrypted =
            DecryptedJoinAcceptPayload::check_mic_and_decrypt_in_place(&mut phy, &crypto).unwrap();
        let Some(CfList::DynamicChannel(freqs)) = decrypted.c_f_list() else {
            panic!("expected type-0 CFList, got {:?}", decrypted.c_f_list());
        };
        assert_eq!(freqs.map(|f| f.hz()), EU868_EXTRA_CHANNELS);
    }

    #[test]
    fn tampering_breaks_the_mic_and_nothing_else() {
        for region in [Region::Us915, Region::Eu868] {
            let params = NetworkConfig::new(region).join_params;
            let crypto = DefaultCrypto::new(&APP_KEY);
            let mut phy = accept(&params, true);
            let decrypted =
                DecryptedJoinAcceptPayload::decrypt_in_place(&mut phy, &crypto).unwrap();
            assert!(!decrypted.validate_mic(&crypto));
            assert_eq!(decrypted.dev_addr(), DEV_ADDR);
            assert_eq!(decrypted.c_f_list(), params.cf_list);
        }
    }

    #[test]
    fn join_accept_carries_params() {
        let params = JoinAcceptParams {
            dl_settings: 0x2A,
            rx_delay: 3,
            ..NetworkConfig::new(Region::Us915).join_params
        };
        let mut phy = accept(&params, false);
        let crypto = DefaultCrypto::new(&APP_KEY);
        let decrypted =
            DecryptedJoinAcceptPayload::check_mic_and_decrypt_in_place(&mut phy, &crypto).unwrap();
        let dl = decrypted.dl_settings();
        assert_eq!(dl.rx1_dr_offset(), 2);
        assert_eq!(dl.rx2_data_rate() as u8, 10);
        assert_eq!(decrypted.rx_delay(), 3);
    }
}
