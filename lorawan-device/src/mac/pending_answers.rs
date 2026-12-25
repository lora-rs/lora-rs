/// Pending package answers: answers to downlink MAC commands that go out
/// as their own uplink (FPort 224, FPort 200) instead of in the next
/// uplink's FOpts.
///
/// Sent right away, in priority order. If one is still pending when the
/// application sends data, it replaces the data.
#[derive(Clone, Debug, Default)]
pub(crate) struct PendingAnswers {
    /// Staged certification answer.
    #[cfg(feature = "certification")]
    certification: Option<heapless::Vec<u8, 256>>,
    /// Staged multicast setup answers.
    #[cfg(feature = "multicast")]
    multicast_setup: Option<heapless::Vec<u8, 256>>,
}

impl PendingAnswers {
    /// Stage a certification answer, replacing a previously staged one.
    #[cfg(feature = "certification")]
    pub(crate) fn stage_certification(&mut self, answer: heapless::Vec<u8, 256>) {
        self.certification = Some(answer)
    }

    /// Append a multicast setup answer to the staged answers.
    #[cfg(feature = "multicast")]
    pub(crate) fn stage_multicast_setup(&mut self, answer: &heapless::Vec<u8, 256>) {
        match &mut self.multicast_setup {
            Some(staged) => staged.extend_from_slice(answer).unwrap(),
            None => self.multicast_setup = Some(heapless::Vec::from_slice(answer).unwrap()),
        }
    }

    /// Whether a package answer is pending
    pub(crate) fn has_pending_package_answer(&self) -> bool {
        #[cfg(feature = "certification")]
        if self.certification.is_some() {
            return true;
        }
        #[cfg(feature = "multicast")]
        if self.multicast_setup.is_some() {
            return true;
        }
        false
    }

    /// The payload length of the pending package answer, if any.
    pub(crate) fn pending_package_answer_len(&self) -> Option<usize> {
        #[cfg(feature = "certification")]
        if let Some(data) = &self.certification {
            return Some(data.len());
        }
        #[cfg(feature = "multicast")]
        if let Some(data) = &self.multicast_setup {
            return Some(data.len());
        }
        None
    }

    /// Take the staged certification answer, if any.
    #[cfg(feature = "certification")]
    pub(crate) fn take_due_certification(&mut self) -> Option<heapless::Vec<u8, 256>> {
        self.certification.take()
    }

    /// Take the staged multicast setup answers, if any.
    #[cfg(feature = "multicast")]
    pub(crate) fn take_due_multicast_setup(&mut self) -> Option<heapless::Vec<u8, 256>> {
        self.multicast_setup.take()
    }
}

#[cfg(feature = "defmt-03")]
impl defmt::Format for PendingAnswers {
    fn format(&self, f: defmt::Formatter<'_>) {
        defmt::write!(f, "PendingAnswers {{ len: {:?} }}", self.pending_package_answer_len());
    }
}

#[cfg(test)]
mod test {
    use super::*;
    #[cfg(any(feature = "certification", feature = "multicast"))]
    use heapless::Vec;

    #[cfg(any(feature = "certification", feature = "multicast"))]
    fn answer(bytes: &[u8]) -> Vec<u8, 256> {
        Vec::from_slice(bytes).unwrap()
    }

    #[cfg(feature = "certification")]
    #[test]
    fn certification_answer_is_staged_and_taken_once() {
        let mut answers = PendingAnswers::default();
        assert!(answers.take_due_certification().is_none());
        answers.stage_certification(answer(&[1, 2, 3]));
        assert_eq!(answers.take_due_certification(), Some(answer(&[1, 2, 3])));
        assert!(answers.take_due_certification().is_none());
    }

    #[cfg(feature = "certification")]
    #[test]
    fn certification_answer_replaces_the_previously_staged_one() {
        let mut answers = PendingAnswers::default();
        answers.stage_certification(answer(&[1]));
        answers.stage_certification(answer(&[2, 3]));
        assert_eq!(answers.take_due_certification(), Some(answer(&[2, 3])));
    }

    #[cfg(feature = "multicast")]
    #[test]
    fn multicast_setup_answers_accumulate() {
        let mut answers = PendingAnswers::default();
        answers.stage_multicast_setup(&answer(&[1]));
        answers.stage_multicast_setup(&answer(&[2, 3]));
        assert_eq!(answers.take_due_multicast_setup(), Some(answer(&[1, 2, 3])));
        assert!(answers.take_due_multicast_setup().is_none());
    }
}
