use lorawan::maccommands::parse_uplink_mac_commands;
use lorawan::maccommands::{SerializableMacCommand, UplinkMacCommand};

#[cfg(feature = "serde")]
mod serde;

/// Maximum size of the pending MAC command buffer.
pub(crate) const MAX_MAC_COMMAND_LEN: usize = 255;

#[derive(Default, Debug, Clone, PartialEq)]
pub struct Uplink {
    pending: heapless::Vec<u8, MAX_MAC_COMMAND_LEN>,
    confirmed: bool,
    /// The confirmation came from an RXC listen and must be acknowledged
    /// right away, not on the next regular uplink.
    immediate: bool,
    /// Answer budget of the pending immediate ack. Sending consumes the ack
    /// flag and the budget clears only with a new ack.
    answer: Option<Answer>,
}

/// The budget for answering a confirmed downlink.
#[derive(Default, Debug, Clone, PartialEq)]
struct Answer {
    /// Monotonic time the answer budget started at, `None` without a clock.
    start_ms: Option<u64>,
    /// Time spent answering, accumulated from the waits between copies.
    elapsed_ms: u64,
}

impl Uplink {
    /// Mark the next uplink to acknowledge the last downlink. `immediate` is
    /// set when the downlink was received in an RXC listen: that
    /// acknowledgement goes out right away, before the next regular uplink.
    pub fn set_downlink_confirmation(&mut self, immediate: bool) {
        self.confirmed = true;
        self.immediate = immediate;
        // A new answer starts on a fresh budget.
        self.answer = None;
    }

    pub fn clear_downlink_confirmation(&mut self) {
        self.confirmed = false;
        self.immediate = false;
    }

    /// Start the answer budget of an immediate ack. A retry keeps its anchor.
    pub fn start_answer(&mut self, now_ms: Option<u64>) {
        if self.answer.is_none() {
            self.answer = Some(Answer { start_ms: now_ms, elapsed_ms: 0 });
        }
    }

    /// Charge time spent answering the pending ack.
    pub fn account_answer_time(&mut self, ms: u32) {
        if let Some(answer) = &mut self.answer {
            answer.elapsed_ms = answer.elapsed_ms.saturating_add(u64::from(ms));
        }
    }

    /// Time accumulated answering the pending ack, standing in for the
    /// monotonic clock when there is none.
    pub fn answer_elapsed_ms(&self) -> u64 {
        self.answer.as_ref().map_or(0, |answer| answer.elapsed_ms)
    }

    /// The deadline the pending answer must go by: the anchor plus the
    /// budget, or the budget alone when there is no clock.
    pub fn answer_deadline(&self, budget_ms: u32) -> Option<u64> {
        self.answer
            .as_ref()
            .map(|answer| answer.start_ms.unwrap_or(0).saturating_add(u64::from(budget_ms)))
    }

    /// Whether answering, `additional_ms` included, has run past the budget.
    pub fn answer_over_budget(
        &self,
        now_ms: Option<u64>,
        additional_ms: u32,
        budget_ms: u32,
    ) -> bool {
        let Some(answer) = &self.answer else {
            return false;
        };
        let elapsed = match (now_ms, answer.start_ms) {
            (Some(now), Some(start)) => now.saturating_sub(start),
            _ => answer.elapsed_ms,
        };
        elapsed.saturating_add(u64::from(additional_ms)) > u64::from(budget_ms)
    }

    pub fn confirms_downlink(&self) -> bool {
        self.confirmed
    }

    /// Whether the pending confirmation must be acknowledged immediately.
    pub fn immediate_ack(&self) -> bool {
        self.immediate
    }

    pub fn add_mac_command<M: SerializableMacCommand>(&mut self, cmd: M) {
        // Check that there's still enough room for the CID and payload.
        if self.pending.len() + cmd.payload_len() < MAX_MAC_COMMAND_LEN {
            let _ = self.pending.push(cmd.cid());
            self.pending.extend_from_slice(cmd.payload_bytes()).unwrap();
        }
    }

    pub fn clear_mac_commands(&mut self, retain_acks: bool) {
        // Certain commands have to be retained until their acknowledgment is confirmed
        if retain_acks {
            use UplinkMacCommand::*;
            let mut data: heapless::Vec<u8, MAX_MAC_COMMAND_LEN> = heapless::Vec::new();
            let _: heapless::Vec<_, MAX_MAC_COMMAND_LEN> = parse_uplink_mac_commands(&self.pending)
                .filter_map(Result::ok)
                .filter(|cmd| {
                    matches!(
                        cmd,
                        DlChannelAns(_)
                            | RXParamSetupAns(_)
                            | RXTimingSetupAns(_)
                            | TXParamSetupAns(_)
                    )
                })
                .map(|c| {
                    let _ = data.push(c.cid());
                    data.extend_from_slice(c.payload_bytes()).unwrap();
                })
                .collect();
            self.pending = data;
        } else {
            self.pending.clear();
        }
    }

    pub fn mac_commands(&self) -> &[u8] {
        &self.pending
    }
}

#[cfg(feature = "defmt-03")]
impl defmt::Format for Uplink {
    fn format(&self, f: defmt::Formatter<'_>) {
        defmt::write!(
            f,
            "Uplink {{ pending.len(): {}, confirmed: {} }}",
            self.pending.len(),
            self.confirmed
        )
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use lorawan::maccommands::parse_uplink_mac_commands;
    use lorawan::maccommands::{LinkADRAnsCreator, TXParamSetupAnsCreator};
    #[test]
    fn two_link_adr_ans() {
        let mut uplink = Uplink::default();
        uplink.add_mac_command(LinkADRAnsCreator::new());
        uplink.add_mac_command(LinkADRAnsCreator::new());
        let mut mac_commands = parse_uplink_mac_commands(uplink.mac_commands());
        assert!(matches!(mac_commands.next().unwrap().unwrap(), UplinkMacCommand::LinkADRAns(_)));
        assert!(matches!(mac_commands.next().unwrap().unwrap(), UplinkMacCommand::LinkADRAns(_)));
        assert!(mac_commands.next().is_none());
    }

    #[test]
    fn tx_param_setup_ans_is_kept_until_a_downlink() {
        let mut uplink = Uplink::default();
        uplink.add_mac_command(LinkADRAnsCreator::new());
        uplink.add_mac_command(TXParamSetupAnsCreator::new());
        // An uplink was sent, no downlink followed.
        uplink.clear_mac_commands(true);
        assert_eq!(uplink.mac_commands(), &[0x09]);
        // A downlink was received.
        uplink.clear_mac_commands(false);
        assert!(uplink.mac_commands().is_empty());
    }
}
