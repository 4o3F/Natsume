use std::{cmp::Reverse, collections::HashMap, fs, path::Path};

use regex::Regex;
use serde::Serialize;
use snafu::OptionExt as _;

use super::{
    Experiment, Graph, InvalidSnafu, Kind, Result, config, fixed, json,
    remote::{block_on, command, remote},
};

#[derive(Serialize, Default)]
struct Categories<T> {
    image_decode: T,
    sha256: T,
    other_logo: T,
    other: T,
    unresolved: T,
}

#[derive(Serialize)]
struct Attribution<'a> {
    total_samples: u64,
    logo_inclusive_samples: u64,
    logo_inclusive_percent: f64,
    exclusive_samples: Categories<u64>,
    exclusive_percent: Categories<f64>,
    top_leaves: Vec<(&'a str, u64)>,
}

#[derive(Serialize)]
struct Overview<'a> {
    total_samples: u64,
    logo_inclusive_percent: f64,
    exclusive_percent: &'a Categories<f64>,
}

#[expect(
    clippy::cast_precision_loss,
    reason = "Sample shares use JavaScript number arithmetic"
)]
fn attribution(folded: &str) -> Result<Attribution<'_>> {
    let decode = Regex::new(
        "image_webp::|image::codecs::|image::images::|image::io::|image::dynimage::|png::|zune_|decode_image|natsume_roster::logos::decode_",
    )?;
    let sha = Regex::new("(?i)sha2::|sha256|sha2_256")?;
    let logo = Regex::new(
        "natsume_roster::logos|natsume_server::component::contest::logos|organization_logo|public_logo|read_logo",
    )?;
    let unknown = Regex::new(r";(?:unknown|\[unknown\])(?:;|$)")?;
    let mut groups = Categories::<u64>::default();
    let mut total = 0_u64;
    let mut inclusive = 0;
    let mut leaves: Vec<(&str, u64)> = Vec::new();
    let mut indexes = HashMap::new();
    snafu::ensure!(
        !folded.trim().is_empty(),
        InvalidSnafu {
            reason: "Invalid folded stack"
        }
    );
    for line in folded.trim().lines() {
        let (stack, count) = line
            .rsplit_once(' ')
            .filter(|(_, n)| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
            .context(InvalidSnafu {
                reason: "Invalid folded stack",
            })?;
        let count = count.parse::<u64>()?;
        total = total.checked_add(count).context(InvalidSnafu {
            reason: "Invalid folded stack",
        })?;
        if decode.is_match(stack) {
            groups.image_decode += count;
            inclusive += count;
        } else if sha.is_match(stack) {
            groups.sha256 += count;
            inclusive += count;
        } else if logo.is_match(stack) {
            groups.other_logo += count;
            inclusive += count;
        } else if !stack.contains(';') || unknown.is_match(stack) {
            groups.unresolved += count;
        } else {
            groups.other += count;
        }
        let leaf = stack.rsplit_once(';').map_or(stack, |(_, last)| last);
        let index = indexes.entry(leaf).or_insert_with(|| {
            leaves.push((leaf, 0));
            leaves.len() - 1
        });
        leaves[*index].1 += count;
    }
    leaves.sort_by_key(|(_, count)| Reverse(*count));
    leaves.truncate(30);
    let percent = |count: u64| 100. * count as f64 / total as f64;
    let exclusive_percent = Categories {
        image_decode: percent(groups.image_decode),
        sha256: percent(groups.sha256),
        other_logo: percent(groups.other_logo),
        other: percent(groups.other),
        unresolved: percent(groups.unresolved),
    };
    Ok(Attribution {
        total_samples: total,
        logo_inclusive_samples: inclusive,
        logo_inclusive_percent: percent(inclusive),
        exclusive_samples: groups,
        exclusive_percent,
        top_leaves: leaves,
    })
}

fn title(e: &Experiment) -> String {
    format!("{}: {} N={}", e.name, e.version, e.devices)
}

