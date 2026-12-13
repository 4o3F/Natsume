// Development-only probe harness; never packaged. All screens remain visible
// when closing is requested. Exit the probe with Ctrl-C.
// `ui_probe waiting` displays the black waiting placeholder.
// Photo rotation modes (all bound Waiting pages with the rotation switch on, except rot_off):
// rot_photo_landscape, rot_photo_portrait, rot_logo (no photo, real logo), rot_none (neither),
// rot_long (long bilingual names and a long announcement), rot_max (very long names, 248 band),
// rot_logo_long (long school names on the logo fallback page), rot_offline, rot_off.
// Test images are generated into a temporary directory at start-up.
// NATSUME_UI_PROBE_OFFSET_MS=<n> shifts the shared clock by n ms (the Daemon's clock offset); a
// capture script picks n so the clock reads a chosen phase at the planned capture instant
// (5000 identity, 14700 mid-transition, 20000 second page). The clock keeps running.
// The probe logs the real clock phase once per second.
// Incident scenarios (bound Waiting pages): inc_none (no announcement), inc_bilingual
// (announcement, no incidents), inc_multi (three incidents, paged), inc_resolved (recovery
// notice), inc_offline (incidents hidden), inc_rotation (incidents beside photo rotation).
// inc_wide and inc_english show one incident read from the {title, status, message} JSON file
// named by NATSUME_UI_PROBE_INCIDENT_JSON, under the event name "ICPC Practice Contest".
// inc_list reads a JSON array of such incidents from the same file.
// NATSUME_UI_PROBE_PAGE=<n> starts the announcement paging on page n (about 8 s long).
#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    probe::run()
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    tracing_subscriber::fmt().with_target(false).init();
    tracing::error!("the Session Agent UI probe requires Linux");
    std::process::ExitCode::FAILURE
}

#[cfg(target_os = "linux")]
mod probe {
    use std::{env, ffi::OsString, io::Read as _, path::PathBuf, process::ExitCode};

    use natsume_workstation_agent::ui;
    use natsume_workstation_ipc::{GraphicalSession, SessionScreenKind, SessionUiSnapshot};

    fn parse_screen_kind(value: &str) -> Option<SessionScreenKind> {
        match value {
            "waiting"
            | "waiting_team"
            | "waiting_offline"
            | "waiting_long"
            | "waiting_announcement"
            | "waiting_announcement_zh"
            | "waiting_announcement_en"
            | "waiting_announcement_name"
            | "waiting_announcement_empty"
            | "diagnostic"
            | "rot_photo_landscape"
            | "rot_photo_portrait"
            | "rot_logo"
            | "rot_none"
            | "rot_long"
            | "rot_max"
            | "rot_logo_long"
            | "rot_offline"
            | "rot_off"
            | "inc_none"
            | "inc_bilingual"
            | "inc_multi"
            | "inc_resolved"
            | "inc_offline"
            | "inc_rotation"
            | "inc_wide"
            | "inc_english"
            | "inc_list" => Some(SessionScreenKind::Waiting),
            "binding_prompt" | "binding_error" | "binding_roundtrip" => {
                Some(SessionScreenKind::BindingPrompt)
            }
            "binding_pending" => Some(SessionScreenKind::BindingPending),
            _ => None,
        }
    }

    /// Repeats `seed` up to `limit` characters in total, ending with `marker`, so the
    /// last visible characters of a screenshot prove the text was not cut.
    fn filled(seed: &str, limit: usize, marker: &str) -> String {
        let keep = limit - marker.chars().count();
        let mut text: String = seed.chars().cycle().take(keep).collect();
        text.push_str(marker);
        text
    }

