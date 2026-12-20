//! Keep the checked-in workflows aligned with the build and package definitions.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::{Value, json};
use snafu::{OptionExt as _, Snafu};
use xtask::targets::{PACKAGE_TARGETS, Platform};

const CI: &str = include_str!("../../.github/workflows/ci.yml");
const RELEASE: &str = include_str!("../../.github/workflows/release.yml");
const ACTION: &str = include_str!("../../.github/actions/prepare-build/action.yml");
const PREPARE: &str = "./.github/actions/prepare-build";
const RUST: &str = "actions-rust-lang/setup-rust-toolchain";
const DENO: &str = "denoland/setup-deno";
const LINUX: &str = "runner.os == 'Linux'";

#[derive(Debug, Snafu)]
enum TestError {
    #[snafu(context(false))]
    Yaml {
        source: serde_saphyr::DeserializeError,
    },
    #[snafu(context(false))]
    Json { source: serde_json::Error },
    #[snafu(context(false))]
    Version { source: std::num::ParseIntError },
    #[snafu(display("Expected {field} in repository configuration"))]
    Missing { field: &'static str },
}

#[derive(Deserialize)]
struct Workflow {
    jobs: BTreeMap<String, Job>,
}

#[derive(Deserialize)]
struct Action {
    inputs: Value,
    runs: Job,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Job {
    name: String,
    runs_on: String,
    needs: Value,
    strategy: Value,
    #[serde(rename = "if")]
    condition: Option<String>,
    continue_on_error: bool,
    steps: Vec<Step>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Step {
    uses: String,
    run: String,
    #[serde(rename = "if")]
    condition: Option<String>,
    with: Value,
}

impl Job {
    fn index(&self, command: &'static str) -> Result<usize, TestError> {
        let mut matches = self.steps.iter().enumerate().filter(|(_, step)| {
            step.run == command || step.uses.split('@').next() == Some(command)
        });
        let (index, _) = matches.next().context(MissingSnafu { field: command })?;
        assert!(matches.next().is_none(), "duplicate step: {command}");
        Ok(index)
    }

    fn step(&self, command: &'static str) -> Result<&Step, TestError> {
        Ok(&self.steps[self.index(command)?])
    }
}

#[test]
fn shared_checks_cover_both_platforms_and_only_linux_runs_benchmarks() -> Result<(), TestError> {
    const NEXTEST: &str = "cargo install cargo-nextest --version 0.9.150 --locked";
    const DENY: &str = "cargo install cargo-deny --version 0.20.2 --locked";

    let ci: Workflow = serde_saphyr::from_str(CI)?;
    let checks = &ci.jobs["checks"];
    assert_eq!(checks.name, "Shared checks (${{ matrix.os }})");
    assert_eq!(checks.runs_on, "${{ matrix.os }}");
    assert_eq!(
        checks.strategy["matrix"]["os"],
        json!(["ubuntu-24.04", "windows-2022"])
    );
    let prepare = checks.index(PREPARE)?;
    assert!(checks.steps[prepare].condition.is_none());
    let inputs = &checks.steps[prepare].with;
    assert_eq!(inputs["module"], "rust");
    assert_eq!(inputs["runner"], "${{ matrix.os }}");
    assert!(inputs["rust"].is_null());
    for command in [
        "cargo fmt --all --check",
        "cargo xtask check rust",
        "cargo xtask test rust",
    ] {
        let index = checks.index(command)?;
        assert!(
            prepare < index && checks.steps[index].condition.is_none(),
            "{command}"
        );
    }
    for command in [DENO, NEXTEST, DENY, "cargo deny check"] {
        assert_eq!(
            checks.step(command)?.condition.as_deref(),
            Some(LINUX),
            "{command}"
        );
    }
    assert!(checks.index(NEXTEST)? < checks.index("cargo xtask test rust")?);
    assert!(checks.index(DENY)? < checks.index("cargo deny check")?);
    let deno = checks.index(DENO)?;
    assert_eq!(checks.steps[deno].with["cache"], false);
    assert_eq!(
        checks.steps[deno].with["deno-version-file"],
        ".deno-version"
    );
    let bench: Vec<_> = checks
        .steps
        .iter()
        .enumerate()
        .filter(|(_, step)| step.run.starts_with("deno "))
        .collect();
    assert_eq!(bench.len(), 1);
    let (index, step) = bench[0];
    assert!(deno < index);
    assert_eq!(step.condition.as_deref(), Some(LINUX));
    assert!(
        step.run
            .starts_with("deno fmt --check && deno lint && deno test --frozen ")
    );
    assert!(step.run.ends_with(" bench/"));
    Ok(())
}

#[test]
fn native_delivery_waits_for_all_checks_and_covers_each_package_once() -> Result<(), TestError> {
    let ci: Workflow = serde_saphyr::from_str(CI)?;
    assert_eq!(ci.jobs.len(), 3);
    assert_eq!(ci.jobs["web"].name, "Web checks");
    for (name, job) in &ci.jobs {
        assert!(job.condition.is_none() && !job.continue_on_error, "{name}");
    }
    let modules = &ci.jobs["modules"];
    assert_eq!(modules.name, "Module (${{ matrix.module }})");
    assert_eq!(modules.runs_on, "${{ matrix.os }}");
    assert_eq!(modules.needs, json!(["checks", "web"]));
    assert_eq!(modules.strategy["fail-fast"], true);
    let entries = modules.strategy["matrix"]["include"]
        .as_array()
        .context(MissingSnafu {
            field: "matrix.include",
        })?;
    assert_eq!(entries.len(), PACKAGE_TARGETS.len());
    for package in PACKAGE_TARGETS {
        let runner = match package.platform {
            Platform::Linux => "ubuntu-24.04",
            Platform::Windows => "windows-2022",
        };
        let name = package.target.as_str();
        assert!(
            entries
                .iter()
                .any(|entry| entry["module"] == name && entry["os"] == runner),
            "{name}"
        );
    }
    let prepare = modules.index(PREPARE)?;
    assert!(modules.steps[prepare].condition.is_none());
    let inputs = &modules.steps[prepare].with;
    assert_eq!(inputs["module"], "${{ matrix.module }}");
    assert_eq!(inputs["runner"], "${{ matrix.os }}");
    assert!(inputs["rust"].is_null());
    for step in &modules.steps {
        for command in [
            "cargo xtask check",
            "cargo xtask test",
            "cargo clippy",
            "cargo test",
        ] {
            assert!(
                !step.run.starts_with(command),
                "repeated check: {}",
                step.run
            );
        }
    }
    for command in ["cargo xtask api --check", "cargo xtask schema"] {
        assert_eq!(
            modules.step(command)?.condition.as_deref(),
            Some("matrix.module == 'server'")
        );
    }
    let build = modules.index("cargo xtask build ${{ matrix.module }}")?;
    assert!(prepare < build);
    for command in [
        "cargo xtask package ${{ matrix.module }} --ci --output dist/packages/ci",
        "cargo xtask package ${{ matrix.module }} --output dist/packages/ci",
    ] {
        assert!(build < modules.index(command)?);
    }
    Ok(())
}

#[test]
fn rust_setup_precedes_native_dependencies_and_preparation() -> Result<(), TestError> {
    let action: Action = serde_saphyr::from_str(ACTION)?;
    let setup = &action.runs;
    let rust = setup.index(RUST)?;
    let native = setup.index("cargo xtask native-deps ${{ inputs.ubuntu-packages }}")?;
    let prepare = setup.index("cargo xtask prepare ${{ inputs.module }}")?;
    assert!(rust < native && native < prepare);
    assert!(setup.steps[rust].condition.is_none());
    assert_eq!(
        setup.steps[native].condition.as_deref(),
        Some("runner.os == 'Linux' && inputs.ubuntu-packages != ''")
    );
    assert_eq!(
        setup.steps[prepare].condition.as_deref(),
        Some("inputs.module != ''")
    );
    assert_eq!(action.inputs["module"]["default"], "");
    assert_eq!(action.inputs["rust"]["default"], "true");
    let cache = &setup.steps[rust].with;
    assert_eq!(cache["cache"], "${{ inputs.rust }}");
    assert_eq!(
        cache["cache-shared-key"],
        "${{ runner.os }}-${{ inputs.module }}"
    );
    assert_eq!(cache["cache-workspaces"], ". -> target/cargo");
    assert_eq!(
        cache["cache-key"],
        "${{ inputs.runner }}-${{ hashFiles('packaging/manifest.json') }}"
    );
    assert_eq!(cache["cache-on-failure"], false);
    assert_eq!(
        cache["cache-save-if"],
        "${{ github.event_name == 'push' && github.ref == 'refs/heads/v2' }}"
    );
    for (tool, key) in [
        ("actions/setup-node", "package-manager-cache"),
        ("pnpm/action-setup", "cache"),
    ] {
        assert_eq!(setup.step(tool)?.with[key], false, "{tool}");
    }
    Ok(())
}

#[test]
fn web_and_release_use_the_shared_toolchain_without_a_compilation_cache() -> Result<(), TestError> {
    let ci: Workflow = serde_saphyr::from_str(CI)?;
    let release: Workflow = serde_saphyr::from_str(RELEASE)?;
    let action: Action = serde_saphyr::from_str(ACTION)?;
    for (job, command, module) in [
        (&ci.jobs["web"], "cargo xtask check web", json!("web")),
        (
            &release.jobs["version"],
            "cargo xtask release version",
            Value::Null,
        ),
        (
            &release.jobs["publish"],
            "cargo xtask release publish packages",
            Value::Null,
        ),
    ] {
        let index = job.index(PREPARE)?;
        assert!(index < job.index(command)?);
        assert!(job.steps[index].condition.is_none());
        assert!(job.step(command)?.condition.is_none());
        assert_eq!(job.steps[index].with["rust"], "false");
        assert_eq!(job.steps[index].with["module"], module);
    }
    let jobs = ci
        .jobs
        .iter()
        .chain(&release.jobs)
        .map(|(name, job)| (name.as_str(), job))
        .chain([("prepare-build", &action.runs)]);
    for (name, job) in jobs {
        for step in &job.steps {
            assert!(!step.uses.starts_with("actions/cache"));
            assert!(!step.uses.starts_with("Swatinem/rust-cache"));
            assert!(name == "prepare-build" || !step.uses.starts_with(RUST));
            let bench = name == "checks" && step.condition.as_deref() == Some(LINUX);
            assert!(bench || !step.uses.starts_with(DENO));
            if !step.run.is_empty() {
                assert!(!step.run.contains('\n'));
                assert!(
                    step.run.starts_with("cargo ")
                        || step.run.starts_with("pnpm ")
                        || (bench && step.run.starts_with("deno ")),
                    "{}",
                    step.run
                );
            }
        }
    }
    Ok(())
}

#[test]
fn web_requires_the_single_pnpm_major_installed_by_ci() -> Result<(), TestError> {
    let manifest: Value = serde_json::from_str(include_str!("../../web/package.json"))?;
    let action: Action = serde_saphyr::from_str(ACTION)?;
    let pnpm = action.runs.step("pnpm/action-setup")?;
    let major = pnpm.with["version"].as_str().context(MissingSnafu {
        field: "pnpm version",
    })?;
    let next = u64::from(major.parse::<u32>()?) + 1;
    assert_eq!(manifest["engines"]["pnpm"], format!(">={major} <{next}"));
    Ok(())
}
