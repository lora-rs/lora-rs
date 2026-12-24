use super::{
    FcntUp, Response, SendData,
    otaa::{DevNonce, NetworkCredentials},
    pending_answers::PendingAnswers,
    uplink,
};
use crate::radio::ModulationSupport;
use crate::radio::RadioBuffer;
use crate::region::constants::{ADR_ACK_DELAY, ADR_ACK_LIMIT, MAX_FCNT_GAP};
use crate::{AppSKey, DeviceHandler, Downlink, NwkSKey, region};
use core::num::NonZeroU8;
use heapless::Vec;
use lorawan::creator::{DataFrame, Payload};
use lorawan::maccommandcreator::{
    DevStatusAnsCreator, DlChannelAnsCreator, DutyCycleAnsCreator, LinkADRAnsCreator,
    NewChannelAnsCreator, RXParamSetupAnsCreator, RXTimingSetupAnsCreator, TXParamSetupAnsCreator,
};
use lorawan::maccommands::{DownlinkMacCommand, LinkADRReqPayload};
use lorawan::maccommands::{
    MacCommands, SerializableMacCommand, parse_downlink_mac_commands, parse_uplink_mac_commands,
};
use lorawan::parser::{
    DataFrameType, DecryptedDataPayload, DecryptedJoinAcceptPayload, DevAddr, EncryptedDataPayload,
    FrmPayload,
};
use lorawan::{
    default_crypto::DefaultCrypto,
    packet_length::phy::{
        MHDR_LEN, MIC_LEN,
        mac::{
            FPORT_LEN,
            fhdr::{FHDR_MIN_LEN, FOPTS_MAX_LEN},
        },
    },
    types::{ChannelMask, DR},
};

#[cfg(feature = "certification")]
use super::DeviceEvent;

/// The application payload part of an uplink frame.
enum AppPayload<'a> {
    /// Application data on the given port.
    Data { f_port: NonZeroU8, data: &'a [u8] },
    /// The application requested FPort 0: no application data, the queued
    /// MAC commands are sent as the FRMPayload.
    FPort0,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "defmt-03", derive(defmt::Format))]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Session {
    pub uplink: uplink::Uplink,
    /// Staged package answers, which go out as their own uplink.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub(crate) answers: PendingAnswers,
    pub confirmed: bool,
    pub nwkskey: NwkSKey,
    pub appskey: AppSKey,
    pub devaddr: DevAddr,
    pub fcnt_up: u32,
    /// Frame counter of the last accepted downlink, or `None` before the first
    /// downlink of the session. Only the low 16 bits of the counter are on the
    /// wire; the high 16 bits kept here are used to rebuild the full value.
    fcnt_down: Option<u32>,
    /// Uplinks since the last accepted downlink; used for ADRACKReq / ADR backoff.
    pub(crate) adr_ack_cnt: u32,
    /// The Class C join completion is pending: prepared uplinks stay
    /// confirmed until the network's first downlink.
    #[cfg(feature = "class-c")]
    #[cfg_attr(feature = "serde", serde(default))]
    pub(crate) class_c_join_pending: bool,
    /// Transmissions already made at the current FCntUp. Set by `Mac::send`
    /// and consumed by `rx2_complete` to implement NbTrans retransmission.
    #[cfg_attr(feature = "serde", serde(default))]
    pub(crate) retransmissions: u8,
    #[cfg(feature = "certification")]
    /// Whether to override confirmation bit for sent frames
    pub override_confirmed: Option<bool>,
    #[cfg(feature = "certification")]
    /// Applicative downlink frame counter
    pub rx_app_cnt: u16,
    /// Whether the last prepared uplink dropped non-empty application data.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub(crate) app_payload_dropped: bool,
    /// GPS time provided in the last `DeviceTimeAns` downlink MAC command.
    #[cfg_attr(feature = "serde", serde(skip))]
    device_time: Option<super::DeviceTime>,
    /// Link check answer provided in the last `LinkCheckAns` downlink MAC
    /// command.
    #[cfg_attr(feature = "serde", serde(skip))]
    link_check_answer: Option<super::LinkCheckAnswer>,
}

#[derive(Clone, Debug)]
#[cfg_attr(feature = "defmt-03", derive(defmt::Format))]
pub struct SessionKeys {
    pub nwkskey: NwkSKey,
    pub appskey: AppSKey,
    pub devaddr: DevAddr,
}

impl From<Session> for SessionKeys {
    fn from(session: Session) -> Self {
        Self { nwkskey: session.nwkskey, appskey: session.appskey, devaddr: session.devaddr }
    }
}

impl Session {
    pub fn derive_new(
        decrypt: &DecryptedJoinAcceptPayload<'_>,
        devnonce: DevNonce,
        credentials: &NetworkCredentials,
    ) -> Self {
        Self::new(
            decrypt.derive_nwkskey(devnonce, &DefaultCrypto::new(credentials.appkey().inner())),
            decrypt.derive_appskey(devnonce, &DefaultCrypto::new(credentials.appkey().inner())),
            decrypt.dev_addr(),
        )
    }

    pub fn new(nwkskey: NwkSKey, appskey: AppSKey, devaddr: DevAddr) -> Self {
        Self {
            nwkskey,
            appskey,
            devaddr,
            confirmed: false,
            fcnt_down: None,
            fcnt_up: 0,
            adr_ack_cnt: 0,
            #[cfg(feature = "class-c")]
            class_c_join_pending: false,
            retransmissions: 0,
            uplink: uplink::Uplink::default(),
            answers: PendingAnswers::default(),

            #[cfg(feature = "certification")]
            override_confirmed: None,
            #[cfg(feature = "certification")]
            rx_app_cnt: 0,
            app_payload_dropped: false,
            device_time: None,
            link_check_answer: None,
        }
    }

    pub fn devaddr(&self) -> &DevAddr {
        &self.devaddr
    }
    pub fn appskey(&self) -> &AppSKey {
        &self.appskey
    }
    #[deprecated(since = "0.12.2", note = "Please use `self.nwkskey` instead")]
    pub fn newskey(&self) -> &NwkSKey {
        &self.nwkskey
    }

    pub fn nwkskey(&self) -> &NwkSKey {
        &self.nwkskey
    }

    /// Frame counter of the last accepted downlink, or `None` before the first
    /// downlink of the session.
    pub fn fcnt_down(&self) -> Option<u32> {
        self.fcnt_down
    }

    /// The FCntUp counter is full: no further uplink can be prepared.
    pub(crate) fn fcnt_up_exhausted(&self) -> bool {
        self.fcnt_up == 0xFFFF_FFFF
    }

    pub fn get_session_keys(&self) -> Option<SessionKeys> {
        Some(SessionKeys { nwkskey: self.nwkskey, appskey: self.appskey, devaddr: self.devaddr })
    }
}

impl Session {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn handle_rx<const N: usize, const D: usize>(
        &mut self,
        region: &mut region::Configuration,
        configuration: &mut super::Configuration,
        #[cfg(feature = "certification")] certification: &mut super::certification::Certification,
        #[cfg(feature = "multicast")] multicast: &mut super::multicast::Multicast,
        scheduler: &mut super::scheduler::Scheduler,
        rx: &mut RadioBuffer<N>,
        dl: &mut Vec<Downlink, D>,
        max_payload_len: u8,
        snr: i8,
        ignore_mac: bool,
        handler: &impl DeviceHandler,
        support: ModulationSupport,
    ) -> Response {
        let bytes = rx.as_mut_for_read();
        if let Ok(encrypted_data) = EncryptedDataPayload::parse(bytes) {
            {
                // Drop oversized packets which exceed the maximum allowed
                // transmission time defined by PHY layer.
                // Note that maximum defined size applies to MacPayload, but
                // DataPayload includes MHDR and MIC.
                let payload_len = encrypted_data.as_bytes().len();
                if payload_len > max_payload_len as usize + MHDR_LEN + MIC_LEN {
                    info!("Dropping oversized payload.");
                    let bound =
                        scheduler.repetition_bound(self.class_c_join_pending(), configuration);
                    return self.rx2_complete(bound, configuration, region, support);
                }
            }

            // MAC commands may not be in both FOpts and the FPort 0 FRMPayload.
            // Drop these invalid frames without any processing.
            if !encrypted_data.fhdr().f_opts().is_empty() && encrypted_data.f_port() == Some(0) {
                debug!(
                    "Dropping frame with MAC commands in both FOpts and the FPort 0 FRMPayload."
                );
                return Response::NoUpdate;
            }

            // If ignore_mac is false, we're dealing with Class A downlink and
            // therefore can clear uplinks which need to be retained for acknowledgment
            if !ignore_mac {
                self.uplink.clear_mac_commands(false);
            }

            #[cfg(feature = "certification")]
            {
                // RxAppCnt counts applicative downlinks:
                // - frames with FPort > 0
                // - empty frames (no FPort, or FPort 0) with the FCtrl ACK bit set,
                //   which the certification spec considers an applicative downlink
                let ack = encrypted_data.fhdr().fctrl().ack();
                let is_app_downlink = match encrypted_data.f_port() {
                    Some(port) => port > 0 || (port == 0 && ack),
                    None => ack,
                };
                if is_app_downlink {
                    self.rx_app_cnt += 1;
                }
            }
            // A multicast frame is one to the address of a group of this device,
            // on a port of the multicast range. Anything else on these ports
            // takes the unicast path, so a device that is in no group (always
            // the case for nb_device) is not affected by the multicast layer.
            #[cfg(feature = "multicast")]
            if let Some(port) = encrypted_data.f_port()
                && multicast.is_in_range(port)
                && multicast.matching_session(encrypted_data.fhdr().mc_addr()).is_some()
            {
                return multicast.handle_rx(dl, bytes).into();
            }
            let confirmed = encrypted_data.is_confirmed();
            let Some(fcnt) = next_fcnt_down(self.fcnt_down, encrypted_data.fhdr().fcnt()) else {
                return Response::NoUpdate;
            };
            let nwk_crypto = DefaultCrypto::new(self.nwkskey.inner());
            let app_crypto = DefaultCrypto::new(self.appskey.inner());
            if encrypted_data.validate_mic(&nwk_crypto, fcnt) {
                self.fcnt_down = Some(fcnt);
                // Any accepted downlink confirms connectivity for ADR.
                self.adr_ack_cnt = 0;
                #[cfg(feature = "class-c")]
                {
                    // The network's first downlink ends the Class C join
                    // completion.
                    self.class_c_join_pending = false;
                }
                // We can safely unwrap here because we already validated the MIC
                let decrypted = DecryptedDataPayload::decrypt_in_place(
                    bytes,
                    Some(&nwk_crypto),
                    Some(&app_crypto),
                    fcnt,
                )
                .unwrap();

                if !ignore_mac {
                    // MAC commands may be in the FHDR or the FRMPayload
                    self.handle_downlink_macs(
                        configuration,
                        region,
                        parse_downlink_mac_commands(decrypted.fhdr().f_opts()),
                        snr,
                        handler,
                        support,
                        scheduler,
                    );
                    if let FrmPayload::MacCommands(mac_cmds) = decrypted.frm_payload() {
                        self.handle_downlink_macs(
                            configuration,
                            region,
                            parse_downlink_mac_commands(mac_cmds),
                            snr,
                            handler,
                            support,
                            scheduler,
                        );
                    }
                }

                if confirmed {
                    // A downlink received in an RXC listen must be acknowledged
                    // right away; the others wait for the next uplink.
                    self.uplink.set_downlink_confirmation(ignore_mac);
                }

                return if self.fcnt_up_exhausted() && self.retransmissions == 0 {
                    // The FCntUp counter is full and there's nothing pending,
                    // just expire the session.
                    Response::SessionExpired
                } else {
                    // An accepted downlink ends any retransmission cycle; the
                    // in-flight uplink's FCntUp was already consumed when the
                    // frame was prepared, so it is not consumed again here.
                    self.retransmissions = 0;
                    if let (Some(fport), FrmPayload::Data(data)) =
                        (decrypted.f_port(), decrypted.frm_payload())
                    {
                        #[cfg(feature = "certification")]
                        if certification.fport(fport) {
                            use crate::mac::certification::Response::*;
                            // The answer goes out as a regular uplink and carries
                            // the MAC answers queued above in FOpts, so only
                            // what the current DR leaves after the FHDR, FOpts
                            // and FPort is available for it.
                            let max_frm_payload_len = (configuration.max_uplink_payload_len(region)
                                as usize)
                                .saturating_sub(
                                    FHDR_MIN_LEN + self.uplink.mac_commands().len() + FPORT_LEN,
                                );
                            match certification.handle_message(
                                data,
                                self.rx_app_cnt,
                                max_frm_payload_len,
                                handler.firmware_version(),
                                &mut self.answers,
                            ) {
                                AdrBitChange(adr) => configuration.set_adr(adr),
                                RegionalDutyCycleCtrl(enabled) => {
                                    scheduler.set_duty_cycle_enforcement(enabled);
                                }
                                DutJoinReq => {
                                    return Response::DeviceHandler(DeviceEvent::ResetMac);
                                }
                                DutResetReq => {
                                    return Response::DeviceHandler(DeviceEvent::ResetDevice);
                                }
                                DutFPort224DisableReq => {
                                    return Response::DeviceHandler(DeviceEvent::DisableFPort224);
                                }
                                LinkCheckReq => {
                                    return Response::LinkCheckReq;
                                }
                                DeviceTimeReq => {
                                    return Response::DeviceTimeReq;
                                }
                                TxFramesCtrlReq(ftype) => {
                                    // None is a no-op, allowing network to trigger uplinks
                                    if ftype.is_some() {
                                        self.override_confirmed = ftype
                                    }
                                }
                                SwitchClass(class) => {
                                    debug!("SwitchClassReq: class {}", class);
                                    return Response::DeviceHandler(DeviceEvent::SwitchClass(
                                        class,
                                    ));
                                }
                                CertificationAnswerSent => {
                                    return Response::UplinkStaged;
                                }
                                NoUpdate => return Response::NoUpdate,
                            }
                        }
                        // Without the McKEKey there is no remote setup, and the
                        // port is an application port like any other.
                        #[cfg(feature = "multicast")]
                        if multicast.is_remote_setup_port(fport) && multicast.mc_k_e_key.is_some() {
                            return multicast.handle_setup_message(data, &mut self.answers).into();
                        }

                        // heapless Vec from slice fails only if slice is too large.
                        // A data FRM payload will never exceed 256 bytes.
                        let data = Vec::from_slice(data).unwrap();
                        // TODO: propagate error type when heapless vec is full?
                        let _ = dl.push(Downlink { data, fport });
                    }
                    Response::DownlinkReceived(fcnt)
                };
            }
        }
        Response::NoUpdate
    }

