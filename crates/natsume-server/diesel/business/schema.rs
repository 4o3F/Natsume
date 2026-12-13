// @generated automatically by Diesel CLI.

diesel::table! {
    account_mappings (seat_id) {
        seat_id -> Text,
        account_id -> Text,
    }
}

diesel::table! {
    accounts (account_id) {
        account_id -> Text,
        domjudge_username -> Text,
        credential_revision -> BigInt,
    }
}

diesel::table! {
    binding_negotiations (device_id) {
        device_id -> Text,
        negotiation_id -> Text,
        submission_epoch -> Nullable<BigInt>,
        seat_code -> Nullable<Text>,
        evaluation_error_code -> Nullable<Text>,
    }
}

diesel::table! {
    device_bindings (binding_id) {
        binding_id -> Text,
        device_id -> Text,
        seat_id -> Text,
    }
}

diesel::table! {
    device_control_keys (public_key) {
        public_key -> Binary,
        device_id -> Text,
        status -> Text,
        activated_at_unix_ms -> BigInt,
        retired_at_unix_ms -> Nullable<BigInt>,
    }
}

diesel::table! {
    device_home_targets (device_id) {
        device_id -> Text,
        reset_epoch -> Nullable<BigInt>,
    }
}

diesel::table! {
    device_power_targets (device_id) {
        device_id -> Text,
        shutdown_epoch -> Nullable<BigInt>,
        expires_at_unix_ms -> Nullable<BigInt>,
    }
}

diesel::table! {
    device_session_targets (device_id) {
        device_id -> Text,
        foreground_target -> Text,
        terminate_epoch -> Nullable<BigInt>,
    }
}

diesel::table! {
    devices (device_id) {
        device_id -> Text,
        machine_hardware_id -> Text,
        evidence_quality -> Text,
        state -> Text,
        created_at_unix_ms -> BigInt,
        client_ip -> Nullable<Text>,
        server_observed_ip -> Nullable<Text>,
        ip_observed_at_unix_ms -> Nullable<BigInt>,
    }
}

diesel::table! {
    gateway_credentials (device_id) {
        device_id -> Text,
        credential_id -> Text,
        gateway_csr_der -> Nullable<Binary>,
        gateway_leaf_der -> Nullable<Binary>,
    }
}

diesel::table! {
    operator_accounts (operator_id) {
        operator_id -> Text,
        username -> Text,
        role -> Text,
        password_hash -> Text,
        credential_revision -> BigInt,
    }
}

diesel::table! {
    operator_invitations (invitation_id) {
        invitation_id -> Text,
        role -> Text,
        issuer_operator_id -> Text,
        token_hash -> Binary,
        created_at_unix_ms -> BigInt,
        expires_at_unix_ms -> BigInt,
    }
}

diesel::table! {
    operator_password_resets (operator_id) {
        operator_id -> Text,
        reset_id -> Text,
        issuer_operator_id -> Text,
        token_hash -> Binary,
        created_at_unix_ms -> BigInt,
        expires_at_unix_ms -> BigInt,
    }
}

diesel::table! {
    operator_sessions (session_credential_hash) {
        session_credential_hash -> Binary,
        operator_id -> Text,
        expires_at_unix_ms -> BigInt,
    }
}

diesel::table! {
    organizations (organization_id) {
        organization_id -> BigInt,
        name_key -> Text,
        name_zh -> Text,
        name_en -> Text,
        country -> Text,
    }
}

diesel::table! {
    pending_import_candidate (singleton) {
        singleton -> Integer,
        candidate_id -> Text,
        expires_at_unix_ms -> BigInt,
        preview_token_hash -> Binary,
        fingerprint_version -> Integer,
        candidate_fingerprint_sha256 -> Binary,
        baseline_fingerprint_sha256 -> Binary,
        redacted_preview_json -> Text,
    }
}

diesel::table! {
    photo_import_jobs (import_id) {
        import_id -> Text,
        state -> Text,
        uploaded_bytes -> BigInt,
        verified_images -> BigInt,
        manifest_id -> Nullable<Text>,
        manifest_sha256 -> Nullable<Text>,
        manifest_json -> Nullable<Text>,
        failure_code -> Nullable<Text>,
        created_at_unix_ms -> BigInt,
        updated_at_unix_ms -> BigInt,
    }
}

diesel::table! {
    photo_initializations (initialization_id) {
        initialization_id -> Text,
        source_id -> Text,
        manifest_json -> Text,
        manifest_sha256 -> Text,
        completion_request_id -> Nullable<Text>,
        completed_at_unix_ms -> Nullable<BigInt>,
    }
}

