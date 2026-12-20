import { skiaEnvironment } from "./assets.ts";
import { resolve } from "@std/path";
import {
  changedRustArguments,
  isPackageTarget,
  main,
  offline,
  packageTargets,
  requirePrepared,
  root,
  run,
  rustArguments,
  selection,
  sharedRustCrates,
  work,
} from "./process.ts";

async function checkSchema(): Promise<void> {
  // Diesel otherwise silently skips Rust formatting when rustfmt is unavailable.
  await run("rustfmt", ["--version"]);
  for (
    const tree of [
      {
        config: "diesel/business/diesel.toml",
        migrations: "diesel/business/migrations",
        schema: "diesel/business/schema.rs",
      },
      {
        config: "diesel/journal/diesel.toml",
        migrations: "diesel/journal/migrations",
        schema: "diesel/journal/schema.rs",
      },
    ]
  ) {
    const base = "crates/natsume-server";
    const directory = await Deno.makeTempDir({ dir: work, prefix: "schema-" });
    try {
      const database = resolve(directory, "schema.sqlite3");
      await run("diesel", [
        "--database-url",
        database,
        "--config-file",
        "/dev/null",
        "migration",
        "run",
        "--migration-dir",
        resolve(base, tree.migrations),
      ], { env: offline });
      const schema = await run("diesel", [
        "--database-url",
        database,
        "--config-file",
        resolve(base, tree.config),
        "print-schema",
      ], { env: offline, capture: true });
      const generated = resolve(directory, "schema.rs");
      await Deno.writeTextFile(generated, schema);
      await run("diff", [
        "-u",
        "--",
        generated,
        resolve(root, base, tree.schema),
      ]);
    } finally {
      await Deno.remove(directory, { recursive: true });
    }
  }
}

async function exportApi(check: boolean): Promise<void> {
  await requirePrepared("rust", "web");
  const directory = check
    ? await Deno.makeTempDir({ dir: work, prefix: "api-" })
    : null;
  const output = directory
    ? resolve(directory, "types.ts")
    : "web/src/api/generated/types.ts";
  try {
    await run("cargo", [
      "run",
      "--frozen",
      "-p",
      "natsume-server",
      "--bin",
      "export-typescript",
      "--",
      output,
    ], { env: offline });
    await run("pnpm", ["exec", "prettier", "--write", resolve(root, output)], {
      cwd: resolve(root, "web"),
      env: offline,
    });
    if (check) {
      await run("diff", [
        "-u",
        "--",
        resolve(root, "web/src/api/generated/types.ts"),
        output,
      ]);
    }
  } finally {
    if (directory) await Deno.remove(directory, { recursive: true });
  }
}

async function clippy(
  packages: string[],
  environment: Record<string, string>,
): Promise<void> {
  await run("cargo", [
    "clippy",
    ...packages,
    "--all-targets",
    "--all-features",
    "--frozen",
    "--",
    "-D",
    "warnings",
  ], { env: environment });
}