    /// Whether the Class C join completion is pending: the network's first
    /// downlink has not arrived. False without the class-c feature.
    pub(crate) fn class_c_join_pending(&self) -> bool {
        #[cfg(feature = "class-c")]
        let pending = self.class_c_join_pending;
        #[cfg(not(feature = "class-c"))]
        let pending = false;
        pending
    }

    pub(crate) fn rx2_complete(
        &mut self,
        repetition_bound: u8,
        configuration: &mut super::Configuration,
        region: &mut region::Configuration,
        support: ModulationSupport,
    ) -> Response {
        // Retransmissions reuse the prepared frame, so no FCntUp check here;
        // the session expires when the next uplink cannot be prepared.
        let retransmit = self.retransmissions > 0 && self.retransmissions < repetition_bound;

        if retransmit {
            self.retransmissions += 1;
            // Confirmed repetitions wait RETRANSMIT_TIMEOUT; unconfirmed ones do not.
            return if self.confirmed {
                Response::RetransmitConfirmed
            } else {
                Response::Retransmit
            };
        }

        self.finalize_frame(configuration, region, support)
    }

    /// Finalize the current frame without further retransmissions:
    /// - reset the repetition counter
    /// - advance the ADR bookkeeping
    /// - produce the terminal response
    pub(crate) fn finalize_frame(
        &mut self,
        configuration: &mut super::Configuration,
        region: &mut region::Configuration,
        support: ModulationSupport,
    ) -> Response {
        self.retransmissions = 0;
        // ADRACKCnt counts uplink frames, not transmissions: it advances
        // once per completed frame.
        if configuration.adr_enabled {
            self.adr_ack_cnt = self.adr_ack_cnt.saturating_add(1);
            // After ADR_ACK_LIMIT + N*ADR_ACK_DELAY uplinks without a downlink,
            // raise TX power and then step down the data rate to try to regain
            // connectivity.
            if self.adr_ack_cnt >= (ADR_ACK_LIMIT + ADR_ACK_DELAY) as u32 {
                let past_limit = self.adr_ack_cnt - ADR_ACK_LIMIT as u32;
                if past_limit.is_multiple_of(ADR_ACK_DELAY as u32) {
                    if past_limit == ADR_ACK_DELAY as u32 {
                        // First backoff step: raise TX power to the maximum.
                        configuration.tx_power = region.check_tx_power(0).flatten();
                    } else {
                        let min = configuration.min_datarate(region);
                        match next_lower_datarate(support, region, configuration.data_rate, min) {
                            Some(mut dr) => {
                                // In case next step has no enabled channel:
                                // re-enable the default channels, raise TX power to the maximum
                                // and settle on the highest usable rate to recover.
                                if !region
                                    .channel_mask_validate(&region.channel_mask_get(), Some(dr))
                                {
                                    region.enable_default_channels();
                                    configuration.tx_power = region.check_tx_power(0).flatten();
                                    dr = region
                                        .highest_supported_datarate(&region.channel_mask_get(), dr)
                                        .expect("the default channels carry DR0");
                                }
                                configuration.data_rate = dr;
                            }
                            // At the default data rate, the backoff step re-enables
                            // the region's default channels and resets NbTrans to 1
                            // so a device left in a silent network stops
                            // retransmitting every frame.
                            None => {
                                region.enable_default_channels();
                                configuration.nb_trans = 1;
                            }
                        }
                    }
                }
            }
        }

        if self.confirmed {
            Response::NoAck
        } else {
            Response::RxComplete
        }
    }

    /// Assemble a data uplink frame and write it to `tx_buffer`.
    ///
    /// `data` carries the FPort and application data.
    ///
    /// The frame consumes the next FCntUp when it is prepared: retransmissions
    /// reuse the buffer (and the FCntUp) without preparing again, and a
    /// downlink accepted mid-cycle can neither skip a counter value nor
    /// consume it twice.
    pub(crate) fn prepare_buffer<const N: usize>(
        &mut self,
        data: &SendData<'_>,
        tx_buffer: &mut RadioBuffer<N>,
        configuration: &super::Configuration,
        max_mac_payload_len: u8,
    ) -> Result<FcntUp, super::Error> {
        let app_payload = match NonZeroU8::new(data.fport) {
            Some(f_port) => AppPayload::Data { f_port, data: data.data },
            None if data.data.is_empty() => AppPayload::FPort0,
            None => return Err(super::Error::DataOnFPortZero),
        };
        // The FCntUp counter is full, no further uplink can be prepared.
        if self.fcnt_up_exhausted() {
            return Err(super::Error::SessionExpired);
        }
        let max_frm_payload =
            max_mac_payload_len.saturating_sub(FHDR_MIN_LEN as u8 + FPORT_LEN as u8) as usize;
        // Rejected before FCntUp or the pending ACK is spent: a frame that
        // never goes out must not consume either.
        if let AppPayload::Data { data, .. } = &app_payload {
            let queued = self.uplink.mac_commands().len();
            if keeps_app_payload(queued, max_frm_payload) && data.len() > max_frm_payload - queued {
                return Err(super::Error::PayloadTooLarge);
            }
        }
        // The FCntUp is consumed when the frame is prepared: retransmissions
        // reuse the prepared frame, and a downlink accepted mid-cycle neither
        // skips a value nor consumes it twice.
        let fcnt = self.fcnt_up;
        self.fcnt_up = self.fcnt_up.saturating_add(1);

        let ack = self.uplink.confirms_downlink();
        if ack {
            self.uplink.clear_downlink_confirmation();
        }

        let adr = configuration.adr_enabled;
        // ADRACKReq asks the network for a downlink so ADR can keep working.
        // It stays set until a downlink is received, including at the lowest
        // data rate.
        let adr_ack_req = adr && self.adr_ack_cnt >= ADR_ACK_LIMIT as u32;

        self.confirmed = data.confirmed;
        #[cfg(feature = "class-c")]
        if self.class_c_join_pending {
            // The Class C join completion: confirmed uplinks until the
            // network's first downlink.
            self.confirmed = true;
        }
        #[cfg(feature = "certification")]
        if let Some(v) = self.override_confirmed {
            self.confirmed = v;
        }

        // MAC answers take priority over application data. If they fit in
        // FOpts, keep the application payload. Otherwise send them in FPort 0
        // and truncate only at the current data rate's maximum payload.
        let mac_commands = self.uplink.mac_commands();
        let (keep_app_payload, mac_commands_len) = uplink_payload_plan(
            matches!(&app_payload, AppPayload::Data { .. }),
            mac_commands,
            max_mac_payload_len,
        );
        self.app_payload_dropped = false;
        let (f_opts, payload) = match app_payload {
            AppPayload::Data { f_port, data } if keep_app_payload => {
                (mac_commands, Payload::Data { f_port, data })
            }
            AppPayload::Data { data, .. } => {
                self.app_payload_dropped = !data.is_empty();
                (&[][..], Self::mac_commands_payload(&mac_commands[..mac_commands_len]))
            }
            // FPort 0: the queued MAC commands are sent as the FRMPayload.
            AppPayload::FPort0 => {
                (&[][..], Self::mac_commands_payload(&mac_commands[..mac_commands_len]))
            }
        };
        let frame = DataFrame {
            frame_type: if self.confirmed {
                DataFrameType::ConfirmedUp
            } else {
                DataFrameType::UnconfirmedUp
            },
            dev_addr: self.devaddr,
            adr,
            adr_ack_req,
            ack,
            f_pending: false,
            fcnt,
            f_opts,
            payload,
        };
        let mut buf = [0u8; 256];
        let nwk_crypto = DefaultCrypto::new(self.nwkskey.inner());
        let app_crypto = DefaultCrypto::new(self.appskey.inner());
        match frame.build_into(&mut buf, &nwk_crypto, Some(&app_crypto)) {
            Ok(packet) => {
                tx_buffer.clear();
                tx_buffer.extend_from_slice(packet).unwrap();
            }
            // The payload cap, FOpts handling and supplied app key rule out
            // every build_into error, so there is nothing to propagate.
            Err(e) => unreachable!("build_into cannot fail here, got {:?}", e),
        }
        self.uplink.clear_mac_commands(true);
        Ok(fcnt)
    }

    /// FPort 0 carries MAC commands in the FRMPayload; an empty command list
    /// omits FPort and FRMPayload altogether.
    fn mac_commands_payload(cmds: &[u8]) -> Payload<'_> {
        if cmds.is_empty() {
            Payload::None
        } else {
            Payload::MacCommands(cmds)
        }
    }

    /// The GPS time received in the last `DeviceTimeAns` downlink MAC command,
    /// if any.
    /// Clears the stored value.
    pub(crate) fn take_device_time(&mut self) -> Option<super::DeviceTime> {
        self.device_time.take()
    }

    /// The link check answer received in the last `LinkCheckAns` downlink MAC
    /// command, if any.
    /// Clears the stored value.
    pub(crate) fn take_link_check_answer(&mut self) -> Option<super::LinkCheckAnswer> {
        self.link_check_answer.take()
    }

    /// Whether the last prepared uplink dropped non-empty application data.
    pub(crate) fn take_payload_dropped(&mut self) -> bool {
        let dropped = self.app_payload_dropped;
        self.app_payload_dropped = false;
        dropped
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_downlink_macs(
        &mut self,
        configuration: &mut super::Configuration,
        region: &mut region::Configuration,
        cmds: MacCommands<'_, DownlinkMacCommand<'_>>,
        snr: i8,
        handler: &impl DeviceHandler,
        support: ModulationSupport,
        scheduler: &mut super::scheduler::Scheduler,
    ) {
        use DownlinkMacCommand::*;
        // The iterator is fused after the first malformed command, so this
        // processes the leading well-formed prefix of the stream.
        let mut cmd_iter = cmds.filter_map(Result::ok).peekable();
        // Contiguous LinkADRReq commands form one atomic block.
        let mut adr_block: Option<LinkAdrReqBlock> = None;
        while let Some(cmd) = cmd_iter.next() {
            match cmd {
                DevStatusReq(..) => {
                    let mut cmd = DevStatusAnsCreator::new();
                    let _ = cmd.set_battery(handler.battery_level()).set_margin(snr);
                    self.uplink.add_mac_command(cmd);
                }
                DlChannelReq(payload) => {
                    if region.has_fixed_channel_plan() {
                        // Regions with fixed channel plan ignore this command
                        continue;
                    }
                    let (ack_f, ack_c) = region
                        .channel_dl_update(payload.channel_index(), payload.frequency().value());

                    let mut cmd = DlChannelAnsCreator::new();
                    cmd.set_channel_frequency_ack(ack_f).set_uplink_frequency_exists_ack(ack_c);
                    self.uplink.add_mac_command(cmd);
                }
                LinkADRReq(payload) => {
                    adr_block
                        .get_or_insert_with(|| LinkAdrReqBlock::new(region.channel_mask_get()))
                        .push(region, &payload);

                    // A following LinkADRReq command extends the block.
                    if let Some(LinkADRReq(..)) = cmd_iter.peek() {
                        continue;
                    }

                    // Validate, apply and answer the block.
                    let block = adr_block.take().unwrap();
                    let (cm_ack, dr_ack, tp_ack) = block.finish(region, configuration, support);
                    for _ in 0..block.count {
                        let mut cmd = LinkADRAnsCreator::new();
                        cmd.set_channel_mask_ack(cm_ack)
                            .set_data_rate_ack(dr_ack)
                            .set_tx_power_ack(tp_ack);
                        self.uplink.add_mac_command(cmd);
                    }
                }
                LinkCheckAns(payload) => {
                    self.link_check_answer = Some(super::LinkCheckAnswer {
                        margin: payload.margin(),
                        gateway_count: payload.gateway_count(),
                    });
                }
                DeviceTimeAns(payload) => {
                    self.device_time = Some(super::DeviceTime {
                        seconds: payload.seconds(),
                        fraction: payload.fraction(),
                    });
                }
                NewChannelReq(payload) => {
                    if region.has_fixed_channel_plan() {
                        // Regions with fixed channel plan ignore this command
                        continue;
                    }
                    let (ack_f, ack_d) = region.handle_new_channel(
                        payload.channel_index(),
                        payload.frequency().value(),
                        payload.data_rate_range().ok(),
                        support,
                    );

                    let mut cmd = NewChannelAnsCreator::new();
                    cmd.set_channel_frequency_ack(ack_f).set_data_rate_range_ack(ack_d);
                    self.uplink.add_mac_command(cmd);
                }
                RXParamSetupReq(payload) => {
                    let freq = payload.frequency().value();
                    let freq_ack = region.frequency_valid(freq);

                    let dl = payload.dl_settings();
                    let rx1_dr_offset = region.rx1_dr_offset_validate(dl.rx1_dr_offset());
                    let rx2_dr = match dl.rx2_data_rate() {
                        DR::_15 => Some(configuration.rx2_data_rate),
                        n => {
                            let ok =
                                region.certified_datarates(support, true) & (1u16 << n as u8) != 0;
                            ok.then_some(n).map(Some)
                        }
                    };
                    if freq_ack && let (Some(rx2_dr), Some(rx1_dr_offset)) = (rx2_dr, rx1_dr_offset)
                    {
                        configuration.rx2_data_rate = rx2_dr;
                        configuration.rx2_frequency = Some(freq);
                        configuration.rx1_dr_offset = rx1_dr_offset;
                    }

                    let mut cmd = RXParamSetupAnsCreator::new();
                    cmd.set_rx1_data_rate_offset_ack(rx1_dr_offset.is_some())
                        .set_rx2_data_rate_ack(rx2_dr.is_some())
                        .set_channel_ack(freq_ack);

                    self.uplink.add_mac_command(cmd);

                    // TODO: An end-device that expects to receive Class C
                    // downlink frames will send an uplink frame as soon
                    // as possible after receiving a valid RXParamSetupReq
                    // that modifies RX2 (Frequency or RX2DataRate fields).
                }
                RXTimingSetupReq(payload) => {
                    configuration.rx1_delay = super::del_to_delay_ms(payload.delay());
                    self.uplink.add_mac_command(RXTimingSetupAnsCreator::new());
                }
                DutyCycleReq(payload) => {
                    scheduler.set_max_duty_cycle(payload.max_duty_cycle_raw());
                    self.uplink.add_mac_command(DutyCycleAnsCreator::new());
                }
                TXParamSetupReq(payload) => {
                    if region.default_dwell_time().is_none() {
                        // A region that does not define this command neither
                        // processes nor answers it (TS001 5.8).
                        continue;
                    }
                    let dwell_time = region::DwellTime {
                        uplink: payload.uplink_dwell_time(),
                        downlink: payload.downlink_dwell_time(),
                    };
                    configuration.set_tx_params(region, dwell_time, payload.max_eirp());
                    self.uplink.add_mac_command(TXParamSetupAnsCreator::new());
                }
            }
        }

        // A NewChannelReq should not remove the only channel supporting the
        // current data rate, but stay usable if it does.
        let mut datarate =
            region.highest_supported_datarate(&region.channel_mask_get(), configuration.data_rate);
        if datarate.is_none() {
            // No enabled channel supports any data rate up to the current
            // one: bring the default channels back.
            region.enable_default_channels();
            datarate = region
                .highest_supported_datarate(&region.channel_mask_get(), configuration.data_rate);
        }
        if let Some(datarate) = datarate {
            configuration.data_rate = datarate;
        }
    }
}

