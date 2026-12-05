mod db;
mod types;

use std::{collections::HashMap, sync::Arc};

use uuid::Uuid;

use crate::{
    component::{TargetChange, device::DeviceId},
    db::{Database, Transaction, TransactionError},
    journal::{Journal, JournalContext, event::Event},
    vault::VaultSession,
};

pub(crate) use self::types::{
    BindingAccessTarget, BindingContext, BindingError, BindingEvaluationCode, BindingId,
    BindingInput, BindingNegotiationId, BindingPassword, BindingPresentation, BindingProjection,
    BindingSubmissionEpoch, BoundTarget, MaterializedBinding,
};
use self::types::{BindingFact, NegotiationFact};

#[derive(Debug, PartialEq, Eq)]
enum IngestOutcome {
    Unchanged,
    Bound {
        /// Binding identity inserted by the committed ingest transaction.
        binding_id: Uuid,
        /// Seat code selected from the committed binding's seat row.
        seat_code: String,
    },
    Rejected {
        /// Evaluation newly committed for this submission epoch.
        code: BindingEvaluationCode,
    },
}

pub(crate) struct BindingComponent {
    database: Database,
    vault: Arc<VaultSession>,
    /// Emit-only handle for facts committed by this component.
    journal: Journal,
}

impl BindingComponent {
    pub(crate) const fn new(
        database: Database,
        vault: Arc<VaultSession>,
        journal: Journal,
    ) -> Self {
        Self {
            database,
            vault,
            journal,
        }
    }

    pub(crate) async fn ingest(
        &self,
        device_id: DeviceId,
        input: Option<BindingInput>,
        context: JournalContext,
    ) -> Result<(), BindingError> {
        let initial_negotiation_id = BindingNegotiationId::new();
        let binding_id = BindingId::new();
        let outcome = self
            .database
            .write(move |transaction| {
                require_enabled_device(transaction, &device_id)?;
                let has_binding = db::device_has_binding(transaction, &device_id)?;
                let negotiation = db::find_negotiation(transaction, &device_id)?;
                match (has_binding, negotiation) {
                    (true, Some(_)) => Err(BindingError::InvalidPersistedFacts {
                        source: crate::db::PersistenceError::invalid("persisted facts"),
                    }),
                    (true, None) => Ok(IngestOutcome::Unchanged),
                    (false, negotiation) => {
                        let negotiation = if let Some(row) = negotiation {
                            NegotiationFact::from_persisted(&row)?
                        } else {
                            require_one(db::insert_negotiation(
                                transaction,
                                &device_id,
                                initial_negotiation_id.value(),
                            )?)?;
                            NegotiationFact::new(initial_negotiation_id)
                        };
                        ingest_submission(
                            transaction,
                            &device_id,
                            &negotiation,
                            input.as_ref(),
                            binding_id,
                        )
                    }
                }
            })
            .await
            .map_err(TransactionError::into_error)?;
        self.record_ingest(device_id, context, outcome);
        Ok(())
    }

    fn record_ingest(&self, device_id: DeviceId, context: JournalContext, outcome: IngestOutcome) {
        use crate::journal::event::{
            payload::{BindingBound, BindingRejected},
            types::BindingCode,
        };
        let context = context.with_device(device_id);
        match outcome {
            IngestOutcome::Unchanged => {}
            IngestOutcome::Bound {
                binding_id,
                seat_code,
            } => {
                if let Some(seat_code) = committed_seat_code(&seat_code) {
                    self.journal.emit(
                        Event::BindingBound(BindingBound {
                            binding_id,
                            seat_code: seat_code.clone(),
                        }),
                        context.with_seat(seat_code),
                    );
                }
            }
            IngestOutcome::Rejected { code } => {
                let code = match code {
                    BindingEvaluationCode::NotFound => BindingCode::NotFound,
                    BindingEvaluationCode::Unmapped => BindingCode::Unmapped,
                    BindingEvaluationCode::Occupied => BindingCode::Occupied,
                };
                self.journal
                    .emit(Event::BindingRejected(BindingRejected { code }), context);
            }
        }
    }

    pub(crate) async fn materialize(
        &self,
        device_id: DeviceId,
    ) -> Result<MaterializedBinding, BindingError> {
        let initial_negotiation_id = BindingNegotiationId::new();
        let fact = self
            .database
            .write(move |transaction| {
                require_enabled_device(transaction, &device_id)?;
                let has_binding = db::device_has_binding(transaction, &device_id)?;
                let negotiation = db::find_negotiation(transaction, &device_id)?;
                match (has_binding, negotiation) {
                    (true, Some(_)) => Err(BindingError::InvalidPersistedFacts {
                        source: crate::db::PersistenceError::invalid("persisted facts"),
                    }),
                    (true, None) => db::find_bound_target(transaction, &device_id)?
                        .map(BindingFact::Bound)
                        .ok_or(BindingError::InvalidPersistedFacts {
                            source: crate::db::PersistenceError::invalid("persisted facts"),
                        }),
                    (false, Some(row)) => {
                        NegotiationFact::from_persisted(&row).map(BindingFact::Unbound)
                    }
                    (false, None) => {
                        require_one(db::insert_negotiation(
                            transaction,
                            &device_id,
                            initial_negotiation_id.value(),
                        )?)?;
                        Ok(BindingFact::Unbound(NegotiationFact::new(
                            initial_negotiation_id,
                        )))
                    }
                }
            })
            .await
            .map_err(TransactionError::into_error)?;

        self.resolve(fact)
    }