async function build(): Promise<void> {
  const [command, ...args] = Deno.args;
  if (!["check", "test", "build", "api", "schema"].includes(command)) {
    throw new Error("Expected check, test, build, api or schema");
  }
  await requirePrepared("scripts");
  if (command === "schema") {
    if (args.length) throw new Error("schema does not accept arguments");
    await checkSchema();
    return;
  }
  if (command === "api") {
    if (args.length && !(args.length === 1 && args[0] === "--check")) {
      throw new Error("api only accepts --check");
    }
    await exportApi(args[0] === "--check");
    return;
  }
  if (command === "check" && args[0] === "--changed") {
    // Commit-time Clippy covers only the crates owning the changed paths;
    // dependents and the full workspace remain the job of CI.
    const packages = changedRustArguments(args.slice(1));
    if (!packages.length) return;
    await requirePrepared("rust");
    const native = Deno.build.os === "linux" &&
      (packages.includes("--workspace") ||
        packageTargets.client.crates.some((name) => packages.includes(name)));
    await clippy(
      packages,
      native ? { ...offline, ...await skiaEnvironment() } : offline,
    );
    return;
  }
  const selected = selection(args);
  const selectedPackages = selected.filter(isPackageTarget);
  const shared = selected.includes("shared") ? sharedRustCrates() : [];
  if (selected.includes("shared") && (!shared.length || command === "build")) {
    throw new Error(
      "shared requires supported cross-platform crates and is only for check/test",
    );
  }
  const rust = selected.includes("rust") || selectedPackages.length > 0 ||
    shared.length > 0;
  const web = selected.includes("web") || command === "build" &&
      selectedPackages.some((target) => packageTargets[target].web);
  if (rust) await requirePrepared("rust");
  if (web) await requirePrepared("web");
  const native = Deno.build.os === "linux" &&
    (selected.includes("rust") || selected.includes("client"));
  const environment = native
    ? { ...offline, ...await skiaEnvironment() }
    : offline;
  const packages = selected.includes("rust") ? rustArguments() : [
    ...new Set([
      ...selectedPackages.flatMap((target) => packageTargets[target].crates),
      ...shared,
    ]),
  ].flatMap((name) => ["-p", name]);
  if (command === "test") {
    if (selected.includes("scripts")) {
      await run(Deno.execPath(), [
        "test",
        "--cached-only",
        "--frozen",
        "--allow-read",
        "--allow-write=target",
        "--allow-env",
        "--allow-run",
        "--deny-net",
        "tools/build_test.ts",
        "tools/windows_test.ts",
        "bench/run/",
      ]);
    }
    if (rust) {
      const helper = "natsume-workstation-helper";
      const testHelper = Deno.build.os === "linux" &&
        (packages.includes("--workspace") || packages.includes(helper));
      const testPackages = !testHelper
        ? packages
        : packages.includes("--workspace")
        ? [...packages, "--exclude", helper]
        : packages.filter((argument, index) =>
          argument !== helper &&
          !(argument === "-p" && packages[index + 1] === helper)
        );
      if (testHelper) {
        try {
          await run("cargo", ["nextest", "--version"], {
            env: environment,
            capture: true,
          });
        } catch (cause) {
          throw new Error(
            "Helper tests require cargo-nextest. Install it with: cargo install cargo-nextest --version 0.9.150 --locked",
            { cause },
          );
        }
      }
      if (testPackages.length) {
        await run("cargo", [
          "test",
          ...testPackages,
          "--all-features",
          "--frozen",
        ], {
          env: environment,
        });
      }
      if (testHelper) {
        await run("cargo", [
          "nextest",
          "run",
          "-p",
          helper,
          "--all-features",
          "--frozen",
        ], { env: environment });
      }
    }
    if (web) {
      await run("pnpm", ["test"], { cwd: resolve(root, "web"), env: offline });
    }
    return;
  }
  if (command === "check") {
    if (selected.includes("scripts")) {
      await run(Deno.execPath(), [
        "test",
        "--no-run",
        "--cached-only",
        "--frozen",
        "tools/assets.ts",
        "tools/build.ts",
        "tools/package.ts",
        "tools/process.ts",
        "tools/build_test.ts",
        "tools/windows.ts",
        "tools/windows_test.ts",
        "tools/entry.ts",
        "tools/native-deps.ts",
        "tools/release.ts",
        "bench/analyze/",
        "bench/run/run.ts",
        "bench/run/bootstrap.ts",
        "bench/run/prepare.ts",
        "bench/run/perf.ts",
        "bench/run/compare.ts",
        "bench/run/report.ts",
        "bench/run/symbols.ts",
        "bench/run/config_test.ts",
        "bench/run/sample_test.ts",
      ]);
      await run(Deno.execPath(), ["fmt", "--check"]);
      await run(Deno.execPath(), ["lint"]);
    }
    if (rust) await clippy(packages, environment);
    if (web) {
      await run("pnpm", ["typecheck"], {
        cwd: resolve(root, "web"),
        env: offline,
      });
    }
    return;
  }
  if (!rust && !web) throw new Error("build needs a Rust or Web target");
  if (rust) {
    const binaries = selected.includes("rust")
      ? []
      : selectedPackages.flatMap((target) =>
        packageTargets[target].binaries.flatMap((name) => ["--bin", name])
      );
    await run("cargo", [
      "build",
      "--release",
      "--frozen",
      ...packages,
      ...binaries,
    ], {
      env: environment,
    });
  }
  if (web) {
    await run("pnpm", ["build"], { cwd: resolve(root, "web"), env: offline });
  }
}

if (import.meta.main) await main(build, Deno.args[0] ?? "build");