/// A block of contiguous LinkADRReq commands:
/// - masks accumulate
/// - DataRate, TxPower and NbTrans come from the last command
/// - block applies only when every part validates
struct LinkAdrReqBlock {
    /// Commands in the block, and LinkADRAns to send.
    count: usize,
    /// Mask accumulated across the block.
    channel_mask: ChannelMask<9>,
    /// False once the region rejects a command's mask control.
    mask_valid: bool,
    /// DataRate of the last command; DR15 keeps the current rate.
    data_rate: DR,
    /// TxPower of the last command; DR15 keeps the current power.
    tx_power: DR,
    /// Transmissions per FCntUp of the last command, floored at 1.
    nb_trans: u8,
}

impl LinkAdrReqBlock {
    /// Start a block from the region's current channel mask.
    fn new(channel_mask: ChannelMask<9>) -> Self {
        Self {
            count: 0,
            channel_mask,
            mask_valid: true,
            data_rate: DR::_15,
            tx_power: DR::_15,
            nb_trans: 1,
        }
    }

    /// Add one command: fold in its mask and fields.
    /// A rejected mask control invalidates the block's mask.
    fn push(&mut self, region: &region::Configuration, payload: &LinkADRReqPayload<'_>) {
        self.count += 1;
        if region
            .channel_mask_update(
                &mut self.channel_mask,
                payload.redundancy().channel_mask_control(),
                payload.channel_mask(),
            )
            .is_none()
        {
            self.mask_valid = false;
        }
        self.data_rate = payload.data_rate();
        self.tx_power = payload.tx_power();
        // A zero nibble means one transmission.
        self.nb_trans = payload.redundancy().number_of_transmissions().max(1);
    }

    /// Validate and apply the block, and report the answer bits:
    /// mask, data rate, TX power.
    fn finish(
        &self,
        region: &mut region::Configuration,
        configuration: &mut super::Configuration,
        support: ModulationSupport,
    ) -> (bool, bool, bool) {
        let certified = region.certified_datarates(support, false);
        let min = configuration.min_datarate(region);
        let dr = match self.data_rate {
            DR::_15 => Some(configuration.data_rate),
            n => (certified & (1u16 << n as u8) != 0 && n as u8 >= min as u8).then_some(n),
        };
        let pw = match self.tx_power {
            DR::_15 => Some(configuration.tx_power),
            p => region.check_tx_power(p as u8),
        };

        let cm_ack =
            self.mask_valid && region.channel_mask_validate_for_link_adr(&self.channel_mask, dr);
        // Accepted only if defined and an enabled channel carries it.
        let dr_ack =
            dr.is_some() && (!cm_ack || region.channel_mask_validate(&self.channel_mask, dr));
        if cm_ack
            && dr_ack
            && let (Some(dr), Some(pw)) = (dr, pw)
        {
            configuration.data_rate = dr;
            configuration.tx_power = pw;
            configuration.nb_trans = self.nb_trans;
            region.channel_mask_set(self.channel_mask.clone());
        }
        (cm_ack, dr_ack, pw.is_some())
    }
}

/// The application payload is kept when the MAC commands fit in FOpts and
/// within the payload limit.
fn keeps_app_payload(mac_commands_len: usize, max_frm_payload: usize) -> bool {
    mac_commands_len <= FOPTS_MAX_LEN.min(max_frm_payload)
}

/// Length of the longest prefix of complete MAC commands that fits in `max_len`.
fn mac_commands_prefix_len(data: &[u8], max_len: usize) -> usize {
    let mut len = 0;
    for command in parse_uplink_mac_commands(data) {
        let Ok(command) = command else {
            break;
        };
        let command_len = 1 + command.payload_bytes().len();
        if len + command_len > max_len {
            break;
        }
        len += command_len;
    }
    len
}

/// The payload plan of a prepared uplink.
///
/// The application payload is kept only while the queued MAC answers fit
/// in FOpts and in the data rate's payload limit.
/// Otherwise they replace it on FPort 0, truncated to that limit.
///
/// Returns whether the application payload is kept and the FRMPayload
/// length when it is not.
pub(crate) fn uplink_payload_plan(
    app_payload_is_data: bool,
    mac_commands: &[u8],
    max_mac_payload_len: u8,
) -> (bool, usize) {
    let max_frm_payload =
        max_mac_payload_len.saturating_sub(FHDR_MIN_LEN as u8 + FPORT_LEN as u8) as usize;
    if app_payload_is_data && keeps_app_payload(mac_commands.len(), max_frm_payload) {
        (true, 0)
    } else {
        (false, mac_commands_prefix_len(mac_commands, max_frm_payload))
    }
}

/// Next lower region-supported data rate that is not below `min`, if any.
fn next_lower_datarate(
    support: ModulationSupport,
    region: &region::Configuration,
    current: DR,
    min: DR,
) -> Option<DR> {
    let certified = region.certified_datarates(support, false);
    for candidate in (min as u8..current as u8).rev() {
        if certified & (1u16 << candidate) != 0 {
            return Some(DR::from(candidate));
        }
    }
    None
}