diesel::table! {
    photo_server_metadata (singleton) {
        singleton -> Integer,
        dataset_id -> Text,
    }
}

diesel::table! {
    photo_sources (source_id) {
        source_id -> Text,
        name -> Text,
        state -> Text,
        enrollment_id -> Nullable<Text>,
        public_key -> Nullable<Text>,
        confirmed -> Integer,
        pairing_code_hash -> Nullable<Binary>,
        pairing_expires_at_unix_ms -> Nullable<BigInt>,
        token_hash -> Nullable<Binary>,
        token_expires_at_unix_ms -> Nullable<BigInt>,
        created_at_unix_ms -> BigInt,
    }
}

diesel::table! {
    photo_submissions (source_id, submission_id) {
        source_id -> Text,
        submission_id -> Text,
        result_id -> Text,
        import_id -> Text,
        account_id -> Text,
        account -> Text,
        assigned_account_id -> Nullable<Text>,
        image_sha256 -> Text,
        image_format -> Text,
        image_bytes -> BigInt,
        state -> Text,
        revision -> BigInt,
    }
}

diesel::table! {
    print_attempts (attempt_id) {
        attempt_id -> Text,
        ready_sequence -> BigInt,
        printer_id -> Text,
        client_id -> Text,
        attempt_number -> Integer,
        queue_name -> Text,
        claimed_at_unix_ms -> BigInt,
        prepare_expires_at_unix_ms -> BigInt,
        lease_expires_at_unix_ms -> BigInt,
        last_contact_at_unix_ms -> BigInt,
        last_observed_at_unix_ms -> Nullable<BigInt>,
        job_id -> Nullable<BigInt>,
        finished_at_unix_ms -> Nullable<BigInt>,
        outcome -> Nullable<Text>,
        requeue_count -> Integer,
    }
}

diesel::table! {
    print_claims (client_id, request_id) {
        client_id -> Text,
        request_id -> Text,
        queue_name -> Text,
        attempt_id -> Nullable<Text>,
    }
}

diesel::table! {
    print_documents (ready_sequence) {
        ready_sequence -> BigInt,
        source_id -> Text,
        request_id -> Text,
        sha256 -> Text,
        bytes -> BigInt,
        pages -> BigInt,
        ahead_tasks -> BigInt,
        ahead_pages -> BigInt,
        in_progress_tasks -> BigInt,
    }
}

diesel::table! {
    print_jobs (ready_sequence) {
        ready_sequence -> BigInt,
        state -> Text,
        attempts_used -> Integer,
        available_at_unix_ms -> BigInt,
        queue_order -> BigInt,
        last_outcome -> Nullable<Text>,
        requeue_count -> Integer,
    }
}

diesel::table! {
    print_printers (printer_id) {
        printer_id -> Text,
        name -> Text,
        pairing_code_hash -> Nullable<Binary>,
        pairing_expires_at_unix_ms -> Nullable<BigInt>,
        client_id -> Nullable<Text>,
        client_token_hash -> Nullable<Binary>,
        client_confirmed -> Integer,
    }
}

diesel::table! {
    print_requests (source_id, request_id) {
        source_id -> Text,
        request_id -> Text,
        account_id -> Text,
        account -> Text,
        team_name -> Text,
        seat_label -> Nullable<Text>,
        original_filename -> Text,
        source_sha256 -> Text,
        generation_failure -> Nullable<Text>,
    }
}

diesel::table! {
    print_sources (source_id) {
        source_id -> Text,
        name -> Text,
        token_hash -> Binary,
        revoked -> Integer,
    }
}

diesel::table! {
    runtime_config (singleton) {
        singleton -> Integer,
        domjudge_origin -> Text,
    }
}

diesel::table! {
    seats (seat_id) {
        seat_id -> Text,
        seat_code -> Text,
    }
}

diesel::table! {
    server_vault_records (account_id) {
        account_id -> Text,
        nonce -> Binary,
        ciphertext -> Binary,
    }
}

diesel::table! {
    site_identity (singleton) {
        singleton -> Integer,
        fleet_namespace_uuid -> Text,
    }
}

diesel::table! {
    target_submission_receipts (operation_id) {
        operation_id -> Text,
        operator_id -> Text,
        request_json -> Text,
        results_json -> Text,
    }
}

diesel::table! {
    teams (account_id) {
        account_id -> Text,
        organization_id -> BigInt,
        name_zh -> Text,
        name_en -> Text,
        category -> Text,
    }
}

