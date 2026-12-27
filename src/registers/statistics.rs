//! Sample counts are distinct from actual transport requests (aliases share IO).
use super::*;

#[derive(Debug, Default, Serialize)]
pub struct Summary {
    pub definitions: usize,
    pub states: BTreeMap<String, usize>,
    pub causes: BTreeMap<String, usize>,
    pub acquisitions: BTreeMap<String, usize>,
    pub no_io: usize,
    pub unique_requests: usize,
    pub responded_requests: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_outcomes: Option<ProbeOutcomes>,
}

/// Mutually exclusive sample outcomes, separate from decoded facts and IO counts.
#[derive(Debug, Default, Serialize)]
pub struct ProbeOutcomes {
    pub valid: usize,
    pub unknown: usize,
    pub restricted: usize,
    pub failed: usize,
    pub unsupported: usize,
    pub disabled: usize,
    pub write_only: usize,
    pub stale: usize,
}

// A rejected GDB/Tcl value request can carry Reason::Unknown. A missing
// capability is also Unknown, but was gated before the request started.
fn failed_read(sample: &Sample) -> bool {
    sample.state == State::Error
        || sample.reason == Reason::TransportError
        || (sample.reason == Reason::Unknown
            && sample.state == State::Unavailable
            && sample
                .provenance
                .as_ref()
                .and_then(|p| p.access.as_ref())
                .is_some_and(|a| a.phase != provenance::Phase::Planned))
}

impl capabilities::Probe {
    pub fn outcomes(&self) -> ProbeOutcomes {
        let mut counts = ProbeOutcomes::default();
        for sample in &self.samples {
            match (sample.state, sample.reason) {
                (State::Valid, _) => counts.valid += 1,
                (State::Stale, _) => counts.stale += 1,
                (_, Reason::AccessRestricted) => counts.restricted += 1,
                (_, Reason::WriteOnly) => counts.write_only += 1,
                (_, Reason::FeatureDisabled) => counts.disabled += 1,
                (_, Reason::HardwareNotImplemented | Reason::ReaderUnsupported) => {
                    counts.unsupported += 1
                }
                _ if failed_read(sample) => counts.failed += 1,
                (State::Unsupported, _) => counts.unsupported += 1,
                _ => counts.unknown += 1,
            }
        }
        counts
    }

    pub fn outcome_line(&self) -> String {
        let counts = self.outcomes();
        format!("Probe samples: Valid {} · {counts}", counts.valid)
    }
}

impl std::fmt::Display for ProbeOutcomes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Unknown {} · Restricted {} · Failed {}",
            self.unknown, self.restricted, self.failed
        )?;
        for (label, count) in [
            ("Unsupported", self.unsupported),
            ("Disabled", self.disabled),
            ("Write only", self.write_only),
            ("Stale", self.stale),
        ] {
            if count > 0 {
                write!(f, " · {label} {count}")?;
            }
        }
        Ok(())
    }
}

pub fn summarize_probe(catalogue: &Catalogue, probe: &capabilities::Probe) -> Summary {
    Summary {
        probe_outcomes: Some(probe.outcomes()),
        ..summarize(catalogue, &probe.samples)
    }
}

pub fn summarize(catalogue: &Catalogue, samples: &[Sample]) -> Summary {
    let mut result = Summary {
        definitions: samples.len(),
        ..Summary::default()
    };
    let mut requests = BTreeSet::new();
    let mut responses = BTreeSet::new();
    for sample in samples {
        let state = serde_json::to_value(sample.state)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned();
        *result.states.entry(state).or_default() += 1;
        let register = catalogue.register(&sample.id);
        let policy = register.map(|r| catalogue.read_policy(r));
        let cause = if sample.state == State::Valid {
            "valid"
        } else if sample.state == State::Stale {
            "stale"
        } else if sample.reason == Reason::AccessRestricted {
            "access_restricted"
        } else if sample.reason == Reason::HardwareNotImplemented {
            "hardware_not_implemented"
        } else if policy.is_some_and(|p| !p.0) {
            "write_only"
        } else if sample.reason == Reason::ReaderUnsupported {
            "reader_unsupported"
        } else if sample.reason == Reason::FeatureDisabled {
            "feature_disabled"
        } else if failed_read(sample) {
            "read_error"
        } else if policy.is_some_and(|p| p.1) {
            "manual_side_effect"
        } else if register.is_some_and(|r| r.access_rule.need_enable.is_some())
            && sample.state == State::Unavailable
        {
            "enable_evidence_missing"
        } else {
            "capability_or_observation_missing"
        };
        *result.causes.entry(cause.into()).or_default() += 1;
        if let Some(provenance) = &sample.provenance {
            let acquisition = serde_json::to_value(provenance.acquisition)
                .unwrap()
                .as_str()
                .unwrap()
                .to_owned();
            *result.acquisitions.entry(acquisition).or_default() += 1;
            if let Some(access) = &provenance.access
                && access.phase != provenance::Phase::Planned
            {
                let key = serde_json::to_string(&(
                    &access.context,
                    &access.route,
                    &access.command,
                    access.timestamp_ms,
                ))
                .unwrap();
                requests.insert(key.clone());
                if access.phase == provenance::Phase::Responded {
                    responses.insert(key);
                }
                continue;
            }
        }
        result.no_io += 1;
    }
    result.unique_requests = requests.len();
    result.responded_requests = responses.len();
    result
}
