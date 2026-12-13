use super::{DeviceControl, actor::DeviceConnectionState};
use crate::component::device::{
    DeviceError, DeviceId, DeviceListFilter, DeviceProjection, EnvironmentBaseline,
    EnvironmentSample,
};

#[derive(serde::Serialize, specta::Type)]
pub(crate) struct EnvironmentOverview {
    baseline: Option<EnvironmentBaseline>,
    devices: Vec<DeviceEnvironment>,
}
#[derive(serde::Serialize, specta::Type)]
struct DeviceEnvironment {
    device_id: String,
    sample: Option<EnvironmentSample>,
    comparison: EnvironmentComparison,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, specta::Type)]
#[serde(rename_all = "snake_case")]
enum EnvironmentComparison {
    NoBaseline,
    Unknown,
    Matches,
    Different,
}

fn compare(
    sample: Option<&EnvironmentSample>,
    baseline: Option<&EnvironmentBaseline>,
) -> EnvironmentComparison {
    let Some(baseline) = baseline else {
        return EnvironmentComparison::NoBaseline;
    };
    let Some(sample) = sample else {
        return EnvironmentComparison::Unknown;
    };
    if sample.client_version != baseline.client_version
        || sample
            .template_version
            .as_ref()
            .is_some_and(|t| *t != baseline.template_version)
    {
        EnvironmentComparison::Different
    } else if sample.template_version.is_none() {
        EnvironmentComparison::Unknown
    } else {
        EnvironmentComparison::Matches
    }
}

fn current(state: DeviceConnectionState) -> Option<EnvironmentSample> {
    match state {
        DeviceConnectionState::Active { actual, .. } => actual.environment,
        DeviceConnectionState::Offline | DeviceConnectionState::AwaitingFreshState => None,
    }
}

impl DeviceControl {
    pub(crate) async fn environments(&self) -> Result<EnvironmentOverview, DeviceError> {
        let baseline = self.device.environment_baseline().await?;
        let ids: Vec<_> = self
            .device
            .list_devices(DeviceListFilter::All)
            .await?
            .into_iter()
            .map(DeviceProjection::device_id)
            .collect();
        let mut states = self.registry.read_connection_states(&ids).await;
        let devices = ids
            .into_iter()
            .map(|id| {
                let sample = states.remove(&id).and_then(current);
                DeviceEnvironment {
                    device_id: id.as_text(),
                    comparison: compare(sample.as_ref(), baseline.as_ref()),
                    sample,
                }
            })
            .collect();
        Ok(EnvironmentOverview { baseline, devices })
    }

    pub(crate) async fn set_environment_baseline(
        &self,
        id: DeviceId,
        client: String,
        template: String,
    ) -> Result<Option<EnvironmentBaseline>, DeviceError> {
        let Some(sample) = current(self.registry.read_connection_state(id).await) else {
            return Ok(None);
        };
        if sample.client_version != client || sample.template_version.as_ref() != Some(&template) {
            return Ok(None);
        }
        self.device.save_environment(id, client, template).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use natsume_workstation_protocol::generated::WorkstationEnvironment;
    #[test]
    fn partial_environment_never_reports_a_match() {
        let baseline = EnvironmentBaseline {
            source_device_id: "source".into(),
            saved_at_unix_ms: 1,
            client_version: "2.13.1".into(),
            template_version: format!("sha256-{}", "a".repeat(64)),
        };
        let mut wire = WorkstationEnvironment {
            client_version: "2.13.1".into(),
            template_version: Some("invalid".into()),
            sampled_at_unix_ms: 2,
        };
        let sample = EnvironmentSample::parse(&wire);
        assert_eq!(
            compare(sample.as_ref(), None),
            EnvironmentComparison::NoBaseline
        );
        assert_eq!(
            compare(sample.as_ref(), Some(&baseline)),
            EnvironmentComparison::Unknown
        );
        wire.client_version = "2.13.2".into();
        assert_eq!(
            compare(EnvironmentSample::parse(&wire).as_ref(), Some(&baseline)),
            EnvironmentComparison::Different
        );
        wire.client_version = "bad\nversion".into();
        assert!(EnvironmentSample::parse(&wire).is_none());
    }
}