    #[allow(clippy::too_many_lines, reason = "development probe fixtures")]
    fn snapshot(screen: SessionScreenKind, mode: &str) -> SessionUiSnapshot {
        let binding_prompt = screen == SessionScreenKind::BindingPrompt;
        let mut snapshot = SessionUiSnapshot {
            agent_lease_id: if mode == "diagnostic" {
                String::new()
            } else {
                "ui-probe-lease".into()
            },
            session: GraphicalSession {
                logind_session_id: "ui-probe-session".to_owned(),
                boot_id: "550e8400-e29b-41d4-a716-446655440000".to_owned(),
            },
            ui_revision: 1,
            screen,
            team: None,
            announcement: None,
            rotation: natsume_workstation_ipc::WaitingRotation::default(),
            logo_path: None,
            offline: false,
            binding_error_code: None,
            negotiation_id: binding_prompt.then(|| "probe-negotiation".to_owned()),
            submission_epoch: binding_prompt.then_some(1),
        };
        if mode == "binding_error" {
            snapshot.binding_error_code = Some("SEAT_OCCUPIED".into());
        }
        if mode.starts_with("rot_") {
            rotation_snapshot(&mut snapshot, mode);
        }
        if mode.starts_with("inc_") {
            incident_snapshot(&mut snapshot, mode);
        }
        if matches!(
            mode,
            "waiting_team"
                | "waiting_offline"
                | "waiting_long"
                | "waiting_announcement"
                | "waiting_announcement_zh"
                | "waiting_announcement_en"
                | "waiting_announcement_name"
                | "waiting_announcement_empty"
        ) {
            let long = mode == "waiting_long";
            snapshot.team = Some(natsume_workstation_ipc::WaitingTeam {
                binding_id: "01900000-0000-7000-8000-000000000001".into(),
                account_id: "01900000-0000-7000-8000-000000000002".into(),
                seat_code: "A-108".into(),
                organization_id: "INST-001".into(),
                team_name_zh: if long {
                    "一个需要换行且必须完整展示名称的程序设计竞赛队伍".repeat(4)
                } else {
                    "星河漫游".into()
                },
                team_name_en: if long {
                    "An Exceptionally Long Team Name That Must Remain Fully Readable ".repeat(4)
                } else {
                    "Voyagers of the Stars".into()
                },
                school_name_zh: "三峡大学".into(),
                school_name_en: "China Three Gorges University".into(),
            });
            snapshot.logo_path = env::var("NATSUME_UI_PROBE_LOGO").ok();
            snapshot.offline = mode == "waiting_offline";
        }
        match mode {
            "waiting_announcement"
            | "waiting_announcement_zh"
            | "waiting_announcement_en"
            | "waiting_announcement_name" => {
                let zh = mode != "waiting_announcement_en" && mode != "waiting_announcement_name";
                let en = mode != "waiting_announcement_zh" && mode != "waiting_announcement_name";
                snapshot.announcement = Some(natsume_workstation_ipc::WaitingAnnouncement {
                    incidents: Vec::new(),
                    contest_name: filled(
                        "第十七届三峡大学程序设计竞赛暨湖北省大学生程序设计竞赛选拔赛 The 17th Programming Contest ",
                        128,
                        "#NAME-END",
                    ),
                    announcement_zh: if zh {
                        filled(
                            "请各位选手保持安静，不要擅自离开座位。比赛开始前十分钟将开放题目下载与环境检查，如遇设备故障请举手示意现场工作人员。",
                            500,
                            "【END-ZH】",
                        )
                    } else {
                        String::new()
                    },
                    announcement_en: if en {
                        filled(
                            "Please remain seated and keep quiet. Problem download and environment checks open ten minutes before the start; raise your hand if your machine fails. ",
                            500,
                            "[END-EN]",
                        )
                    } else {
                        String::new()
                    },
                });
            }
            "waiting_announcement_empty" => {
                snapshot.announcement = Some(natsume_workstation_ipc::WaitingAnnouncement {
                    incidents: Vec::new(),
                    contest_name: "三峡大学程序设计竞赛".into(),
                    announcement_zh: String::new(),
                    announcement_en: String::new(),
                });
            }
            _ => {}
        }
        snapshot
    }

