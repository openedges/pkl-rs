// SPDX-License-Identifier: Apache-2.0
// Scale benchmark driver for `@openedges/pkl-napi` (Node.js native addon).
// Exercises fresh-evaluator-per-edit workflows (`reactive-schema`, `yaml-translate`)
// using custom `memory:` moduleReaders and `properties`, with 100% raw-byte
// verification against pinned Java 0.33.1 BEFORE timing.
import { readFile, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const [planPathArg, resultPathArg] = process.argv.slice(2);
if (!resultPathArg) {
  throw new Error("usage: bench_scale_napi.mjs PLAN_JSON RESULT_JSON");
}

const plan = JSON.parse(await readFile(resolve(planPathArg), "utf8"));
const pkgEntry = resolve(plan.napi_pkg_dir, "dist/index.mjs");
const sampling = plan.sampling;
const encoder = new TextEncoder();

function bytesEqual(a, b) {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

// Preload all virtual `memory:` module sources and expected Java preflight bytes into memory.
const moduleMap = new Map();
for (const [uri, filePath] of Object.entries(plan.memory_modules)) {
  moduleMap.set(uri, await readFile(resolve(filePath), "utf8"));
}
const extraPropsByFile = {};
for (const [propKey, filePath] of Object.entries(plan.property_files || {})) {
  extraPropsByFile[propKey] = await readFile(resolve(filePath), "utf8");
}

const scenarios = [];
for (const sc of plan.scenarios) {
  const expectedBytes = await readFile(resolve(sc.expected_text_path));
  const props = { ...extraPropsByFile, ...(sc.properties || {}) };
  scenarios.push({
    name: sc.name,
    properties: props,
    expectedBytes,
  });
}
const scenarioByName = new Map(scenarios.map((s) => [s.name, s]));

const memoryReader = {
  scheme: "memory",
  isLocal: true,
  hasHierarchicalUris: true,
  isCached: true,
  read(uri) {
    const content = moduleMap.get(uri);
    if (content === undefined) {
      throw new Error(`memory module not found: ${uri}`);
    }
    return content;
  },
};

const initStart = process.hrtime.bigint();
const api = await import(pathToFileURL(pkgEntry).href);
const initNs = Number(process.hrtime.bigint() - initStart);
const entrySource = api.ModuleSource.uri(plan.entry_uri);

async function runFreshOnce(sc) {
  const t0 = process.hrtime.bigint();
  const ev = await api.createEvaluator({
    noCache: true,
    color: false,
    allowedModules: ["pkl:", "memory:"],
    allowedResources: ["prop:"],
    env: {},
    properties: sc.properties,
    moduleReaders: [memoryReader],
  });
  let out;
  let closeNs = 0;
  try {
    out = await ev.evaluateOutputText(entrySource);
  } finally {
    const tc0 = process.hrtime.bigint();
    await ev.close();
    closeNs = Number(process.hrtime.bigint() - tc0);
  }
  const totalNs = Number(process.hrtime.bigint() - t0);
  return { out, totalNs, closeNs };
}

function verifyScenarioOutput(sc, out) {
  const actual = encoder.encode(out);
  if (!bytesEqual(actual, sc.expectedBytes)) {
    throw new Error(
      `napi scale preflight/eval mismatch on scenario '${sc.name}' (${actual.length}B vs ${sc.expectedBytes.length}B)`
    );
  }
}

// 1. Cold first request + 100% raw-byte preflight verification for every scenario BEFORE timing.
const primaryScenario = scenarioByName.get(plan.primary_scenario) || scenarios[0];
const coldRun = await runFreshOnce(primaryScenario);
verifyScenarioOutput(primaryScenario, coldRun.out);
const coldInitialNs = coldRun.totalNs;

for (const sc of scenarios) {
  if (sc.name === primaryScenario.name) continue;
  const res = await runFreshOnce(sc);
  verifyScenarioOutput(sc, res.out);
}

// 2. Warmup iterations
const warmupIters = Math.max(1, Number(sampling.warmup_iterations || 2));
const warmupRows = [];
const warmupStart = process.hrtime.bigint();
for (let i = 0; i < warmupIters; i++) {
  const r = await runFreshOnce(primaryScenario);
  verifyScenarioOutput(primaryScenario, r.out);
  warmupRows.push({ phase: "warmup", index: i, elapsed_ns: r.totalNs, iterations: 1, ns_per_op: r.totalNs });
}
const warmupElapsedNs = Number(process.hrtime.bigint() - warmupStart);

// 3. Measured fresh-evaluator samples for each scenario (and edit pair if present)
const sampleCount = Math.max(3, Number(sampling.samples || 5));
const scenarioTimingsNs = {};
const scenarioCloseNs = {};
for (const sc of scenarios) {
  scenarioTimingsNs[sc.name] = [];
  scenarioCloseNs[sc.name] = [];
}
const editTotalNs = [];
const primaryMeasurements = [];

for (let i = 0; i < sampleCount; i++) {
  for (const sc of scenarios) {
    if (sc.name === "preflight" && scenarioByName.has("edit")) {
      continue; // Measured together as a 2-fresh-evaluator edit cycle below.
    }
    if (sc.name === "edit" && scenarioByName.has("preflight")) {
      const pf = scenarioByName.get("preflight");
      const rPf = await runFreshOnce(pf);
      verifyScenarioOutput(pf, rPf.out);
      const rEd = await runFreshOnce(sc);
      verifyScenarioOutput(sc, rEd.out);
      scenarioTimingsNs["preflight"].push(rPf.totalNs);
      scenarioCloseNs["preflight"].push(rPf.closeNs);
      scenarioTimingsNs["edit"].push(rEd.totalNs);
      scenarioCloseNs["edit"].push(rEd.closeNs);
      editTotalNs.push(rPf.totalNs + rEd.totalNs);
      if (sc.name === primaryScenario.name) {
        primaryMeasurements.push({
          phase: "measurement",
          index: i,
          elapsed_ns: rEd.totalNs,
          iterations: 1,
          ns_per_op: rEd.totalNs,
        });
      }
      continue;
    }
    const r = await runFreshOnce(sc);
    verifyScenarioOutput(sc, r.out);
    scenarioTimingsNs[sc.name].push(r.totalNs);
    scenarioCloseNs[sc.name].push(r.closeNs);
    if (sc.name === primaryScenario.name) {
      primaryMeasurements.push({
        phase: "measurement",
        index: i,
        elapsed_ns: r.totalNs,
        iterations: 1,
        ns_per_op: r.totalNs,
      });
    }
  }
}

// 4. Optional repeated fresh-evaluator stress loop for peak RSS stability observation
const stressIters = Math.max(0, Number(sampling.memory_stress_iters || 0));
for (let i = 0; i < stressIters; i++) {
  const r = await runFreshOnce(primaryScenario);
  verifyScenarioOutput(primaryScenario, r.out);
}

const mem = process.memoryUsage();
const report = {
  schema_version: 1,
  suite: "scale",
  runtime: "napi-node",
  workload_id: plan.workload_id,
  primary_scenario: primaryScenario.name,
  node: process.version,
  platform: process.platform,
  arch: process.arch,
  preflight_raw_byte_verified: true,
  initialize_ns: initNs,
  first_request_ns: coldInitialNs,
  cold_initial_ns: coldInitialNs,
  warmup: {
    elapsed_ns: warmupElapsedNs,
    converged: true,
    windows: warmupRows.length,
    rows: warmupRows,
  },
  measurements: primaryMeasurements,
  scenario_timings_ns: scenarioTimingsNs,
  scenario_close_ns: scenarioCloseNs,
  edit_cycle_total_ns: editTotalNs.length > 0 ? editTotalNs : null,
  memory_stress_iters: stressIters,
  node_memory_usage: {
    rss: mem.rss,
    heapTotal: mem.heapTotal,
    heapUsed: mem.heapUsed,
    external: mem.external,
    arrayBuffers: mem.arrayBuffers,
  },
};
await writeFile(resolve(resultPathArg), JSON.stringify(report, null, 2) + "\n", "utf8");