/// Rebuild the full 32-bit downlink frame counter from the 16-bit value carried
/// on the wire and decide whether the frame is fresh.
///
/// Only the low 16 bits of the counter are transmitted (LoRaWAN 1.0.2
/// §4.3.1.5); the receiver keeps the high 16 bits in `last` and advances them
/// when the low half wraps. Returns the reconstructed counter to store, or
/// `None` when the frame must be dropped because its counter does not advance
/// past `last` or jumps further ahead than `MAX_FCNT_GAP` allows.
///
/// `last` is `None` until the first downlink of a session has been accepted, so
/// that first frame is taken at face value instead of being compared against an
/// initial counter.
fn next_fcnt_down(last: Option<u32>, wire: u16) -> Option<u32> {
    let Some(last) = last else {
        return Some(u32::from(wire));
    };
    let high = last & 0xFFFF_0000;
    let reconstructed = if wire >= last as u16 {
        high | u32::from(wire)
    } else {
        // The low half wrapped, so the frame belongs to the next 16-bit epoch.
        high.wrapping_add(0x1_0000) | u32::from(wire)
    };
    // Drop replays and counters that jump too far ahead. A stale frame from an
    // earlier counter reconstructs to a value far beyond `last`, so the gap
    // bound rejects it here before the MIC is even checked.
    match reconstructed.checked_sub(last) {
        Some(gap) if gap > 0 && gap <= MAX_FCNT_GAP as u32 => Some(reconstructed),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::next_fcnt_down;
    use super::next_lower_datarate;
    use super::{Response, SendData, Session};
    use crate::SetDatarateError;
    use crate::mac::Mac;
    use crate::radio::ModulationSupport;
    use crate::radio::{RadioBuffer, RfConfig};
    use crate::region;
    use crate::{AppSKey, Downlink, NwkSKey};
    use core::num::NonZeroU8;
    use lora_modulation::Modulation;
    use lorawan::creator::{DataFrame, Payload};
    use lorawan::default_crypto::DefaultCrypto;
    use lorawan::maccommandcreator::LinkADRAnsCreator;
    use lorawan::parser::{
        DataFrameType, DecryptedDataPayload, DevAddr, EncryptedDataPayload, FrmPayload,
    };
    use lorawan::types::{ChannelMask, DR};
    use rand_core::RngCore;

    fn uplink_fctrl(session: &mut Session, mac: &Mac) -> lorawan::parser::FCtrl {
        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        let max_mac_payload_len = mac.configuration.max_uplink_payload_len(&mac.region);
        session
            .prepare_buffer::<256>(
                &SendData { data: &[], fport: 1, confirmed: false },
                &mut tx,
                &mac.configuration,
                max_mac_payload_len,
            )
            .unwrap();
        EncryptedDataPayload::parse(tx.as_mut_for_read()).unwrap().fhdr().fctrl()
    }

    fn eu868_mac() -> Mac {
        Mac::new(region::Configuration::new(region::Region::EU868), 14, 0, ModulationSupport::LORA)
    }

    fn session() -> Session {
        Session::new(NwkSKey::from([2; 16]), AppSKey::from([1; 16]), DevAddr::from_value(1))
    }

    #[test]
    #[cfg(feature = "region-as923-1")]
    fn as923_join_uses_dr2() {
        let mut mac = Mac::new(
            region::Configuration::new(region::Region::AS923_1),
            14,
            0,
            ModulationSupport::LORA,
        );
        let mut buf = RadioBuffer::<256>::new();
        let credentials = crate::mac::NetworkCredentials::new(
            crate::AppEui::from([0u8; 8]),
            crate::DevEui::from([0u8; 8]),
            crate::AppKey::from(crate::test_util::get_key()),
        );

        let (tx_config, _, _) =
            mac.join_otaa(&mut rand::rngs::OsRng, credentials, &mut buf, None).unwrap();

        let Modulation::LoRa(bb) = tx_config.rf.modulation else { panic!("expected LoRa") };
        assert_eq!(bb.sf, lora_modulation::SpreadingFactor::_10);
        assert_eq!(bb.bw, lora_modulation::Bandwidth::_125KHz);
    }

    /// Feed an encrypted downlink with the given FOpts (and a data payload on
    /// port 1) into a Mac with the standard test session, returning the
    /// Mac's response.
    fn handle_downlink_with_fopts(mac: &mut Mac, f_opts: &[u8]) -> Response {
        let mut rx: RadioBuffer<256> = RadioBuffer::new();
        let mut buf = [0u8; 256];
        let nwk_crypto = DefaultCrypto::new(NwkSKey::from([2; 16]).inner());
        let app_crypto = DefaultCrypto::new(AppSKey::from([1; 16]).inner());
        let frame = DataFrame {
            frame_type: DataFrameType::UnconfirmedDown,
            dev_addr: DevAddr::from_value(1),
            fcnt: 0,
            f_opts,
            payload: Payload::Data { f_port: NonZeroU8::new(1).unwrap(), data: &[3, 2, 1] },
            ..Default::default()
        };
        let packet = frame.build_into(&mut buf, &nwk_crypto, Some(&app_crypto)).unwrap();
        rx.extend_from_slice(packet).unwrap();

        let dr = mac.region.get_datarate(5).unwrap();
        let rf_config =
            RfConfig { frequency: 868_100_000, modulation: dr.modulation, max_payload_len: 255 };
        let mut dl: heapless::Vec<Downlink, 1> = heapless::Vec::new();
        mac.handle_rx::<256, 1>(&mut rx, &mut dl, 10, &rf_config, &())
    }

    /// Feed an encrypted downlink with an application payload on `fport` into
    /// a Mac with the standard test session, returning the Mac's response.
    #[cfg(feature = "certification")]
    fn handle_downlink_on_port(mac: &mut Mac, fport: u8, data: &[u8], fcnt: u32) -> Response {
        handle_downlink_on_port_with_fopts(mac, &[], fport, data, fcnt, false)
    }

    /// As [`handle_downlink_on_port`], with MAC commands in the FHDR FOpts
    /// and an optional confirmed frame.
    fn handle_downlink_on_port_with_fopts(
        mac: &mut Mac,
        f_opts: &[u8],
        fport: u8,
        data: &[u8],
        fcnt: u32,
        confirmed: bool,
    ) -> Response {
        let mut rx: RadioBuffer<256> = RadioBuffer::new();
        let mut buf = [0u8; 256];
        let nwk_crypto = DefaultCrypto::new(NwkSKey::from([2; 16]).inner());
        let app_crypto = DefaultCrypto::new(AppSKey::from([1; 16]).inner());
        let frame = DataFrame {
            frame_type: if confirmed {
                DataFrameType::ConfirmedDown
            } else {
                DataFrameType::UnconfirmedDown
            },
            dev_addr: DevAddr::from_value(1),
            fcnt,
            f_opts,
            payload: Payload::Data { f_port: NonZeroU8::new(fport).unwrap(), data },
            ..Default::default()
        };
        let packet = frame.build_into(&mut buf, &nwk_crypto, Some(&app_crypto)).unwrap();
        rx.extend_from_slice(packet).unwrap();

        let dr = mac.region.get_datarate(5).unwrap();
        let rf_config =
            RfConfig { frequency: 868_100_000, modulation: dr.modulation, max_payload_len: 255 };
        let mut dl: heapless::Vec<Downlink, 1> = heapless::Vec::new();
        mac.handle_rx::<256, 1>(&mut rx, &mut dl, 10, &rf_config, &())
    }

    #[test]
    fn duty_cycle_wait_ms_reports_the_band_backoff() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        let dr = mac.region.get_datarate(5).unwrap();
        let tx_config = crate::radio::TxConfig {
            pw: 0,
            rf: RfConfig {
                frequency: 868_100_000,
                modulation: dr.modulation,
                max_payload_len: 255,
            },
        };
        let budget = region::BandDuty::OnePercent.allowed_ms();
        // Band M (868.0-868.6 MHz, 1% duty) starts fresh: the frame fits now.
        assert_eq!(mac.duty_cycle_wait_ms(&tx_config, 100, Some(0)), None);
        // Spend the whole band budget.
        mac.account_uplink(&tx_config, budget, Some(0));
        // A further frame no longer fits.
        assert!(mac.duty_cycle_wait_ms(&tx_config, 100, Some(0)).is_some());
    }

    /// The airtime estimate the band check runs against must match the frame
    /// the builder produces.
    #[test]
    fn frame_len_estimate_matches_the_prepared_frame() {
        use lorawan::maccommandcreator::LinkCheckReqCreator;
        // (data length, queued LinkCheckReq count, FPort).
        let cases: &[(usize, usize, u8)] = &[
            (0, 0, 0),  // empty uplink: MHDR + FHDR + MIC
            (3, 0, 1),  // small data frame
            (50, 0, 1), // larger data frame
            (0, 1, 0),  // FPort-0 command frame
            (10, 1, 1), // data frame with a command in FOpts
            (0, 0, 1),  // empty data frame: the FPort byte is still emitted
            (5, 16, 1), // more MAC answers than FOpts: data is replaced
        ];
        for &(data_len, n_cmds, fport) in cases {
            let mut mac = eu868_mac();
            mac.set_session(session());
            for _ in 0..n_cmds {
                mac.get_session_mut().unwrap().uplink.add_mac_command(LinkCheckReqCreator::new());
            }
            let cmds = mac.pending_mac_commands().to_vec();
            let data = vec![0xAAu8; data_len];
            let send_data = SendData { data: &data, fport, confirmed: false };
            let mut buf = RadioBuffer::<256>::new();
            mac.prepare_frame(&send_data, &mut buf, 255).expect("frame prepares");
            let est = Mac::estimated_frame_len(fport, data_len, &cmds, 255);
            assert_eq!(
                est,
                buf.as_ref_for_read().len(),
                "data_len={data_len} cmds={n_cmds} fport={fport}"
            );
        }
    }

    /// An oversized payload is rejected before the band walk can report a
    /// backoff instead.
    #[test]
    fn an_oversized_uplink_is_rejected_before_the_duty_cycle_walk() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        // Spend the whole band, so the walk would back off.
        let band_idx = mac.region.duty_cycle_band(868_100_000).unwrap().0;
        mac.scheduler.account_band(band_idx, region::BandDuty::OnePercent.allowed_ms(), Some(0));
        // An app payload past the data rate's limit.
        let data = [0u8; 100];
        let mut buf: RadioBuffer<256> = RadioBuffer::new();
        let err = mac
            .send::<_, 256>(
                &mut SeqRng(0),
                &mut buf,
                &SendData { data: &data, fport: 1, confirmed: false },
                Some(1_000),
            )
            .unwrap_err();
        assert!(matches!(err, crate::mac::Error::PayloadTooLarge));
    }

    /// The session state is reported before the band walk can back off.
    #[test]
    fn send_reports_the_session_state_before_the_band_wait() {
        let mut mac = eu868_mac();
        // Spend the whole band, so a wait is due.
        let band_idx = mac.region.duty_cycle_band(868_100_000).unwrap().0;
        mac.scheduler.account_band(band_idx, region::BandDuty::OnePercent.allowed_ms(), Some(0));
        let send = SendData { data: &[0u8], fport: 1, confirmed: false };

        // Unjoined.
        let mut buf: RadioBuffer<256> = RadioBuffer::new();
        let err = mac.send::<_, 256>(&mut SeqRng(0), &mut buf, &send, Some(1_000)).unwrap_err();
        assert!(matches!(err, crate::mac::Error::NotJoined));

        // Expired session.
        mac.set_session(session());
        mac.get_session_mut().unwrap().fcnt_up = u32::MAX;
        let mut buf: RadioBuffer<256> = RadioBuffer::new();
        let err = mac.send::<_, 256>(&mut SeqRng(0), &mut buf, &send, Some(1_000)).unwrap_err();
        assert!(matches!(err, crate::mac::Error::SessionExpired));
    }

    /// The network's DutyCycleReq is answered on the next uplink.
    #[test]
    fn duty_cycle_req_is_answered_on_the_next_uplink() {
        let mut mac = eu868_mac();
        mac.set_session(session());

        // CID: DutyCycleReq, MaxDutyCycle 3
        let f_opts = [0x04, 3];
        let response = handle_downlink_with_fopts(&mut mac, &f_opts);
        assert!(matches!(response, Response::DownlinkReceived(0)));

        // The next uplink carries the DutyCycleAns in the FHDR FOpts.
        let mut buf: RadioBuffer<256> = RadioBuffer::new();
        mac.send::<_, 256>(
            &mut SeqRng(0),
            &mut buf,
            &SendData { data: &[], fport: 1, confirmed: false },
            None,
        )
        .unwrap();
        let fopts = EncryptedDataPayload::parse(buf.as_mut_for_read()).unwrap().fhdr().f_opts();
        assert_eq!(fopts, [0x04]);
    }

    /// A new session does not inherit the duty cycle of the one it replaces.
    #[test]
    fn set_session_forgets_the_network_duty_cycle() {
        let mut mac = eu868_mac();
        mac.scheduler.set_max_duty_cycle(1);
        mac.scheduler.account_network(1_000, Some(0));

        mac.set_session(session());

        let mut buf: RadioBuffer<256> = RadioBuffer::new();
        mac.send::<_, 256>(
            &mut SeqRng(0),
            &mut buf,
            &SendData { data: &[1], fport: 1, confirmed: false },
            Some(0),
        )
        .expect("the new session must not owe the previous one's silence");
    }

    /// A completed uplink owes the silence the network's DutyCycleReq sets.
    #[test]
    fn send_is_refused_while_network_silence_is_due() {
        let mut mac = eu868_mac();
        mac.set_session(session());

        // The network set 1/2 duty cycle, so the silence is one ToA.
        mac.scheduler.set_max_duty_cycle(1);
        mac.scheduler.account_network(1_000, Some(0));

        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        let err = mac
            .send::<_, 256>(
                &mut SeqRng(0),
                &mut tx,
                &SendData { data: &[], fport: 1, confirmed: false },
                Some(0),
            )
            .unwrap_err();
        assert!(matches!(err, crate::mac::Error::DutyCycleBackoff { remaining_ms: 1_000 }));
        // The refusal consumed no FCntUp.
        assert_eq!(mac.get_fcnt_up(), Some(0));

        // Once the clock passes the silence the same uplink goes through.
        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        mac.send::<_, 256>(
            &mut SeqRng(0),
            &mut tx,
            &SendData { data: &[], fport: 1, confirmed: false },
            Some(1_000),
        )
        .unwrap();
        assert_eq!(mac.get_fcnt_up(), Some(1));
    }

    /// The refusal reports the greater of the network silence and the band wait.
    #[test]
    fn send_waits_out_the_greater_of_the_silence_and_the_band() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        // Spend the whole band, so its wait runs to the end of the hour.
        let band_idx = mac.region.duty_cycle_band(868_100_000).unwrap().0;
        mac.scheduler.account_band(band_idx, region::BandDuty::OnePercent.allowed_ms(), Some(0));
        // A short silence on top of it.
        mac.scheduler.set_max_duty_cycle(1);
        mac.scheduler.account_network(1_000, Some(0));

        let mut buf: RadioBuffer<256> = RadioBuffer::new();
        let err = mac
            .send::<_, 256>(
                &mut SeqRng(0),
                &mut buf,
                &SendData { data: &[0u8], fport: 1, confirmed: false },
                Some(0),
            )
            .unwrap_err();
        // The band's hour-long wait outranks the brief silence.
        assert!(
            matches!(
                err,
                crate::mac::Error::DutyCycleBackoff { remaining_ms } if remaining_ms > 1_000
            ),
            "the band wait must outrank the silence, got {err:?}"
        );
    }

    #[cfg(feature = "certification")]
    #[test]
    fn mac_reset_restores_network_parameters() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        mac.configuration.data_rate = DR::_5;
        mac.configuration.tx_power = Some(5);
        mac.configuration.nb_trans = 7;
        mac.configuration.rx1_dr_offset = 3;
        mac.configuration.rx2_data_rate = Some(DR::_3);
        mac.configuration.rx2_frequency = Some(869_525_000);
        mac.configuration.adr_enabled = false;
        mac.configuration.rx1_delay = 7_000;
        mac.region
            .channel_mask_set(ChannelMask::<9>::new(&[0xff, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap());

        mac.reset(true);

        assert_eq!(mac.configuration.data_rate, mac.region.get_default_datarate());
        assert_eq!(mac.configuration.tx_power, None);
        assert_eq!(mac.configuration.nb_trans, 1);
        assert_eq!(mac.configuration.rx1_dr_offset, 0);
        assert_eq!(mac.configuration.rx2_data_rate, None);
        assert_eq!(mac.configuration.rx2_frequency, None);
        assert!(mac.configuration.adr_enabled);
        assert_eq!(mac.configuration.rx1_delay, region::constants::RECEIVE_DELAY1);
        assert_eq!(mac.region.channel_mask_get(), Default::default());
    }

    #[cfg(feature = "certification")]
    #[test]
    fn mac_reset_keeps_application_datarate() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        mac.configuration.set_adr(false);
        mac.set_datarate(DR::_3).unwrap();

        mac.reset(true);

        assert!(!mac.configuration.adr_enabled);
        assert_eq!(mac.configuration.data_rate, DR::_3);
    }

    #[cfg(feature = "certification")]
    #[test]
    fn mac_reset_keeps_the_duty_cycle_deactivation() {
        let mut mac = eu868_mac();
        let band_idx = mac.region.duty_cycle_band(868_100_000).unwrap().0;
        let budget = region::BandDuty::OnePercent.allowed_ms();
        // Spend the whole band budget.
        mac.scheduler.account_band(band_idx, budget, Some(0));
        mac.scheduler.set_duty_cycle_enforcement(false);

        // DutJoinReq arrives as ResetMac, which keeps the identity.
        mac.reset(true);

        assert!(
            mac.scheduler
                .band_wait_ms(band_idx, region::BandDuty::OnePercent, 1_000, Some(0))
                .is_none(),
            "the deactivation must survive the join request"
        );
    }

    #[cfg(feature = "certification")]
    #[test]
    fn device_reset_restores_duty_cycle_enforcement() {
        let mut mac = eu868_mac();
        let band_idx = mac.region.duty_cycle_band(868_100_000).unwrap().0;
        let budget = region::BandDuty::OnePercent.allowed_ms();
        // Spend the whole band budget.
        mac.scheduler.account_band(band_idx, budget, Some(0));
        mac.scheduler.set_duty_cycle_enforcement(false);

        // DutResetReq arrives as ResetDevice, which drops the identity.
        mac.reset(false);

        assert!(
            mac.scheduler
                .band_wait_ms(band_idx, region::BandDuty::OnePercent, 1_000, Some(0))
                .is_some(),
            "the device reset must restore the default"
        );
    }

    #[cfg(all(feature = "certification", feature = "class-c"))]
    #[test]
    fn reset_releases_the_completion_reserve() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        mac.arm_class_c_join_completion();
        mac.begin_class_c_join_completion();
        let budget = region::BandDuty::OnePercent.allowed_ms();
        // Spend the band down to its last 500 ms while the completion runs.
        mac.scheduler.account_band(0, budget - 500, Some(0));
        // The completion holds the Join-Request's airtime back: the last
        // 500 ms wait.
        assert!(!mac.scheduler.band_available(0, region::BandDuty::OnePercent, 500, Some(0)));

        mac.reset(false);

        // The reserve is released: the band is unconstrained and uplinks
        // repeat with NbTrans.
        assert!(mac.scheduler.band_available(0, region::BandDuty::OnePercent, 500, Some(0)));
        assert_eq!(
            mac.scheduler.repetition_bound(true, &mac.configuration),
            mac.configuration.nb_trans
        );
    }

    #[cfg(feature = "certification")]
    #[test]
    fn certification_clips_oversized_echo_payload() {
        use lorawan::packet_length::phy::{MHDR_LEN, MIC_LEN};
        let mut mac = eu868_mac();
        mac.set_session(session());

        for (fcnt, dr, data_len) in [(0, DR::_0, 51usize), (1, DR::_3, 115usize)] {
            mac.configuration.data_rate = dr;
            let mut payload: heapless::Vec<u8, 256> = heapless::Vec::new();
            payload.push(0x08).unwrap();
            for _ in 0..data_len {
                payload.push(0x01).unwrap();
            }
            let response = handle_downlink_on_port(&mut mac, 224, &payload, fcnt);
            assert!(
                matches!(response, Response::UplinkStaged),
                "oversized EchoPayloadAns must be clipped"
            );

            let max_mac = mac.region.get_max_payload_length(dr, false, false) as usize;
            let mut tx: RadioBuffer<256> = RadioBuffer::new();
            mac.certification_setup_send::<_, 256>(&mut SeqRng(0), &mut tx).unwrap();
            assert_eq!(tx.as_mut_for_read().len(), MHDR_LEN + max_mac + MIC_LEN);
        }
    }

    #[cfg(all(feature = "certification", feature = "region-us915"))]
    #[test]
    fn an_oversized_package_answer_is_dropped() {
        use crate::nvm::PersistentIdentity;
        let mut mac = Mac::new(
            region::Configuration::new(region::Region::US915),
            14,
            0,
            ModulationSupport::LORA,
        );
        mac.set_identity(PersistentIdentity::default());
        mac.set_session(session());
        // DutVersionsAns is 13 bytes; US915 DR0 leaves 11 for the FRMPayload.
        let mut answer = heapless::Vec::<u8, 256>::new();
        for i in 0..13u8 {
            answer.push(i).unwrap();
        }
        mac.get_session_mut().unwrap().answers.stage_certification(answer);

        let mut buf: RadioBuffer<256> = RadioBuffer::new();
        mac.send::<_, 256>(
            &mut SeqRng(0),
            &mut buf,
            &SendData { data: &[0xAA; 3], fport: 1, confirmed: false },
            Some(0),
        )
        .expect("the app frame must go out, not the answer's error");
        assert!(!mac.has_pending_package_answer(), "the oversized answer must be dropped");
    }

    #[cfg(feature = "certification")]
    #[test]
    fn reset_drops_the_pending_answers() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        mac.get_session_mut()
            .unwrap()
            .answers
            .stage_certification(heapless::Vec::from_slice(&[1u8]).unwrap());
        mac.reset(false);
        assert!(!mac.has_pending_package_answer());
    }

    #[cfg(feature = "certification")]
    #[test]
    fn dut_fport224_disable_closes_the_port_for_good() {
        use crate::mac::DeviceEvent;
        use crate::nvm::PersistentIdentity;
        for with_identity in [true, false] {
            let mut mac = eu868_mac();
            if with_identity {
                mac.set_identity(PersistentIdentity::default());
            }
            mac.set_session(session());
            assert!(mac.certification_enabled());

            // Closing the port counts as a DutResetReq; the session itself is untouched.
            let response = handle_downlink_on_port(&mut mac, 224, &[0x7E], 0);
            assert!(matches!(response, Response::DeviceHandler(DeviceEvent::ResetDevice)));
            assert!(!mac.certification_enabled());
            assert!(mac.get_session().is_some());
            if with_identity {
                assert!(mac.identity().unwrap().fport224_disabled);
            }

            // FPort 224 is ordinary application data now: an echo request gets no
            // answer and is delivered as a downlink.
            let response = handle_downlink_on_port(&mut mac, 224, &[0x08, 1, 2, 3], 1);
            assert!(matches!(response, Response::DownlinkReceived(1)));
        }
    }

    /// An answer that exactly fills the FRMPayload room of the current DR
    /// still goes out, and the queued MAC answers it carries in FOpts count
    /// against that room.
    #[cfg(feature = "certification")]
    #[test]
    fn certification_echo_answer_fits_with_fopts() {
        use lorawan::packet_length::phy::{MHDR_LEN, MIC_LEN};
        let mut mac = eu868_mac();
        mac.set_session(session());
        mac.configuration.data_rate = DR::_0;
        let max_phy = MHDR_LEN + 59 + MIC_LEN;

        // 50 echoed bytes: answer is 51 bytes, exactly N for DR0 with no FOpts
        let mut payload: heapless::Vec<u8, 256> = heapless::Vec::new();
        payload.push(0x08).unwrap();
        for _ in 0..50 {
            payload.push(0x01).unwrap();
        }
        let response = handle_downlink_on_port(&mut mac, 224, &payload, 0);
        assert!(matches!(response, Response::UplinkStaged));
        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        mac.certification_setup_send::<_, 256>(&mut SeqRng(0), &mut tx).unwrap();
        assert_eq!(tx.as_mut_for_read().len(), max_phy);

        // Same echo with a DevStatusReq in the downlink's FOpts: the 3-byte
        // DevStatusAns rides along in the answer's FOpts, so the echo is
        // clipped to keep the frame within the DR0 payload limit.
        let response =
            handle_downlink_on_port_with_fopts(&mut mac, &[0x06], 224, &payload, 1, false);
        assert!(
            matches!(response, Response::UplinkStaged),
            "echo answer must be clipped to leave room for FOpts"
        );
        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        mac.certification_setup_send::<_, 256>(&mut SeqRng(0), &mut tx).unwrap();
        assert_eq!(tx.as_mut_for_read().len(), max_phy);
    }

    /// A generic confirmed downlink is acknowledged by the next uplink:
    /// the confirmation is consumed and the ACK bit is set.
    #[test]
    fn confirmed_downlink_is_acked_in_next_uplink() {
        let mut mac = eu868_mac();
        mac.set_session(session());

        let response = handle_downlink_on_port_with_fopts(&mut mac, &[], 1, &[0x01], 0, true);
        assert!(matches!(response, Response::DownlinkReceived(0)));

        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        mac.send::<_, 256>(
            &mut SeqRng(0),
            &mut tx,
            &SendData { data: &[], fport: 1, confirmed: false },
            None,
        )
        .unwrap();
        let fctrl = EncryptedDataPayload::parse(tx.as_mut_for_read()).unwrap().fhdr().fctrl();
        assert!(fctrl.ack(), "the next uplink must carry the ACK bit");
        assert!(!mac.get_session().unwrap().uplink.confirms_downlink());
    }

    /// A confirmed FPort 224 command that requires an answer is acknowledged
    /// in the answer itself: the answer frame carries the ACK bit, and no
    /// pending ACK is left for the radio layer to stage as a separate
    /// uplink.
    #[cfg(all(feature = "certification", feature = "class-c"))]
    #[test]
    fn certification_answer_to_confirmed_downlink_carries_ack_bit() {
        let mut mac = eu868_mac();
        mac.set_session(session());

        let response = handle_downlink_on_port_with_fopts(
            &mut mac,
            &[],
            224,
            &[0x08, 0x01, 0x02, 0x03],
            0,
            true,
        );
        assert!(matches!(response, Response::UplinkStaged));

        // The downlink confirmation is pending until the answer is prepared.
        assert!(mac.get_session().unwrap().uplink.confirms_downlink());

        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        mac.certification_setup_send::<_, 256>(&mut SeqRng(0), &mut tx).unwrap();

        // Preparing the answer consumes the confirmation: the ACK bit is set
        // on the answer frame, and no pending ACK is left behind.
        assert!(!mac.get_session().unwrap().uplink.confirms_downlink());
        let fctrl = EncryptedDataPayload::parse(tx.as_mut_for_read()).unwrap().fhdr().fctrl();
        assert!(fctrl.ack(), "the answer must carry the ACK bit");
    }

    /// A pending answer follows the TxFramesCtrlReq frame type override.
    #[cfg(feature = "certification")]
    #[test]
    fn pending_certification_answer_follows_frame_type_override() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        let nwk_crypto = DefaultCrypto::new(NwkSKey::from([2; 16]).inner());
        let app_crypto = DefaultCrypto::new(AppSKey::from([1; 16]).inner());

        // Confirmed frame type, then a command that requires an answer.
        let response = handle_downlink_on_port(&mut mac, 224, &[0x07, 0x02], 0);
        assert!(matches!(response, Response::DownlinkReceived(0)));
        let response = handle_downlink_on_port(&mut mac, 224, &[0x7F], 1);
        assert!(matches!(response, Response::UplinkStaged));

        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        mac.send::<_, 256>(
            &mut SeqRng(0),
            &mut tx,
            &SendData { data: &[0xAA], fport: 5, confirmed: false },
            None,
        )
        .unwrap();
        let decrypted = DecryptedDataPayload::decrypt_in_place(
            tx.as_mut_for_read(),
            Some(&nwk_crypto),
            Some(&app_crypto),
            0,
        )
        .unwrap();
        assert_eq!(decrypted.f_port(), Some(224), "the answer replaces the requested data");
        assert_eq!(
            decrypted.frame_type(),
            DataFrameType::ConfirmedUp,
            "the answer follows the frame type override"
        );
    }

    /// A FPort 224 command's answer is sent on the next uplink, replacing the requested data,
    /// consuming the next FCntUp, and reported as dropped.
    #[cfg(feature = "certification")]
    #[test]
    fn pending_certification_answer_is_sent_on_the_next_uplink() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        let nwk_crypto = DefaultCrypto::new(NwkSKey::from([2; 16]).inner());
        let app_crypto = DefaultCrypto::new(AppSKey::from([1; 16]).inner());

        // A DutVersionsReq on FPort 224 prepares the answer.
        let response = handle_downlink_on_port(&mut mac, 224, &[0x7F], 0);
        assert!(matches!(response, Response::UplinkStaged));

        // The next uplink transmits the answer; the replacement is reported.
        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        mac.send::<_, 256>(
            &mut SeqRng(0),
            &mut tx,
            &SendData { data: &[0xAA], fport: 5, confirmed: false },
            None,
        )
        .unwrap();
        let decrypted = DecryptedDataPayload::decrypt_in_place(
            tx.as_mut_for_read(),
            Some(&nwk_crypto),
            Some(&app_crypto),
            0,
        )
        .unwrap();
        assert_eq!(decrypted.f_port(), Some(224), "the answer replaces the requested data");
        assert_eq!(decrypted.fhdr().fcnt(), 0, "the answer consumes the next FCntUp");
        assert!(mac.take_payload_dropped(), "the requested data is dropped");
        assert_eq!(
            mac.get_session().unwrap().retransmissions,
            1,
            "the answer participates in NbTrans retransmission"
        );

        // The following uplink carries the requested data as usual.
        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        mac.send::<_, 256>(
            &mut SeqRng(0),
            &mut tx,
            &SendData { data: &[0xAA], fport: 5, confirmed: false },
            None,
        )
        .unwrap();
        let decrypted = DecryptedDataPayload::decrypt_in_place(
            tx.as_mut_for_read(),
            Some(&nwk_crypto),
            Some(&app_crypto),
            1,
        )
        .unwrap();
        assert_eq!(decrypted.f_port(), Some(5));
        assert_eq!(decrypted.fhdr().fcnt(), 1);
        assert!(!mac.take_payload_dropped());
    }

    #[test]
    fn link_adr_req_sets_nb_trans() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        let f_opts = [
            0x03, // CID: LinkADRReq
            0x50, // DataRate/TXPower: DR5, TXPower 0
            0x07, // ChMask LSB: enable channels 0..=2
            0x00, // ChMask MSB
            0x02, // Redundancy: ChMaskCntl 0, NbTrans 2
        ];

        let response = handle_downlink_with_fopts(&mut mac, &f_opts);
        assert!(matches!(response, Response::DownlinkReceived(0)));
        assert_eq!(mac.configuration.nb_trans, 2);
    }

    /// The data uplink TX power after a LinkADRReq that sets `tx_power` on
    /// an EU868 board with the given power limit and antenna gain.
    fn eu868_power_after_link_adr(max_power: u8, antenna_gain: i8, tx_power: u8) -> i8 {
        let mut mac = Mac::new(
            region::Configuration::new(region::Region::EU868),
            max_power,
            antenna_gain,
            ModulationSupport::LORA,
        );
        mac.set_session(session());
        // LinkADRReq: DR5, ChMask channels 0..=2, NbTrans 1.
        let f_opts = [0x03, 0x50 | tx_power, 0x07, 0x00, 0x01];
        handle_downlink_with_fopts(&mut mac, &f_opts);
        let mut buf: RadioBuffer<256> = RadioBuffer::new();
        let send_data = SendData { data: &[1], fport: 1, confirmed: false };
        let (tx_config, _, _) = mac.send(&mut SeqRng(0), &mut buf, &send_data, None).unwrap();
        tx_config.pw
    }

    #[test]
    fn link_adr_tx_power_is_capped_at_the_board_limit() {
        // TXPower 0 is 16 dBm EIRP in EU868, over what this board can do.
        assert_eq!(eu868_power_after_link_adr(10, 0, 0), 10);
    }

    #[test]
    fn link_adr_tx_power_is_an_eirp() {
        // TXPower 2 is 12 dBm EIRP: 9 dBm into a 3 dBi antenna.
        assert_eq!(eu868_power_after_link_adr(14, 3, 2), 9);
    }

    #[test]
    fn join_is_refused_while_the_join_phase_budget_is_exhausted() {
        use crate::nvm::PersistentIdentity;
        let mut mac = eu868_mac();
        mac.set_identity(PersistentIdentity::default());

        // Exhaust the phase 0 join budget (36 s per hour).
        mac.scheduler.account_join_budget(36_000, Some(0));

        let credentials = crate::mac::NetworkCredentials::new(
            crate::AppEui::from([0u8; 8]),
            crate::DevEui::from([0u8; 8]),
            crate::AppKey::from(crate::test_util::get_key()),
        );
        let mut buf: RadioBuffer<256> = RadioBuffer::new();
        let err = mac
            .join_otaa::<_, 256>(&mut SeqRng(0), credentials, &mut buf, Some(1_000))
            .unwrap_err();
        assert!(matches!(err, crate::mac::Error::DutyCycleBackoff { remaining_ms: 3_599_000 }));
        // The refusal consumed no DevNonce and left the state untouched.
        assert_eq!(mac.identity().unwrap().dev_nonce, 0);
        assert!(matches!(mac.state, crate::mac::State::Unjoined));
    }

    #[test]
    fn link_adr_req_zero_nb_trans_restores_default() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        mac.configuration.nb_trans = 3;
        let f_opts = [
            0x03, // CID: LinkADRReq
            0x50, // DataRate/TXPower: DR5, TXPower 0
            0x07, // ChMask LSB: enable channels 0..=2
            0x00, // ChMask MSB
            0x00, // Redundancy: ChMaskCntl 0, NbTrans 0 (default of 1)
        ];

        let response = handle_downlink_with_fopts(&mut mac, &f_opts);
        assert!(matches!(response, Response::DownlinkReceived(0)));
        assert_eq!(mac.configuration.nb_trans, 1);
    }

    #[test]
    fn adr_bits_follow_configuration_and_ack_limit() {
        let mut mac = eu868_mac();
        mac.configuration.data_rate = DR::_5;
        let mut session = session();

        let fctrl = uplink_fctrl(&mut session, &mac);
        assert!(fctrl.adr());
        assert!(!fctrl.adr_ack_req());

        session.adr_ack_cnt = super::ADR_ACK_LIMIT as u32;
        let fctrl = uplink_fctrl(&mut session, &mac);
        assert!(fctrl.adr());
        assert!(fctrl.adr_ack_req());

        mac.configuration.adr_enabled = false;
        let fctrl = uplink_fctrl(&mut session, &mac);
        assert!(!fctrl.adr());
        assert!(!fctrl.adr_ack_req());
    }

    #[test]
    fn adr_backoff_starts_after_ack_limit_and_delay() {
        let mut mac = eu868_mac();
        mac.configuration.data_rate = DR::_5;
        let mut session = session();
        session.adr_ack_cnt = (super::ADR_ACK_LIMIT + super::ADR_ACK_DELAY - 1) as u32;

        // First backoff step only raises TX power.
        session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        assert_eq!(mac.configuration.data_rate, DR::_5);

        // Next backoff step lowers the data rate.
        for _ in 0..super::ADR_ACK_DELAY {
            session.rx2_complete(
                mac.configuration.nb_trans,
                &mut mac.configuration,
                &mut mac.region,
                ModulationSupport::LORA,
            );
        }
        assert_eq!(mac.configuration.data_rate, DR::_4);

        // Each further ADR_ACK_DELAY lowers the data rate again.
        for _ in 0..super::ADR_ACK_DELAY {
            session.rx2_complete(
                mac.configuration.nb_trans,
                &mut mac.configuration,
                &mut mac.region,
                ModulationSupport::LORA,
            );
        }
        assert_eq!(mac.configuration.data_rate, DR::_3);
    }

    #[test]
    fn adr_backoff_raises_tx_power_before_lowering_data_rate() {
        let mut mac = eu868_mac();
        mac.configuration.data_rate = DR::_5;
        mac.configuration.tx_power = mac.region.check_tx_power(1).flatten();

        let mut session = session();
        session.adr_ack_cnt = (super::ADR_ACK_LIMIT + super::ADR_ACK_DELAY - 1) as u32;

        // The first ADR_ACK_DELAY after the limit only raises TX power.
        session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        assert_eq!(
            mac.configuration.data_rate,
            DR::_5,
            "ADR backoff must raise TX power before lowering the data rate"
        );
        assert_eq!(mac.configuration.tx_power, mac.region.check_tx_power(0).flatten());

        // The next ADR_ACK_DELAY lowers the data rate.
        for _ in 0..super::ADR_ACK_DELAY {
            session.rx2_complete(
                mac.configuration.nb_trans,
                &mut mac.configuration,
                &mut mac.region,
                ModulationSupport::LORA,
            );
        }
        assert_eq!(mac.configuration.data_rate, DR::_4);
        assert_eq!(mac.configuration.tx_power, mac.region.check_tx_power(0).flatten());
    }

    #[test]
    fn adr_backoff_resets_nb_trans_at_lowest_datarate() {
        let mut mac = eu868_mac();
        mac.configuration.data_rate = DR::_1;
        mac.configuration.nb_trans = 5;
        let mut session = session();
        session.adr_ack_cnt = (super::ADR_ACK_LIMIT + super::ADR_ACK_DELAY - 1) as u32;

        // First backoff step raises TX power, leaving the data rate and
        // NbTrans untouched.
        session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        assert_eq!(mac.configuration.data_rate, DR::_1);
        assert_eq!(mac.configuration.nb_trans, 5);

        // Next backoff step lowers the data rate to DR0, NbTrans untouched.
        for _ in 0..super::ADR_ACK_DELAY {
            session.rx2_complete(
                mac.configuration.nb_trans,
                &mut mac.configuration,
                &mut mac.region,
                ModulationSupport::LORA,
            );
        }
        assert_eq!(mac.configuration.data_rate, DR::_0);
        assert_eq!(mac.configuration.nb_trans, 5);

        // Next backoff step: already at the lowest data rate, so NbTrans
        // is reset to 1.
        for _ in 0..super::ADR_ACK_DELAY {
            session.rx2_complete(
                mac.configuration.nb_trans,
                &mut mac.configuration,
                &mut mac.region,
                ModulationSupport::LORA,
            );
        }
        assert_eq!(mac.configuration.data_rate, DR::_0);
        assert_eq!(mac.configuration.nb_trans, 1);
    }

    #[test]
    fn adr_backoff_reenables_channels_at_lowest_datarate() {
        let mut mac = eu868_mac();
        mac.configuration.data_rate = DR::_0;
        let mut session = session();
        // Disable a default channel, as a LinkADRReq ChMask would.
        let mut mask = mac.region.channel_mask_get();
        mask.set_channel(1, false);
        mac.region.channel_mask_set(mask);
        session.adr_ack_cnt = (super::ADR_ACK_LIMIT + super::ADR_ACK_DELAY - 1) as u32;

        // First backoff step only raises TX power.
        session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        let mask = mac.region.channel_mask_get();
        assert!(!mask.is_enabled(1).unwrap());

        // Next backoff step at the lowest data rate re-enables the channel.
        for _ in 0..super::ADR_ACK_DELAY {
            session.rx2_complete(
                mac.configuration.nb_trans,
                &mut mac.configuration,
                &mut mac.region,
                ModulationSupport::LORA,
            );
        }
        let mask = mac.region.channel_mask_get();
        assert!(mask.is_enabled(1).unwrap());
    }

    /// LCTT TP_A_EU868_ED_MAC_104_BV_012_B, "Data Rate Decay for optional
    /// data rates": the ADR backoff steps onto a rate no enabled channel
    /// carries. TS001 4.3.1.1: re-enable the default channels, raise TX
    /// power, and settle on the highest rate an enabled channel carries.
    /// The DUT panicked here instead.
    #[test]
    fn adr_backoff_stays_on_a_datarate_a_channel_supports() {
        let support = ModulationSupport { fsk: true, lr_fhss: false };
        let mut mac = Mac::new(region::Configuration::new(region::Region::EU868), 14, 0, support);
        mac.set_session(session());

        // The network pins the device to DR7 on channel 4, its only channel:
        // channel 4 carries the FSK rate alone.
        let f_opts = [
            // NewChannelReq: channel 4 at 868.1 MHz, DR7 only.
            0x07u8, 0x04, 0x28, 0x76, 0x84, 0x77,
            // LinkADRReq: DR7, TXPower 0, channel 4 only, NbTrans 1.
            0x03, 0x70, 0x10, 0x00, 0x01,
        ];
        let response = handle_downlink_with_fopts(&mut mac, &f_opts);
        assert!(matches!(response, Response::DownlinkReceived(0)));
        assert_eq!(mac.configuration.data_rate, DR::_7);

        // The backoff steps DR7 down to DR6, a rate no enabled channel carries.
        let mut session = session();
        session.adr_ack_cnt = (super::ADR_ACK_LIMIT + 2 * super::ADR_ACK_DELAY - 1) as u32;
        session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            support,
        );

        // The recovery brings the default channels back and settles on DR5,
        // the highest rate they carry at or below the step target.
        assert_eq!(mac.configuration.data_rate, DR::_5);
        assert_eq!(mac.configuration.tx_power, mac.region.check_tx_power(0).flatten());
        let mask = mac.region.channel_mask_get();
        assert!(mask.is_enabled(0).unwrap(), "the default channels must be back");
        assert!(mask.is_enabled(2).unwrap());
        assert!(mask.is_enabled(4).unwrap(), "the network channel must stay");

        // The next uplink builds a TX configuration on the settled rate.
        let mut rng = SeqRng(0);
        let (_tx, _channel) =
            mac.region.create_tx_config(&mut rng, mac.configuration.data_rate, None);
        assert!(mac.region.channel_mask_validate(&mask, Some(mac.configuration.data_rate)));
    }

    /// The recovery also covers the fixed channel plans: a US915 device on
    /// the 500 kHz channels only steps DR4 down to DR3, a rate no enabled
    /// channel carries. The recovery re-enables every channel and settles DR3.
    #[test]
    fn adr_backoff_fixed_plan_reenables_channels() {
        let support = ModulationSupport::LORA;
        let mut mac = Mac::new(region::Configuration::new(region::Region::US915), 14, 0, support);
        mac.set_session(session());

        // Enable the 500 kHz channels (64-71) only and pin the device to DR4.
        let mut mask = ChannelMask::new(&[0u8; 9]).unwrap();
        mask.set_bank(8, 0xFF);
        mac.region.channel_mask_set(mask);
        mac.configuration.data_rate = DR::_4;

        // The backoff steps DR4 down to DR3, a rate no enabled channel
        // carries: the 125 kHz channels are all disabled.
        let mut session = session();
        session.adr_ack_cnt = (super::ADR_ACK_LIMIT + 2 * super::ADR_ACK_DELAY - 1) as u32;
        session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            support,
        );

        // The recovery re-enables every channel and settles on DR3.
        assert_eq!(mac.configuration.data_rate, DR::_3);
        assert_eq!(mac.configuration.tx_power, mac.region.check_tx_power(0).flatten());
        assert_eq!(mac.region.channel_mask_get(), ChannelMask::default());
    }

    #[test]
    fn adr_ack_req_stays_set_at_lowest_supported_datarate() {
        let mut mac = eu868_mac();
        mac.configuration.data_rate = DR::_0;
        let mut session = session();
        session.adr_ack_cnt = (super::ADR_ACK_LIMIT + super::ADR_ACK_DELAY) as u32;

        let fctrl = uplink_fctrl(&mut session, &mac);
        assert!(fctrl.adr());
        assert!(fctrl.adr_ack_req());
    }

    /// A deterministic RNG returning consecutive u32 values so tests can
    /// rely on distinct channel-selection draws.
    struct SeqRng(u32);

    impl RngCore for SeqRng {
        fn next_u32(&mut self) -> u32 {
            let v = self.0;
            self.0 = self.0.wrapping_add(1);
            v
        }
        fn next_u64(&mut self) -> u64 {
            let v = self.0 as u64;
            self.0 = self.0.wrapping_add(1);
            v
        }
        fn fill_bytes(&mut self, bytes: &mut [u8]) {
            for b in bytes.iter_mut() {
                *b = (self.0 & 0xFF) as u8;
                self.0 = self.0.wrapping_add(1);
            }
        }
        fn try_fill_bytes(&mut self, bytes: &mut [u8]) -> Result<(), rand_core::Error> {
            self.fill_bytes(bytes);
            Ok(())
        }
    }

    #[test]
    fn prepare_buffer_reports_dropped_application_payload() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        let configuration = mac.configuration;
        let max_mac_payload_len =
            mac.region.get_max_payload_length(configuration.data_rate, false, false);
        let session = mac.get_session_mut().unwrap();
        for _ in 0..8 {
            session.uplink.add_mac_command(LinkADRAnsCreator::new());
        }

        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        session
            .prepare_buffer::<256>(
                &SendData { data: &[1, 2, 3], fport: 1, confirmed: false },
                &mut tx,
                &configuration,
                max_mac_payload_len,
            )
            .unwrap();

        assert!(session.take_payload_dropped());
        assert!(!session.take_payload_dropped());
    }

    #[test]
    fn send_reports_dropped_application_payload() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        for _ in 0..8 {
            mac.get_session_mut().unwrap().uplink.add_mac_command(LinkADRAnsCreator::new());
        }

        let mut rng = SeqRng(0);
        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        mac.send::<SeqRng, 256>(
            &mut rng,
            &mut tx,
            &SendData { data: &[1, 2, 3], fport: 1, confirmed: false },
            None,
        )
        .unwrap();

        assert!(mac.take_payload_dropped());
        assert!(!mac.take_payload_dropped());
    }

    /// A payload over the data-rate limit is rejected.
    #[test]
    fn oversized_application_payload_is_rejected() {
        use lorawan::packet_length::phy::mac::{FPORT_LEN, fhdr::FHDR_MIN_LEN};
        let mut mac = eu868_mac();
        mac.set_session(session());
        mac.configuration.data_rate = DR::_0;
        let configuration = mac.configuration;
        let max_mac_payload_len =
            mac.region.get_max_payload_length(configuration.data_rate, false, false);
        // Budget for the payload after FHDR and FPort.
        let max_data = max_mac_payload_len as usize - FHDR_MIN_LEN - FPORT_LEN;

        // One byte past that budget.
        let mut payload: heapless::Vec<u8, 256> = heapless::Vec::new();
        for _ in 0..=max_data {
            payload.push(0x01).unwrap();
        }

        let session = mac.get_session_mut().unwrap();
        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        let result = session.prepare_buffer::<256>(
            &SendData { data: payload.as_slice(), fport: 1, confirmed: false },
            &mut tx,
            &configuration,
            max_mac_payload_len,
        );
        assert!(
            matches!(result, Err(crate::mac::Error::PayloadTooLarge)),
            "a payload over the data-rate limit must be rejected"
        );
    }

    /// MAC commands in FOpts shrink the application payload budget.
    #[test]
    fn mac_commands_shrink_the_application_payload_budget() {
        use lorawan::packet_length::phy::mac::{FPORT_LEN, fhdr::FHDR_MIN_LEN};
        let mut mac = eu868_mac();
        mac.set_session(session());
        mac.configuration.data_rate = DR::_0;
        let configuration = mac.configuration;
        let max_mac_payload_len =
            mac.region.get_max_payload_length(configuration.data_rate, false, false);
        let max_frm_payload = max_mac_payload_len as usize - FHDR_MIN_LEN - FPORT_LEN;

        let session = mac.get_session_mut().unwrap();
        session.uplink.add_mac_command(LinkADRAnsCreator::new());
        let mac_len = session.uplink.mac_commands().len();

        // One byte past the reduced budget.
        let mut payload: heapless::Vec<u8, 256> = heapless::Vec::new();
        for _ in 0..(max_frm_payload - mac_len + 1) {
            payload.push(0x01).unwrap();
        }

        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        let result = session.prepare_buffer::<256>(
            &SendData { data: payload.as_slice(), fport: 1, confirmed: false },
            &mut tx,
            &configuration,
            max_mac_payload_len,
        );
        assert!(
            matches!(result, Err(crate::mac::Error::PayloadTooLarge)),
            "the application payload must fit alongside the MAC commands"
        );
    }

    /// At the highest data rate an oversized payload is rejected before it can
    /// overflow the buffer.
    #[test]
    fn application_payload_at_the_frame_buffer_limit_is_rejected() {
        use lorawan::packet_length::phy::mac::{FPORT_LEN, fhdr::FHDR_MIN_LEN};
        let mut mac = eu868_mac();
        mac.set_session(session());
        mac.configuration.data_rate = DR::_5;
        let configuration = mac.configuration;
        let max_mac_payload_len =
            mac.region.get_max_payload_length(configuration.data_rate, false, false);
        // Budget for the payload after FHDR and FPort.
        let max_data = max_mac_payload_len as usize - FHDR_MIN_LEN - FPORT_LEN;

        // One byte past that budget.
        let mut payload: heapless::Vec<u8, 256> = heapless::Vec::new();
        for _ in 0..=max_data {
            payload.push(0x01).unwrap();
        }

        let session = mac.get_session_mut().unwrap();
        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        let result = session.prepare_buffer::<256>(
            &SendData { data: payload.as_slice(), fport: 1, confirmed: false },
            &mut tx,
            &configuration,
            max_mac_payload_len,
        );
        assert!(
            matches!(result, Err(crate::mac::Error::PayloadTooLarge)),
            "an oversized payload must be rejected, not overflow the buffer"
        );
    }

    /// Application data on FPort 0, reserved for MAC commands, is rejected.
    #[test]
    fn data_payload_on_fport_zero_is_rejected() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        let configuration = mac.configuration;
        let max_mac_payload_len =
            mac.region.get_max_payload_length(configuration.data_rate, false, false);

        let session = mac.get_session_mut().unwrap();
        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        let result = session.prepare_buffer::<256>(
            &SendData { data: &[1, 2, 3], fport: 0, confirmed: false },
            &mut tx,
            &configuration,
            max_mac_payload_len,
        );
        assert!(matches!(result, Err(crate::mac::Error::DataOnFPortZero)));
    }

    #[test]
    fn retransmission_reselects_channel() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        let mut rng = SeqRng(0);
        let mut tx: RadioBuffer<256> = RadioBuffer::new();

        let (first, first_windows, _) = mac
            .send::<SeqRng, 256>(
                &mut rng,
                &mut tx,
                &SendData { data: &[1, 2, 3], fport: 1, confirmed: false },
                None,
            )
            .unwrap();
        let (second, second_windows) =
            mac.retransmit_config::<SeqRng>(&mut rng, tx.as_ref_for_read().len(), None);

        // Each attempt goes through the normal channel selection, so the
        // retransmission hops to another channel at the same data rate, and
        // its RX1 window follows the new channel
        assert_ne!(first.rf.frequency, second.rf.frequency);
        assert_eq!(first.rf.modulation, second.rf.modulation);
        assert_ne!(first_windows.rx1.frequency, second_windows.rx1.frequency);
    }

    #[cfg(feature = "serde")]
    #[test]
    fn session_serde_roundtrip_and_missing_retransmissions() {
        let session = session();
        let json = serde_json::to_string(&session).unwrap();
        let back: Session = serde_json::from_str(&json).unwrap();
        assert_eq!(back.fcnt_up, session.fcnt_up);

        // Sessions serialized before retransmissions existed still
        // deserialize, defaulting to no retransmission in flight.
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        value.as_object_mut().unwrap().remove("retransmissions");
        let back: Session = serde_json::from_value(value).unwrap();
        assert_eq!(back.retransmissions, 0);
    }

    #[test]
    fn rx2_complete_without_retransmission_finalizes_the_cycle() {
        let mut mac = eu868_mac();
        let mut session = session();
        session.retransmissions = 1;

        let response = session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        assert!(matches!(response, Response::RxComplete));
        // The FCntUp was consumed when the frame was prepared, not when the
        // cycle completes.
        assert_eq!(session.fcnt_up, 0);
        assert_eq!(session.retransmissions, 0);
    }

    #[test]
    fn rx2_complete_retransmits_up_to_nb_trans() {
        let mut mac = eu868_mac();
        mac.configuration.nb_trans = 3;
        let mut session = session();
        session.retransmissions = 1;

        let response = session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        assert!(matches!(response, Response::Retransmit));
        assert_eq!(session.fcnt_up, 0);
        assert_eq!(session.retransmissions, 2);

        let response = session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        assert!(matches!(response, Response::Retransmit));
        assert_eq!(session.retransmissions, 3);

        // Third transmission done: the cycle completes (the FCntUp was
        // consumed when the frame was prepared).
        let response = session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        assert!(matches!(response, Response::RxComplete));
        assert_eq!(session.fcnt_up, 0);
        assert_eq!(session.retransmissions, 0);
    }

    #[test]
    fn rx2_complete_retransmits_up_to_high_nb_trans() {
        let mut mac = eu868_mac();
        mac.configuration.nb_trans = 15;
        let mut session = session();
        session.retransmissions = 1;

        for expected in 2..=15 {
            let response = session.rx2_complete(
                mac.configuration.nb_trans,
                &mut mac.configuration,
                &mut mac.region,
                ModulationSupport::LORA,
            );
            assert!(matches!(response, Response::Retransmit));
            assert_eq!(session.retransmissions, expected);
            assert_eq!(session.fcnt_up, 0);
        }
        // 15th transmission done: the cycle completes (the FCntUp was
        // consumed when the frame was prepared)
        let response = session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        assert!(matches!(response, Response::RxComplete));
        assert_eq!(session.fcnt_up, 0);
    }

    #[test]
    fn retransmissions_do_not_increment_adr_ack_cnt() {
        let mut mac = eu868_mac();
        mac.configuration.nb_trans = 3;
        let mut session = session();
        session.retransmissions = 1;

        // Two retransmissions of the same FCntUp: ADRACKCnt must stay put.
        let response = session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        assert!(matches!(response, Response::Retransmit));
        assert_eq!(session.adr_ack_cnt, 0);

        let response = session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        assert!(matches!(response, Response::Retransmit));
        assert_eq!(session.adr_ack_cnt, 0);

        // The third transmission completes the cycle: only now does
        // ADRACKCnt advance, and by exactly one (the FCntUp was consumed
        // when the frame was prepared).
        let response = session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        assert!(matches!(response, Response::RxComplete));
        assert_eq!(session.fcnt_up, 0);
        assert_eq!(session.adr_ack_cnt, 1);
    }

    #[test]
    fn rx2_complete_terminal_counter_retransmits_the_prepared_frame() {
        let mut mac = eu868_mac();
        mac.configuration.nb_trans = 4;
        let mut session = session();
        // The in-flight frame (FCntUp 0xFFFF_FFFE) was prepared before the
        // counter reached its terminal value; retransmissions reuse the
        // prepared buffer, so the cycle continues.
        session.fcnt_up = 0xFFFF_FFFF;
        session.retransmissions = 1;

        let response = session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        assert!(matches!(response, Response::Retransmit));
    }

    #[test]
    fn rx2_complete_without_uplink_in_flight_finalizes_the_cycle() {
        // retransmissions == 0 (join, multicast setup, certification): the
        // cycle completes even when NbTrans > 1; the FCntUp was consumed when
        // the frame was prepared.
        let mut mac = eu868_mac();
        mac.configuration.nb_trans = 4;
        let mut session = session();

        let response = session.rx2_complete(
            mac.configuration.nb_trans,
            &mut mac.configuration,
            &mut mac.region,
            ModulationSupport::LORA,
        );
        assert!(matches!(response, Response::RxComplete));
        assert_eq!(session.fcnt_up, 0);
    }

    /// FPort 0 sends the queued MAC commands as the FRMPayload (encrypted
    /// with the NwkSKey), with FOpts left empty.
    #[test]
    fn fport_zero_sends_queued_mac_commands_in_frm_payload() {
        let nwkskey = NwkSKey::from([2; 16]);
        let appskey = AppSKey::from([1; 16]);
        let mut session = Session::new(nwkskey, appskey, DevAddr::from_value(1));

        let mut cmd = LinkADRAnsCreator::new();
        cmd.set_channel_mask_ack(true).set_data_rate_ack(true).set_tx_power_ack(true);
        let expected = cmd.build().to_vec();
        session.uplink.add_mac_command(cmd);

        let mut tx: RadioBuffer<256> = RadioBuffer::new();
        let mac = Mac::new(
            region::Configuration::new(region::Region::EU868),
            14,
            0,
            ModulationSupport::LORA,
        );
        let max_mac_payload_len = mac.configuration.max_uplink_payload_len(&mac.region);
        session
            .prepare_buffer::<256>(
                &SendData { data: &[], fport: 0, confirmed: false },
                &mut tx,
                &mac.configuration,
                max_mac_payload_len,
            )
            .unwrap();

        let bytes = tx.as_mut_for_read();
        let nwk_crypto = DefaultCrypto::new(nwkskey.inner());
        let decrypted =
            DecryptedDataPayload::decrypt_in_place(bytes, Some(&nwk_crypto), None, 0).unwrap();
        assert_eq!(decrypted.fhdr().f_opts(), &[] as &[u8]);
        assert_eq!(decrypted.f_port(), Some(0));
        assert_eq!(decrypted.frm_payload(), FrmPayload::MacCommands(&expected[..]));
    }

    #[test]
    fn first_downlink_taken_at_face_value() {
        // Before any downlink is seen, the wire value is accepted as-is even
        // when it is zero (the counter both ends start from).
        assert_eq!(next_fcnt_down(None, 0), Some(0));
        assert_eq!(next_fcnt_down(None, 7), Some(7));
    }

    #[test]
    fn increasing_counter_in_same_epoch() {
        assert_eq!(next_fcnt_down(Some(5), 6), Some(6));
        assert_eq!(next_fcnt_down(Some(100), 200), Some(200));
    }

    #[test]
    fn jump_beyond_max_fcnt_gap_is_dropped() {
        use super::MAX_FCNT_GAP;
        let last = 5;
        // A jump of exactly MAX_FCNT_GAP is still accepted.
        let at_limit = last + MAX_FCNT_GAP as u16;
        assert_eq!(next_fcnt_down(Some(last as u32), at_limit), Some(at_limit as u32));
        // One past the limit is rejected.
        assert_eq!(next_fcnt_down(Some(last as u32), at_limit + 1), None);
    }

    #[test]
    fn replayed_or_stale_counter_is_dropped() {
        // Exact replay of the last counter.
        assert_eq!(next_fcnt_down(Some(6), 6), None);
        // An older counter from the same epoch.
        assert_eq!(next_fcnt_down(Some(6), 5), None);
        // Once a downlink has been seen, a wire value of zero is stale like
        // any other: it neither resets the counter nor bypasses the check.
        assert_eq!(next_fcnt_down(Some(6), 0), None);
    }

    #[test]
    fn counter_is_reconstructed_past_16_bits() {
        // Wire wraps 0xFFFF -> 0x0000: the reconstructed value crosses into the
        // next epoch rather than folding back to zero.
        assert_eq!(next_fcnt_down(Some(0xFFFF), 0), Some(0x1_0000));
        // Further progress inside the high epoch.
        assert_eq!(next_fcnt_down(Some(0x1_0000), 1), Some(0x1_0001));
        // A frame far into the session reconstructs correctly instead of
        // capping at 0xFFFF.
        assert_eq!(next_fcnt_down(Some(0x0003_FFFE), 0xFFFF), Some(0x0003_FFFF));
        assert_eq!(next_fcnt_down(Some(0x0003_FFFF), 0), Some(0x0004_0000));
    }

    #[test]
    fn near_top_of_range_does_not_wrap_backwards() {
        // Reconstruction that would overflow the 32-bit counter is rejected
        // rather than wrapping to a smaller value.
        assert_eq!(next_fcnt_down(Some(0xFFFF_FFFE), 0), None);
    }

    #[test]
    fn set_datarate_honors_the_radio_modulation_support() {
        // LoRa-only radio: the device certifies to the highest set the
        // radio satisfies (DR0..=DR5), so DR6 (LoRa SF7/250k) and DR7
        // (FSK) are rejected even though the region defines them.
        let mut mac = eu868_mac();
        mac.configuration.adr_enabled = false;
        assert_eq!(mac.set_datarate(DR::_6), Err(SetDatarateError::UnsupportedDataRate));
        assert_eq!(mac.set_datarate(DR::_7), Err(SetDatarateError::UnsupportedDataRate));

        // FSK-capable radio: the same DR6 and DR7 are accepted.
        let mut fsk_mac = Mac::new(
            region::Configuration::new(region::Region::EU868),
            14,
            0,
            ModulationSupport { fsk: true, lr_fhss: false },
        );
        fsk_mac.configuration.adr_enabled = false;
        fsk_mac.region.handle_new_channel(
            3,
            867_100_000,
            Some(lorawan::types::DataRateRange::new_range(DR::_0, DR::_7)),
            ModulationSupport { fsk: true, lr_fhss: false },
        );
        assert_eq!(fsk_mac.set_datarate(DR::_6), Ok(()));
        assert_eq!(fsk_mac.set_datarate(DR::_7), Ok(()));
        // The radio still has no FHSS: DR8 is rejected.
        assert_eq!(fsk_mac.set_datarate(DR::_8), Err(SetDatarateError::UnsupportedDataRate));
    }

    #[test]
    fn adr_backoff_skips_unsupported_datarates() {
        let region = region::Configuration::new(region::Region::EU868);
        // LoRa-only radio at DR8 (FHSS): the certified set stops at DR5,
        // so the backoff lands there.
        assert_eq!(
            next_lower_datarate(ModulationSupport::LORA, &region, DR::_8, DR::_0),
            Some(DR::_5)
        );
        // With FSK support, DR8 backs off to the FSK DR7.
        let support = ModulationSupport { fsk: true, lr_fhss: false };
        assert_eq!(next_lower_datarate(support, &region, DR::_8, DR::_0), Some(DR::_7));
        // An FSK-capable radio left on DR7 backs off to DR6.
        assert_eq!(next_lower_datarate(support, &region, DR::_7, DR::_0), Some(DR::_6));
    }

    /// An AU915 Mac with the standard test session and the 400 ms uplink
    /// dwell-time limit on or off.
    #[cfg(feature = "region-au915")]
    fn au915_mac(uplink_dwell_time: bool) -> Mac {
        let mut mac = Mac::new(
            region::Configuration::new(region::Region::AU915),
            21,
            0,
            ModulationSupport::LORA,
        );
        mac.set_session(session());
        mac.configuration.dwell_time.uplink = uplink_dwell_time;
        mac.configuration.data_rate = DR::_2;
        mac
    }

    #[test]
    #[cfg(feature = "region-au915")]
    fn uplink_dwell_time_sets_the_lowest_datarate() {
        // AU915 DR0 and DR1 have no payload size under the limit (RP002
        // Table 35).
        let mac = au915_mac(true);
        assert_eq!(mac.region.min_datarate_for(true), DR::_2);
        assert_eq!(mac.region.min_datarate_for(false), DR::_0);
        assert_eq!(eu868_mac().region.min_datarate_for(true), DR::_0);
    }

    #[test]
    #[cfg(feature = "region-au915")]
    fn link_adr_req_below_the_dwell_time_datarate_is_refused() {
        // LinkADRReq: DR1, TXPower 0, all 125 kHz channels on, NbTrans 1.
        let f_opts = [0x03, 0x10, 0x00, 0x00, 0x61];

        let mut mac = au915_mac(true);
        handle_downlink_with_fopts(&mut mac, &f_opts);
        assert_eq!(mac.configuration.data_rate, DR::_2);
        // LinkADRAns without the data rate ACK. A fixed plan cannot check
        // the mask without a data rate, so that ACK is not set either.
        assert_eq!(mac.pending_mac_commands(), &[0x03, 0b100]);

        let mut mac = au915_mac(false);
        handle_downlink_with_fopts(&mut mac, &f_opts);
        assert_eq!(mac.configuration.data_rate, DR::_1);
        assert_eq!(mac.pending_mac_commands(), &[0x03, 0b111]);
    }

    #[test]
    #[cfg(feature = "region-au915")]
    fn link_adr_req_with_a_downlink_datarate_is_refused() {
        // RP002 2.8.2 puts DR8 to DR13 on downlink-only channels, so
        // the device must refuse an uplink LinkADRReq carrying one.
        // LinkADRReq: DR8, TXPower 0, Cntl 0 with an empty mask, NbTrans 1.
        let f_opts = [0x03, 0x80, 0x00, 0x00, 0x00];

        let mut mac = au915_mac(false);
        handle_downlink_with_fopts(&mut mac, &f_opts);
        assert_eq!(mac.configuration.data_rate, DR::_2);
        // The mask ACK stays clear too: fixed plans need the data rate to
        // know which 125/500 kHz channel set the mask refers to.
        assert_eq!(mac.pending_mac_commands(), &[0x03, 0b100]);
    }

    #[test]
    #[cfg(feature = "region-us915")]
    fn link_adr_req_with_a_downlink_datarate_is_refused_in_us915() {
        // RP002 2.3.2 puts DR8 to DR13 on downlink-only channels.
        // LinkADRReq: DR8, TXPower 0, Cntl 0 with an empty mask, NbTrans 1.
        let f_opts = [0x03, 0x80, 0x00, 0x00, 0x00];

        let mut mac = Mac::new(
            region::Configuration::new(region::Region::US915),
            21,
            0,
            ModulationSupport::LORA,
        );
        mac.set_session(session());
        mac.configuration.data_rate = DR::_2;
        handle_downlink_with_fopts(&mut mac, &f_opts);
        assert_eq!(mac.configuration.data_rate, DR::_2);
        assert_eq!(mac.pending_mac_commands(), &[0x03, 0b100]);
    }

    #[test]
    #[cfg(feature = "region-au915")]
    fn set_datarate_refuses_a_downlink_datarate() {
        use crate::SetDatarateError;
        let mut mac = au915_mac(false);
        mac.configuration.set_adr(false);
        assert_eq!(mac.set_datarate(DR::_8), Err(SetDatarateError::UnsupportedDataRate));
        assert_eq!(mac.set_datarate(DR::_6), Ok(()));
    }

    #[test]
    #[cfg(feature = "region-au915")]
    fn set_datarate_below_the_dwell_time_datarate_is_refused() {
        use crate::SetDatarateError;
        let mut mac = au915_mac(true);
        mac.configuration.set_adr(false);
        assert_eq!(mac.set_datarate(DR::_1), Err(SetDatarateError::UnsupportedDataRate));
        assert_eq!(mac.set_datarate(DR::_2), Ok(()));

        let mut mac = au915_mac(false);
        mac.configuration.set_adr(false);
        assert_eq!(mac.set_datarate(DR::_1), Ok(()));
    }

    #[test]
    #[cfg(feature = "region-au915")]
    fn adr_backoff_stops_at_the_dwell_time_datarate() {
        for (uplink_dwell_time, lowest) in [(true, DR::_2), (false, DR::_0)] {
            let mut mac = au915_mac(uplink_dwell_time);
            mac.configuration.data_rate = DR::_3;
            let mut session = session();
            session.adr_ack_cnt = (super::ADR_ACK_LIMIT + super::ADR_ACK_DELAY) as u32;
            for _ in 0..5 * super::ADR_ACK_DELAY {
                session.rx2_complete(
                    mac.configuration.nb_trans,
                    &mut mac.configuration,
                    &mut mac.region,
                    ModulationSupport::LORA,
                );
            }
            assert_eq!(mac.configuration.data_rate, lowest);
        }
    }

    #[test]
    #[cfg(feature = "region-au915")]
    fn uplink_dwell_time_limits_the_payload() {
        // AU915 DR2: M = 19 under the limit, 59 without (RP002 Table 36),
        // of which 8 bytes are the FHDR and FPort.
        let mut buf: RadioBuffer<256> = RadioBuffer::new();
        let fits = SendData { data: &[0; 11], fport: 1, confirmed: false };
        let too_large = SendData { data: &[0; 12], fport: 1, confirmed: false };

        let mut mac = au915_mac(true);
        assert!(mac.send(&mut SeqRng(0), &mut buf, &fits, None).is_ok());
        assert!(matches!(
            mac.send(&mut SeqRng(0), &mut buf, &too_large, None),
            Err(crate::mac::Error::PayloadTooLarge)
        ));

        let mut mac = au915_mac(false);
        assert!(mac.send(&mut SeqRng(0), &mut buf, &too_large, None).is_ok());
    }

    #[test]
    #[cfg(feature = "region-au915")]
    fn tx_param_setup_req_is_applied_and_answered() {
        let mut mac = au915_mac(false);
        mac.configuration.data_rate = DR::_0;
        // TXParamSetupReq: UplinkDwellTime 1, MaxEIRP 20 dBm.
        handle_downlink_with_fopts(&mut mac, &[0x09, 0x17]);

        assert_eq!(
            mac.configuration.dwell_time,
            region::DwellTime { uplink: true, downlink: false }
        );
        assert_eq!(mac.configuration.max_eirp, Some(20));
        // DR0 is not usable under the uplink limit.
        assert_eq!(mac.configuration.data_rate, DR::_2);
        assert_eq!(mac.pending_mac_commands(), &[0x09]);

        // Lifting the limit leaves the data rate alone.
        handle_downlink_on_port_with_fopts(&mut mac, &[0x09, 0x07], 1, &[], 1, false);
        assert_eq!(mac.configuration.dwell_time, region::DwellTime::default());
        assert_eq!(mac.configuration.data_rate, DR::_2);
    }

    #[test]
    fn tx_param_setup_req_is_ignored_where_the_region_does_not_define_it() {
        let mut mac = eu868_mac();
        mac.set_session(session());
        handle_downlink_with_fopts(&mut mac, &[0x09, 0x37]);

        assert_eq!(mac.configuration.dwell_time, region::DwellTime::default());
        assert_eq!(mac.configuration.max_eirp, None);
        assert!(mac.pending_mac_commands().is_empty());
    }

    #[test]
    #[cfg(feature = "region-au915")]
    fn tx_param_setup_req_sets_the_maximum_eirp() {
        fn uplink_power(mac: &mut Mac) -> i8 {
            let mut buf: RadioBuffer<256> = RadioBuffer::new();
            let send_data = SendData { data: &[1], fport: 1, confirmed: false };
            mac.send(&mut SeqRng(0), &mut buf, &send_data, None).unwrap().0.pw
        }
        let mut mac = Mac::new(
            region::Configuration::new(region::Region::AU915),
            30,
            2,
            ModulationSupport::LORA,
        );
        mac.set_session(session());
        // The AU915 default is 30 dBm EIRP, into a 2 dBi antenna.
        assert_eq!(uplink_power(&mut mac), 28);

        // TXParamSetupReq: MaxEIRP 20 dBm.
        handle_downlink_with_fopts(&mut mac, &[0x09, 0x07]);
        assert_eq!(uplink_power(&mut mac), 18);

        // LinkADRReq: DR2, TXPower 3 (MaxEIRP - 6 dB), all 125 kHz channels.
        handle_downlink_on_port_with_fopts(
            &mut mac,
            &[0x03, 0x23, 0x00, 0x00, 0x61],
            1,
            &[],
            1,
            false,
        );
        assert_eq!(uplink_power(&mut mac), 12);

        // TXParamSetupReq: MaxEIRP 36 dBm, over the 30 dBm the region allows.
        handle_downlink_on_port_with_fopts(&mut mac, &[0x09, 0x0F], 1, &[], 2, false);
        assert_eq!(mac.configuration.max_eirp, Some(30));
        assert_eq!(uplink_power(&mut mac), 22);
    }

    #[test]
    #[cfg(feature = "region-as923-1")]
    fn tx_param_setup_req_raises_the_as923_default_eirp() {
        let mut mac = Mac::new(
            region::Configuration::new(region::Region::AS923_1),
            30,
            0,
            ModulationSupport::LORA,
        );
        mac.set_session(session());
        // TXParamSetupReq: MaxEIRP 27 dBm, over the 16 dBm default.
        handle_downlink_with_fopts(&mut mac, &[0x09, 0x0B]);
        assert_eq!(mac.configuration.max_eirp, Some(27));
        let mut buf: RadioBuffer<256> = RadioBuffer::new();
        let send_data = SendData { data: &[1], fport: 1, confirmed: false };
        assert_eq!(mac.send(&mut SeqRng(0), &mut buf, &send_data, None).unwrap().0.pw, 27);
    }

    #[test]
    #[cfg(feature = "region-au915")]
    fn au915_starts_under_the_uplink_dwell_time_limit() {
        let mut mac = Mac::new(
            region::Configuration::new(region::Region::AU915),
            21,
            0,
            ModulationSupport::LORA,
        );
        assert_eq!(
            mac.configuration.dwell_time,
            region::DwellTime { uplink: true, downlink: false }
        );
        assert_eq!(mac.configuration.data_rate, DR::_2);

        // The network lifts the limit and the application picks DR0.
        mac.set_session(session());
        handle_downlink_with_fopts(&mut mac, &[0x09, 0x0D]);
        mac.configuration.set_adr(false);
        mac.set_datarate(DR::_0).unwrap();

        // A new join is back under the limit, DR0 included.
        crate::mac::reset_network(&mut mac.region, &mut mac.configuration);
        assert!(mac.configuration.dwell_time.uplink);
        assert_eq!(mac.configuration.max_eirp, None);
        assert_eq!(mac.configuration.data_rate, DR::_2);
    }

    #[test]
    #[cfg(feature = "region-as923-1")]
    fn as923_starts_under_the_uplink_dwell_time_limit() {
        let mac = Mac::new(
            region::Configuration::new(region::Region::AS923_1),
            14,
            0,
            ModulationSupport::LORA,
        );
        assert_eq!(
            mac.configuration.dwell_time,
            region::DwellTime { uplink: true, downlink: false }
        );
        assert_eq!(mac.configuration.data_rate, DR::_2);
    }

    #[test]
    #[cfg(feature = "region-as923-1")]
    fn as923_rx1_follows_the_downlink_dwell_time() {
        use lora_modulation::SpreadingFactor;
        fn rx1_sf(mac: &mut Mac) -> SpreadingFactor {
            let mut buf: RadioBuffer<256> = RadioBuffer::new();
            let send_data = SendData { data: &[1], fport: 1, confirmed: false };
            let (_, rx_windows, _) = mac.send(&mut SeqRng(0), &mut buf, &send_data, None).unwrap();
            let Modulation::LoRa(bb) = rx_windows.rx1.modulation else { panic!("expected LoRa") };
            bb.sf
        }
        let mut mac = Mac::new(
            region::Configuration::new(region::Region::AS923_1),
            14,
            0,
            ModulationSupport::LORA,
        );
        mac.set_session(session());
        mac.configuration.rx1_dr_offset = 2;

        // An uplink at DR2 with RX1DROffset 2 is answered at DR0 (RP002
        // Table 63)...
        assert_eq!(rx1_sf(&mut mac), SpreadingFactor::_12);

        // ...and at DR2 under the downlink limit (Table 64).
        // TXParamSetupReq: DownlinkDwellTime 1, UplinkDwellTime 1, MaxEIRP 16 dBm.
        handle_downlink_with_fopts(&mut mac, &[0x09, 0x35]);
        assert!(mac.configuration.dwell_time.downlink);
        assert_eq!(rx1_sf(&mut mac), SpreadingFactor::_10);
    }
}