    /// Reads the current durable Binding target without creating a negotiation.
    pub(crate) async fn read_current(
        &self,
        device_id: DeviceId,
    ) -> Result<Option<BindingProjection>, BindingError> {
        self.database
            .read(move |transaction| {
                require_existing_device(transaction, &device_id)?;
                let has_binding = db::device_has_binding(transaction, &device_id)?;
                let negotiation = db::find_negotiation(transaction, &device_id)?;
                match (has_binding, negotiation) {
                    (true, Some(_)) => Err(BindingError::InvalidPersistedFacts {
                        source: crate::db::PersistenceError::invalid("persisted facts"),
                    }),
                    (true, None) => db::find_bound_context(transaction, &device_id)?
                        .as_ref()
                        .map(BindingContext::from_persisted)
                        .transpose()?
                        .map(BindingProjection::Bound)
                        .ok_or(BindingError::InvalidPersistedFacts {
                            source: crate::db::PersistenceError::invalid("persisted facts"),
                        })
                        .map(Some),
                    (false, Some(row)) => NegotiationFact::from_persisted(&row)
                        .map(NegotiationFact::into_intent)
                        .map(BindingProjection::Unbound)
                        .map(Some),
                    (false, None) => Ok(None),
                }
            })
            .await
            .map_err(TransactionError::into_error)
    }

    /// Reads and validates every current redacted Binding projection in two queries.
    pub(crate) async fn read_all_current(
        &self,
    ) -> Result<HashMap<DeviceId, BindingProjection>, BindingError> {
        self.database
            .read(|transaction| {
                let negotiations = db::list_negotiations(transaction)?;
                let contexts = db::list_bound_contexts(transaction)?;
                let mut projections = HashMap::with_capacity(negotiations.len() + contexts.len());
                for (device_id, row) in negotiations {
                    let device_id =
                        DeviceId::parse(&device_id).ok_or(BindingError::InvalidPersistedFacts {
                            source: crate::db::PersistenceError::invalid("persisted facts"),
                        })?;
                    let projection = BindingProjection::Unbound(
                        NegotiationFact::from_persisted(&row)?.into_intent(),
                    );
                    projections.insert(device_id, projection);
                }
                for (device_id, row) in contexts {
                    let device_id =
                        DeviceId::parse(&device_id).ok_or(BindingError::InvalidPersistedFacts {
                            source: crate::db::PersistenceError::invalid("persisted facts"),
                        })?;
                    let projection =
                        BindingProjection::Bound(BindingContext::from_persisted(&row)?);
                    if projections.insert(device_id, projection).is_some() {
                        return Err(BindingError::InvalidPersistedFacts {
                            source: crate::db::PersistenceError::invalid("persisted facts"),
                        });
                    }
                }
                Ok(projections)
            })
            .await
            .map_err(TransactionError::into_error)
    }

    fn resolve(&self, fact: BindingFact) -> Result<MaterializedBinding, BindingError> {
        match fact {
            BindingFact::Unbound(negotiation) => Ok(MaterializedBinding {
                intent: Some(negotiation.into_intent()),
                target: BindingAccessTarget { bound: None },
            }),
            BindingFact::Bound(row) => {
                let context = BindingContext::from_persisted(&row.context)?;
                let plaintext = self
                    .vault
                    .open(&row.nonce, &row.ciphertext)
                    .map_err(|source| BindingError::VaultFailure { source })?;
                let password = BindingPassword::new(plaintext)?;
                Ok(MaterializedBinding {
                    intent: None,
                    target: BindingAccessTarget {
                        bound: Some(BoundTarget {
                            context,
                            password,
                            presentation: row.presentation,
                        }),
                    },
                })
            }
        }
    }