    fn clock_ms() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
            .unwrap_or_default()
    }

    fn picture(width: u32, height: u32, base: [u8; 3]) -> image::RgbaImage {
        // Gradient with face-like discs near the edges, to expose any crop or distortion.
        let radius = width.min(height) / 20;
        let discs = [
            (width / 25, height / 2),
            (width - width / 25, height / 2),
            (width / 2, height / 16),
            (width / 2, height / 2),
        ];
        image::RgbaImage::from_fn(width, height, |x, y| {
            let shade = |channel: u8, along: u32, total: u32| {
                let factor = 128 + 127 * u64::from(along) / u64::from(total);
                u8::try_from(u64::from(channel) * factor / 255).unwrap_or(u8::MAX)
            };
            let mut pixel = [shade(base[0], x, width), shade(base[1], y, height), base[2]];
            for (cx, cy) in discs {
                let (dx, dy) = (u64::from(x.abs_diff(cx)), u64::from(y.abs_diff(cy)));
                if dx * dx + dy * dy < u64::from(radius) * u64::from(radius) {
                    pixel = [250, 220, 190];
                }
            }
            if x < 4 || y < 4 || x + 4 >= width || y + 4 >= height {
                pixel = [255, 0, 0];
            }
            image::Rgba([pixel[0], pixel[1], pixel[2], 255])
        })
    }

    fn crest(size: u32) -> image::RgbaImage {
        image::RgbaImage::from_fn(size, size, |x, y| {
            let c = f64::from(size) / 2.0;
            let d = ((f64::from(x) - c).powi(2) + (f64::from(y) - c).powi(2)).sqrt();
            if d < c * 0.95 && d > c * 0.75 {
                image::Rgba([200, 160, 40, 255])
            } else if d <= c * 0.75 {
                image::Rgba([30, 80, 160, 255])
            } else {
                image::Rgba([0, 0, 0, 0])
            }
        })
    }

    /// Test images live for the whole process; the directory is removed by the OS temp policy.
    fn assets() -> &'static std::path::Path {
        static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        DIR.get_or_init(|| {
            let dir = env::temp_dir().join(format!("natsume-ui-probe-{}", std::process::id()));
            let _created = std::fs::create_dir_all(&dir);
            let _landscape = picture(1600, 900, [90, 120, 200]).save(dir.join("landscape.png"));
            let _portrait = picture(900, 1400, [200, 120, 90]).save(dir.join("portrait.png"));
            let _crest = crest(512).save(dir.join("crest.png"));
            dir
        })
    }

    fn rotation_snapshot(snapshot: &mut SessionUiSnapshot, mode: &str) {
        let long = matches!(mode, "rot_long" | "rot_max" | "rot_logo_long");
        let maximum = mode == "rot_max";
        snapshot.team = Some(natsume_workstation_ipc::WaitingTeam {
            binding_id: "01900000-0000-7000-8000-000000000001".into(),
            account_id: "01900000-0000-7000-8000-000000000002".into(),
            seat_code: "A-108".into(),
            organization_id: "INST-001".into(),
            team_name_zh: if maximum {
                format!(
                    "{}【队END】",
                    "一个需要换行且必须完整展示名称的程序设计竞赛队伍".repeat(2)
                )
            } else if long {
                format!(
                    "{}【队END】",
                    "一个需要换行且必须完整展示名称的程序设计竞赛队伍"
                )
            } else {
                "星河漫游".into()
            },
            team_name_en: if maximum {
                format!(
                    "{}[TEAM-END]",
                    "An Exceptionally Long Team Name That Must Remain Fully Readable ".repeat(2)
                )
            } else if long {
                format!(
                    "{}[TEAM-END]",
                    "An Exceptionally Long Team Name That Must Remain Fully Readable "
                )
            } else {
                "Voyagers of the Stars".into()
            },
            school_name_zh: if maximum {
                format!(
                    "{}【校END】",
                    "湖北省武汉市某某大学计算机科学与技术学院暨软件学院联合队暨某某研究院联合培养基地"
                )
            } else if long {
                "湖北省武汉市某某大学计算机科学与技术学院暨软件学院联合队【校END】".into()
            } else {
                "三峡大学".into()
            },
            school_name_en: if maximum {
                format!(
                    "{}[SCHOOL-END]",
                    "School of Computer Science and Technology and Software Engineering, Example University, Joint Training Base of Example Research Institute "
                )
            } else if long {
                "School of Computer Science and Technology and Software Engineering, Example University [SCHOOL-END]".into()
            } else {
                "China Three Gorges University".into()
            },
        });
        snapshot.offline = mode == "rot_offline";
        snapshot.logo_path = (mode != "rot_none" && mode != "rot_photo_portrait")
            .then(|| assets().join("crest.png").to_string_lossy().into_owned());
        let photo = match mode {
            "rot_photo_landscape" | "rot_offline" | "rot_long" | "rot_max" | "rot_off" => {
                Some("landscape.png")
            }
            "rot_photo_portrait" => Some("portrait.png"),
            _ => None,
        };
        let offset = env::var("NATSUME_UI_PROBE_OFFSET_MS")
            .ok()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or_default();
        snapshot.rotation = natsume_workstation_ipc::WaitingRotation {
            enabled: mode != "rot_off",
            photo_path: photo.map(|name| assets().join(name).to_string_lossy().into_owned()),
            clock_offset_ms: offset,
            announcement_epoch_ms: clock_ms() + offset,
        };
        if long {
            snapshot.announcement = Some(natsume_workstation_ipc::WaitingAnnouncement {
                incidents: Vec::new(),
                contest_name: "第十七届三峡大学程序设计竞赛 The 17th Programming Contest".into(),
                announcement_zh: filled(
                    "请各位选手保持安静，不要擅自离开座位。",
                    260,
                    "【END-ZH】",
                ),
                announcement_en: filled("Please remain seated and keep quiet. ", 260, "[END-EN]"),
            });
        }
    }

    fn incident(
        incident_id: &str,
        title: &str,
        updates: &[(&str, &str)],
    ) -> natsume_workstation_ipc::StatusIncident {
        natsume_workstation_ipc::StatusIncident {
            incident_id: incident_id.into(),
            title: title.into(),
            updates: updates
                .iter()
                .zip(1..)
                .map(
                    |((status, message), revision)| natsume_workstation_ipc::StatusUpdate {
                        revision,
                        status: (*status).into(),
                        message: (*message).into(),
                        created_at_unix_ms: 1_700_000_000_000 + revision * 60_000,
                    },
                )
                .collect(),
        }
    }

    /// Incidents read from the JSON array named by `NATSUME_UI_PROBE_INCIDENT_JSON`.
    fn listed_incidents() -> Option<Vec<natsume_workstation_ipc::StatusIncident>> {
        let Some(file) = env::var_os("NATSUME_UI_PROBE_INCIDENT_JSON") else {
            tracing::error!("inc_list needs NATSUME_UI_PROBE_INCIDENT_JSON");
            return None;
        };
        let samples = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<serde_json::Value>>(&bytes).ok())
            .unwrap_or_default();
        Some(
            samples
                .iter()
                .zip(1..)
                .map(|(sample, number)| {
                    let field = |name: &str| {
                        sample
                            .get(name)
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default()
                    };
                    incident(
                        &number.to_string(),
                        field("title"),
                        &[(field("status"), field("message"))],
                    )
                })
                .collect(),
        )
    }

    fn incident_snapshot(snapshot: &mut SessionUiSnapshot, mode: &str) {
        let base = if mode == "inc_rotation" {
            "rot_photo_landscape"
        } else {
            "rot_off"
        };
        rotation_snapshot(snapshot, base);
        snapshot.offline = mode == "inc_offline";
        if mode == "inc_none" {
            return;
        }
        let page = env::var("NATSUME_UI_PROBE_PAGE")
            .ok()
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or_default();
        snapshot.rotation.announcement_epoch_ms -= page * 9_000 + 500;
        let mut announcement = natsume_workstation_ipc::WaitingAnnouncement {
            contest_name: "第十七届三峡大学程序设计竞赛 The 17th Programming Contest".into(),
            announcement_zh: "请各位选手保持安静，不要擅自离开座位。".into(),
            announcement_en: "Please remain seated and keep quiet.".into(),
            incidents: Vec::new(),
        };
        announcement.incidents = match mode {
            "inc_wide" | "inc_english" => {
                let Some(file) = env::var_os("NATSUME_UI_PROBE_INCIDENT_JSON") else {
                    tracing::error!("inc_wide and inc_english need NATSUME_UI_PROBE_INCIDENT_JSON");
                    return;
                };
                let sample = std::fs::read(&file)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
                let field = |name: &str| {
                    sample
                        .as_ref()
                        .and_then(|value| value.get(name))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                announcement.contest_name = "ICPC Practice Contest".into();
                vec![incident(
                    "a",
                    &field("title"),
                    &[(&field("status"), &field("message"))],
                )]
            }
            "inc_list" => {
                announcement.contest_name = "ICPC Practice Contest".into();
                match listed_incidents() {
                    Some(incidents) => incidents,
                    None => return,
                }
            }
            "inc_multi" | "inc_offline" | "inc_rotation" => vec![
                incident(
                    "a",
                    "Judging queue is delayed",
                    &[(
                        "identified",
                        "The judging queue is delayed. Submissions are accepted and will be judged in order; there is no need to resubmit. [END-A]",
                    )],
                ),
                incident(
                    "b",
                    "Network slowdown in Hall B",
                    &[(
                        "investigating",
                        &filled("We are checking the Hall B switch. ", 512, "[END-B]"),
                    )],
                ),
                incident(
                    "c",
                    "Printing is temporarily unavailable",
                    &[("monitoring", "Printing has been restored. [END-C]")],
                ),
            ],
            "inc_resolved" => vec![incident(
                "a",
                "Judging queue is delayed",
                &[
                    (
                        "resolved",
                        "The judging queue has recovered. Thank you for your patience.",
                    ),
                    ("identified", "A worker was restarted."),
                ],
            )],
            _ => Vec::new(),
        };
        snapshot.announcement = Some(announcement);
    }

    fn argument() -> Result<(SessionScreenKind, String, Option<PathBuf>), &'static str> {
        let mut arguments = env::args_os().skip(1);
        let Some(value) = arguments.next() else {
            return Err("usage: ui_probe <screen_kind> [diagnostic-report.json]");
        };
        let value = OsString::into_string(value).map_err(|_| "screen kind must be valid UTF-8")?;
        let report = arguments.next().map(PathBuf::from);
        if arguments.next().is_some() || (report.is_some() && value != "diagnostic") {
            return Err("only diagnostic accepts a report path");
        }
        parse_screen_kind(&value)
            .map(|screen| (screen, value, report))
            .ok_or("unknown screen kind")
    }

    fn evidence(
        path: Option<&std::path::Path>,
    ) -> Result<natsume_workstation_agent::diagnostics::DiagnosticEvidence, &'static str> {
        use natsume_workstation_agent::diagnostics::{
            DiagnosticEvidence, ReportReadError, qr_payload,
        };
        let latest = if let Some(path) = path {
            let mut bytes = Vec::new();
            std::fs::File::open(path)
                .map_err(|_| "report unavailable")?
                .take(
                    (natsume_workstation_ipc::diagnostics::MAX_DIAGNOSTIC_REPORT_BYTES + 1) as u64,
                )
                .read_to_end(&mut bytes)
                .map_err(|_| "report unavailable")?;
            if bytes.len() > natsume_workstation_ipc::diagnostics::MAX_DIAGNOSTIC_REPORT_BYTES {
                return Err("report too large");
            }
            let report = serde_json::from_slice(&bytes).map_err(|_| "invalid report")?;
            qr_payload(&report).map_err(|_| "unsafe report")?;
            Ok(report)
        } else {
            Err(ReportReadError::Missing)
        };
        Ok(DiagnosticEvidence {
            latest,
            last_failure: Err(ReportReadError::Missing),
        })
    }

    fn write_error(message: &str) {
        tracing::error!(message, "UI probe failed");
    }

    /// Logs the real clock phase once per second, for comparing instances.
    async fn rotation_clock() {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            let now = clock_ms();
            tracing::info!(
                wall_ms = now,
                phase_ms = now.rem_euclid(30_000),
                "Probe clock"
            );
        }
    }

    pub(super) fn run() -> ExitCode {
        // The probe observes the confirm round-trip through tracing lines
        // emitted by ui::apply's callbacks, so the subscriber must be installed.
        if tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .try_init()
            .is_err()
        {
            write_error("failed to initialize logging");
            return ExitCode::FAILURE;
        }
        let (screen, mode, report) = match argument() {
            Ok(screen) => screen,
            Err(error) => {
                write_error(error);
                return ExitCode::from(2);
            }
        };
        // Same ambient-runtime requirement as the product binary: the winit
        // backend's XDG portal client is tokio-flavored zbus.
        let runtime = match tokio::runtime::Runtime::new() {
            Ok(runtime) => runtime,
            Err(error) => {
                write_error(&format!("failed to start the tokio runtime: {error}"));
                return ExitCode::FAILURE;
            }
        };
        let _runtime_guard = runtime.enter();
        let (sender, mut submissions) = tokio::sync::mpsc::channel(1);
        if ui::set_binding_submission_sender(sender).is_err() {
            write_error("submission channel was already installed");
            return ExitCode::FAILURE;
        }
        let roundtrip = mode == "binding_roundtrip";
        runtime.spawn(async move {
            while let Some(submission) = submissions.recv().await {
                tracing::info!(
                    seat_code = submission.seat_code,
                    submission_epoch = submission.submission_epoch,
                    negotiation_id = submission.negotiation_id,
                    "Probe binding submission"
                );
                if roundtrip {
                    let mut pending =
                        snapshot(SessionScreenKind::BindingPending, "binding_pending");
                    pending.ui_revision = submission.submission_epoch.saturating_mul(2);
                    ui::queue(pending);
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    let mut rejected = snapshot(SessionScreenKind::BindingPrompt, "binding_error");
                    rejected.ui_revision = submission
                        .submission_epoch
                        .saturating_mul(2)
                        .saturating_add(1);
                    rejected.submission_epoch = Some(submission.submission_epoch.saturating_add(1));
                    ui::queue(rejected);
                }
            }
        });
        if mode == "diagnostic" {
            match evidence(report.as_deref()) {
                Ok(evidence) => ui::queue_diagnostics(evidence),
                Err(error) => {
                    write_error(error);
                    return ExitCode::FAILURE;
                }
            }
        }
        if let Err(error) = ui::apply(&snapshot(screen, &mode)).and_then(|()| ui::apply_pending()) {
            write_error(&format!("failed to apply snapshot: {error}"));
            return ExitCode::FAILURE;
        }
        if mode.starts_with("rot_") {
            runtime.spawn(rotation_clock());
        }
        let mut frames = ui::presentation_receiver();
        runtime.spawn(async move {
            while frames.changed().await.is_ok() {
                if let Some(frame) = frames.borrow_and_update().as_ref() {
                    tracing::info!(
                        revision = frame.ui_revision,
                        ready = frame.first_frame_presented,
                        width = frame.fullscreen_width,
                        height = frame.fullscreen_height,
                        "Probe frame"
                    );
                }
            }
        });
        if let Err(error) = slint::run_event_loop_until_quit() {
            write_error(&format!("event loop failed: {error}"));
            return ExitCode::FAILURE;
        }
        ExitCode::SUCCESS
    }
}
