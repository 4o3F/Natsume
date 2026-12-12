use super::{
    BindingComponent, BindingError, BindingId, BindingNegotiationId, DeviceComponent, DeviceId, db,
    require_enabled_device, require_existing_device, require_one,
};
use crate::{
    component::{
        home::HomeComponent, power::PowerControlComponent, session::SessionControlComponent,
    },
    db::TransactionError,
};
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(crate) struct Replacement {
    pub(crate) original: DeviceId,
    pub(crate) previous: Uuid,
    pub(crate) spare: DeviceId,
}

#[derive(Clone, Copy)]
pub(crate) struct SpareProof {
    pub(crate) reset: u64,
    pub(crate) terminate: Option<u64>,
    pub(crate) negotiation: Uuid,
}

impl BindingComponent {
    pub(crate) async fn spares(&self) -> Result<Vec<(DeviceId, i64, bool)>, BindingError> {
        self.database
            .read(|tx| {
                let now = DeviceComponent::now_ms(tx)?;
                Ok(db::spares(tx)?
                    .into_iter()
                    .map(|(id, baseline, deadline)| {
                        (id, baseline, deadline.is_some_and(|end| end >= now))
                    })
                    .collect())
            })
            .await
            .map_err(TransactionError::into_error)
    }

    pub(crate) async fn set_spare(&self, id: DeviceId, reserve: bool) -> Result<(), BindingError> {
        self.database
            .write(move |tx| {
                require_existing_device(tx, &id)?;
                if reserve {
                    require_enabled_device(tx, &id)?;
                    if db::device_has_binding(tx, &id)? {
                        return Err(BindingError::DeviceNotEligible);
                    }
                    if db::spare_baseline(tx, &id)?.is_none() {
                        let epoch = HomeComponent::reset_baseline(tx, &id)?;
                        require_one(db::add_spare(tx, &id, epoch)?)?;
                    }
                } else if db::remove_spare(tx, &id)? == 1 {
                    // A submission made while reserved must not bind after release.
                    if let Some(row) = db::find_negotiation(tx, &id)? {
                        require_one(db::delete_negotiation(tx, &id, row.negotiation_id)?)?;
                        require_one(db::insert_negotiation(
                            tx,
                            &id,
                            BindingNegotiationId::new().value(),
                        )?)?;
                    }
                }
                Ok(())
            })
            .await
            .map_err(TransactionError::into_error)
    }

    // Each original binding can be transferred once. Replay before checking current eligibility.
    pub(crate) async fn replace(
        &self,
        request: Replacement,
        proof: Option<SpareProof>,
        context: crate::journal::JournalContext,
    ) -> Result<(String, bool), BindingError> {
        let (binding, seat) = self
            .database
            .write(move |tx| {
                let Replacement {
                    original,
                    previous,
                    spare,
                } = request;
                if let Some((old, new, binding)) = db::receipt(tx, previous)? {
                    if old != original.as_text() || new != spare.as_text() {
                        return Err(BindingError::ConflictingSubmission);
                    }
                    return Ok((binding, None));
                }
                let proof = proof.ok_or(BindingError::DeviceNotEligible)?;
                require_enabled_device(tx, &original)?;
                require_enabled_device(tx, &spare)?;
                let context = db::find_bound_context(tx, &original)?
                    .filter(|row| row.binding_id == previous)
                    .ok_or(BindingError::ConflictingSubmission)?;
                let baseline =
                    db::spare_baseline(tx, &spare)?.ok_or(BindingError::DeviceNotEligible)?;
                let now = DeviceComponent::now_ms(tx)?;
                if db::device_has_binding(tx, &spare)?
                    || db::find_negotiation(tx, &spare)?
                        .is_none_or(|row| row.negotiation_id != proof.negotiation)
                    || proof.reset <= baseline.cast_unsigned()
                    || HomeComponent::reset_baseline(tx, &spare)?.cast_unsigned() != proof.reset
                    || !SessionControlComponent::matches_waiting(tx, &spare, proof.terminate)?
                    || PowerControlComponent::pending_shutdown(tx, &spare, now)?
                {
                    return Err(BindingError::DeviceNotEligible);
                }
                let seat = db::find_submission_seat(tx, &context.seat_code)?
                    .filter(|row| row.mapped)
                    .ok_or(BindingError::ConflictingSubmission)?;
                let binding = BindingId::new().value();
                require_one(db::delete_negotiation(tx, &spare, proof.negotiation)?)?;
                require_one(db::remove_spare(tx, &spare)?)?;
                require_one(db::delete_binding(tx, &original)?)?;
                require_one(db::insert_negotiation(
                    tx,
                    &original,
                    BindingNegotiationId::new().value(),
                )?)?;
                require_one(DeviceComponent::disable_replaced(tx, &original)?)?;
                require_one(db::insert_binding(tx, binding, &spare, seat.seat_id)?)?;
                require_one(db::save_receipt(tx, request, binding, now)?)?;
                Ok((binding.to_string(), Some((binding, seat.seat_code))))
            })
            .await
            .map_err(TransactionError::into_error)?;
        let Some((binding_id, seat_code)) = seat else {
            return Ok((binding, false));
        };
        if let Some(code) = super::committed_seat_code(&seat_code) {
            self.journal.emit(
                crate::journal::event::Event::BindingUnbound(
                    crate::journal::event::payload::BindingUnbound {
                        seat_code: code.clone(),
                    },
                ),
                context
                    .clone()
                    .with_device(request.original)
                    .with_seat(code),
            );
        }
        self.record_ingest(
            request.spare,
            context,
            super::IngestOutcome::Bound {
                binding_id,
                seat_code,
            },
        );
        Ok((binding, true))
    }
}