    /// Removes the current Binding and starts a fresh negotiation if needed.
    pub(crate) async fn unbind(
        &self,
        device_id: DeviceId,
        context: JournalContext,
    ) -> Result<TargetChange, BindingError> {
        let replacement_negotiation_id = BindingNegotiationId::new();
        let seat_code = self
            .database
            .write(move |transaction| {
                require_existing_device(transaction, &device_id)?;
                let seat_code = db::find_bound_seat_code(transaction, &device_id)?;
                let negotiation = db::find_negotiation(transaction, &device_id)?;
                match (seat_code.as_ref(), negotiation) {
                    (Some(_), Some(_)) => {
                        return Err(BindingError::InvalidPersistedFacts {
                            source: crate::db::PersistenceError::invalid("persisted facts"),
                        });
                    }
                    (Some(_), None) => {
                        require_one(db::delete_binding(transaction, &device_id)?)?;
                        require_one(db::insert_negotiation(
                            transaction,
                            &device_id,
                            replacement_negotiation_id.value(),
                        )?)?;
                    }
                    (None, Some(_)) => {}
                    (None, None) => require_one(db::insert_negotiation(
                        transaction,
                        &device_id,
                        replacement_negotiation_id.value(),
                    )?)?,
                }
                Ok(seat_code)
            })
            .await
            .map_err(TransactionError::into_error)?;
        if let Some(seat_code) = seat_code.as_deref().and_then(committed_seat_code) {
            self.journal.emit(
                Event::BindingUnbound(crate::journal::event::payload::BindingUnbound {
                    seat_code: seat_code.clone(),
                }),
                context.with_device(device_id).with_seat(seat_code),
            );
        }
        Ok(TargetChange::device(device_id))
    }
}

fn committed_seat_code(value: &str) -> Option<crate::journal::event::types::SeatCode> {
    crate::journal::event::types::SeatCode::from_committed_binding(value)
        .inspect_err(|error| tracing::warn!(error = %snafu::Report::from_error(error), "committed binding is outside journal bounds"))
        .ok()
}

fn ingest_submission(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
    negotiation: &NegotiationFact,
    input: Option<&BindingInput>,
    binding_id: BindingId,
) -> Result<IngestOutcome, BindingError> {
    let Some(input) = input else {
        return Ok(IngestOutcome::Unchanged);
    };
    if input.negotiation_id != negotiation.negotiation_id {
        return Ok(IngestOutcome::Unchanged);
    }
    if let Some(rejected) = negotiation.rejected_submission.as_ref() {
        match input
            .submission_epoch
            .value()
            .cmp(&rejected.submission_epoch.value())
        {
            std::cmp::Ordering::Less => return Ok(IngestOutcome::Unchanged),
            std::cmp::Ordering::Equal if input.seat_code == rejected.seat_code => {
                return Ok(IngestOutcome::Unchanged);
            }
            std::cmp::Ordering::Equal => return Err(BindingError::ConflictingSubmission),
            std::cmp::Ordering::Greater => {}
        }
    }

    let seat = db::find_submission_seat(transaction, &input.seat_code)?;
    let evaluation = match seat.as_ref() {
        None => Some(BindingEvaluationCode::NotFound),
        Some(seat) if !seat.mapped => Some(BindingEvaluationCode::Unmapped),
        Some(seat) if seat.occupied => Some(BindingEvaluationCode::Occupied),
        Some(_) => None,
    };
    if let Some(evaluation) = evaluation {
        return require_one(db::store_evaluation(
            transaction,
            device_id,
            negotiation.negotiation_id.value(),
            input.submission_epoch.value(),
            &input.seat_code,
            evaluation.as_persisted(),
        )?)
        .map(|()| IngestOutcome::Rejected { code: evaluation });
    }

    let seat = seat.ok_or(BindingError::InvalidPersistedFacts {
        source: crate::db::PersistenceError::invalid("persisted facts"),
    })?;
    require_one(db::insert_binding(
        transaction,
        binding_id.value(),
        device_id,
        seat.seat_id,
    )?)?;
    require_one(db::delete_negotiation(
        transaction,
        device_id,
        negotiation.negotiation_id.value(),
    )?)?;
    Ok(IngestOutcome::Bound {
        binding_id: binding_id.value(),
        seat_code: seat.seat_code,
    })
}

fn require_enabled_device(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
) -> Result<(), BindingError> {
    match db::find_device_state(transaction, device_id)?.as_deref() {
        None => Err(BindingError::DeviceNotFound),
        Some("enabled") => Ok(()),
        Some("disabled" | "revoked") => Err(BindingError::DeviceNotEligible),
        Some(_) => Err(BindingError::InvalidPersistedFacts {
            source: crate::db::PersistenceError::invalid("persisted facts"),
        }),
    }
}

fn require_existing_device(
    transaction: &mut Transaction<'_>,
    device_id: &DeviceId,
) -> Result<(), BindingError> {
    match db::find_device_state(transaction, device_id)?.as_deref() {
        None => Err(BindingError::DeviceNotFound),
        Some("enabled" | "disabled" | "revoked") => Ok(()),
        Some(_) => Err(BindingError::InvalidPersistedFacts {
            source: crate::db::PersistenceError::invalid("persisted facts"),
        }),
    }
}

fn require_one(updated: usize) -> Result<(), BindingError> {
    if updated == 1 {
        Ok(())
    } else {
        Err(BindingError::InvalidPersistedFacts {
            source: crate::db::PersistenceError::unexpected_row_count(1, updated),
        })
    }
}

#[cfg(test)]
mod tests;