pub(in crate::bench) fn perf(base: &str, flamegraph: Option<&str>) -> Result<()> {
    block_on(analyze(
        base,
        flamegraph.unwrap_or("target/bench-flamegraph"),
    ))
}

async fn analyze(base: &str, flamegraph: &str) -> Result<()> {
    let directory = Path::new(base);
    let e = config::parse(&fs::read_to_string(directory.join("experiment.toml"))?)?;
    let action = e
        .actions
        .iter()
        .find(|a| a.kind == Kind::Perf)
        .context(InvalidSnafu {
            reason: "Experiment has no perf action",
        })?;
    let query = format!(
        "sudo -n perf script --no-inline -i /srv/natsume-bench/{}/runs/{}/perf.data -F \
            comm,pid,tid,time,event,ip,sym,dso",
        e.version, e.name
    );
    let script = remote(&e.hosts.server, &query).await?;
    fs::write(directory.join("perf.script"), format!("{script}\n\n"))?;
    fs::write(
        directory.join("perf-collapse.script"),
        format!("{}\n\n", script.replace(';', ":")),
    )?;
    let folded = command(
        "perl",
        &[
            &format!("{flamegraph}/stackcollapse-perf.pl"),
            &format!("{base}/perf-collapse.script"),
        ],
    )
    .await?;
    fs::write(directory.join("perf.folded"), format!("{folded}\n"))?;
    let svg = command(
        "perl",
        &[
            &format!("{flamegraph}/flamegraph.pl"),
            "--title",
            &title(&e),
            &format!("{base}/perf.folded"),
        ],
    )
    .await?;
    fs::write(directory.join("flamegraph.svg"), format!("{svg}\n"))?;
    let result = attribution(&folded)?;
    json::write(&directory.join("perf-attribution.json"), &result)?;
    let revision = command("git", &["-C", flamegraph, "rev-parse", "HEAD"]).await?;
    let path = directory.join("summary.md");
    let previous = fs::read_to_string(&path)?;
    let prefix = previous
        .split_once("\nCPU profile:")
        .map_or(previous.as_str(), |(text, _)| text);
    let graph = if action.call_graph == Some(Graph::Fp) {
        "fp"
    } else {
        "dwarf,16384"
    };
    let seconds = action.seconds.context(InvalidSnafu {
        reason: "Invalid perf duration",
    })?;
    fs::write(
        path,
        format!(
            "{prefix}\nCPU profile: {} on-CPU samples; logo/decode/SHA union {}%. Exclusive categories: {}. Raw perf.data, perf.script, perf.folded and flamegraph.svg are retained. FlameGraph revision {revision}; recording: perf record -F 99 --call-graph {graph} -p PID -- sleep {seconds}. Categories match symbols in sampled stacks; inlined and unresolved frames affect attribution.\n",
            result.total_samples,
            fixed(result.logo_inclusive_percent, 2),
            json::compact(&result.exclusive_percent)?
        ),
    )?;
    let overview = Overview {
        total_samples: result.total_samples,
        logo_inclusive_percent: result.logo_inclusive_percent,
        exclusive_percent: &result.exclusive_percent,
    };
    tracing::info!(target: "bench_result", "{}", json::compact(&overview)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::HOSTS;
    use super::*;

    #[test]
    fn profile_build_label() -> Result<()> {
        let e = config::parse(&format!(
            "name='profile'\nversion='pr17-956b1b8'\ndevices=418{HOSTS}"
        ))?;
        assert_eq!(title(&e), "profile: pr17-956b1b8 N=418");
        Ok(())
    }

    #[test]
    fn recursive_frames_and_union() -> Result<()> {
        let result = attribution(
            "root;natsume_roster::logos::read_logo;image_webp::lossless::decode 7\nroot;natsume_roster::logos::read_logo;sha2::sha256 2\nroot;unrelated 1",
        )?;
        assert_eq!(result.total_samples, 10);
        assert_eq!(result.logo_inclusive_samples, 9);
        assert_eq!(result.exclusive_samples.image_decode, 7);
        assert_eq!(result.exclusive_samples.sha256, 2);
        Ok(())
    }
}
