use super::{DeviceComponent, DeviceError, DeviceId, DeviceState, db};
use crate::db::TransactionError;
use natsume_workstation_protocol::{generated::WorkstationEnvironment, valid_template_version};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, specta::Type)]
pub(crate) struct EnvironmentSample {
    pub(crate) client_version: String,
    pub(crate) template_version: Option<String>,
    #[specta(type=specta_typescript::Number)]
    pub(crate) sampled_at_unix_ms: i64,
}

impl EnvironmentSample {
    pub(crate) fn parse(value: &WorkstationEnvironment) -> Option<Self> {
        let version = &value.client_version;
        if value.sampled_at_unix_ms <= 0
            || value.sampled_at_unix_ms > 9_007_199_254_740_991
            || version.is_empty()
            || version.len() > 64
            || !version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
        {
            return None;
        }
        Some(Self {
            client_version: version.clone(),
            template_version: value
                .template_version
                .as_ref()
                .filter(|v| valid_template_version(v))
                .cloned(),
            sampled_at_unix_ms: value.sampled_at_unix_ms,
        })
    }
}

#[derive(Debug, PartialEq, Eq, serde::Serialize, specta::Type)]
pub(crate) struct EnvironmentBaseline {
    pub(crate) source_device_id: String,
    #[specta(type=specta_typescript::Number)]
    pub(crate) saved_at_unix_ms: i64,
    pub(crate) client_version: String,
    pub(crate) template_version: String,
}

impl DeviceComponent {
    pub(crate) async fn environment_baseline(
        &self,
    ) -> Result<Option<EnvironmentBaseline>, DeviceError> {
        self.database
            .read(|tx| Ok(db::environment::load(tx)?))
            .await
            .map_err(TransactionError::into_error)
    }

    pub(crate) async fn save_environment(
        &self,
        id: DeviceId,
        client_version: String,
        template_version: String,
    ) -> Result<Option<EnvironmentBaseline>, DeviceError> {
        self.database
            .write(move |tx| {
                if Self::target_device_state(tx, &id)? != Some(DeviceState::Enabled) {
                    return Ok(None);
                }
                let baseline = EnvironmentBaseline {
                    source_device_id: id.as_text(),
                    client_version,
                    template_version,
                    saved_at_unix_ms: db::current_unix_ms(tx)?,
                };
                db::environment::save(tx, &baseline)?;
                Ok(Some(baseline))
            })
            .await
            .map_err(TransactionError::into_error)
    }
}