diesel::table! {
    workstation_batches (operation_id) {
        operation_id -> Text,
        operator_id -> Text,
        submitted_at_unix_ms -> BigInt,
        action -> Text,
        expires_at_unix_ms -> Nullable<BigInt>,
        versions_json -> Text,
    }
}

diesel::table! {
    workstation_environment (singleton) {
        singleton -> Integer,
        source_device_id -> Text,
        saved_at_unix_ms -> BigInt,
        client_version -> Text,
        template_version -> Text,
    }
}

diesel::table! {
    workstation_foregrounds (device_id) {
        device_id -> Text,
        revision -> BigInt,
    }
}

diesel::table! {
    workstation_incident_updates (revision) {
        revision -> BigInt,
        incident_id -> Text,
        status -> Text,
        message -> Text,
        created_at_unix_ms -> BigInt,
    }
}

diesel::table! {
    workstation_incidents (incident_id) {
        incident_id -> Text,
        title -> Text,
    }
}

diesel::table! {
    workstation_layout (singleton) {
        singleton -> Integer,
        layout_json -> Text,
    }
}

diesel::table! {
    workstation_replacements (previous_binding_id) {
        previous_binding_id -> Text,
        original_device_id -> Text,
        replacement_device_id -> Text,
        replacement_binding_id -> Text,
        replaced_at_unix_ms -> Nullable<BigInt>,
    }
}

diesel::table! {
    workstation_spares (device_id) {
        device_id -> Text,
        baseline_reset_epoch -> BigInt,
    }
}

diesel::table! {
    workstation_waiting (singleton) {
        singleton -> Integer,
        revision -> BigInt,
        contest_name -> Text,
        announcement_zh -> Text,
        announcement_en -> Text,
        photo_rotation_enabled -> Integer,
        announcement_epoch_ms -> BigInt,
    }
}

diesel::joinable!(account_mappings -> accounts (account_id));
diesel::joinable!(account_mappings -> seats (seat_id));
diesel::joinable!(binding_negotiations -> devices (device_id));
diesel::joinable!(device_bindings -> devices (device_id));
diesel::joinable!(device_bindings -> seats (seat_id));
diesel::joinable!(device_control_keys -> devices (device_id));
diesel::joinable!(device_home_targets -> devices (device_id));
diesel::joinable!(device_power_targets -> devices (device_id));
diesel::joinable!(device_session_targets -> devices (device_id));
diesel::joinable!(gateway_credentials -> devices (device_id));
diesel::joinable!(operator_invitations -> operator_accounts (issuer_operator_id));
diesel::joinable!(operator_sessions -> operator_accounts (operator_id));
diesel::joinable!(photo_initializations -> photo_sources (source_id));
diesel::joinable!(photo_submissions -> photo_import_jobs (import_id));
diesel::joinable!(photo_submissions -> photo_sources (source_id));
diesel::joinable!(print_attempts -> print_jobs (ready_sequence));
diesel::joinable!(print_attempts -> print_printers (printer_id));
diesel::joinable!(print_claims -> print_attempts (attempt_id));
diesel::joinable!(print_jobs -> print_documents (ready_sequence));
diesel::joinable!(print_requests -> print_sources (source_id));
diesel::joinable!(server_vault_records -> accounts (account_id));
diesel::joinable!(teams -> accounts (account_id));
diesel::joinable!(teams -> organizations (organization_id));
diesel::joinable!(workstation_batches -> target_submission_receipts (operation_id));
diesel::joinable!(workstation_foregrounds -> devices (device_id));
diesel::joinable!(workstation_incident_updates -> workstation_incidents (incident_id));
diesel::joinable!(workstation_spares -> devices (device_id));

diesel::allow_tables_to_appear_in_same_query!(
    account_mappings,
    accounts,
    binding_negotiations,
    device_bindings,
    device_control_keys,
    device_home_targets,
    device_power_targets,
    device_session_targets,
    devices,
    gateway_credentials,
    operator_accounts,
    operator_invitations,
    operator_password_resets,
    operator_sessions,
    organizations,
    pending_import_candidate,
    photo_import_jobs,
    photo_initializations,
    photo_server_metadata,
    photo_sources,
    photo_submissions,
    print_attempts,
    print_claims,
    print_documents,
    print_jobs,
    print_printers,
    print_requests,
    print_sources,
    runtime_config,
    seats,
    server_vault_records,
    site_identity,
    target_submission_receipts,
    teams,
    workstation_batches,
    workstation_environment,
    workstation_foregrounds,
    workstation_incident_updates,
    workstation_incidents,
    workstation_layout,
    workstation_replacements,
    workstation_spares,
    workstation_waiting,
);
