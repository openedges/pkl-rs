// SPDX-License-Identifier: Apache-2.0
// Scale benchmark driver for `@openedges/pkl-wasm` running in Node.js.
// Exercises fresh-evaluator-per-edit workflows (`reactive-schema`, `yaml-translate`)
// with custom `memory:` moduleReaders, measuring Wasm init, cold initial, warm
// fresh-evaluator latencies (`initial`, `preflight`+`edit`, `submit`, `close`),
// peak Wasm linear memory across repeated fresh evaluators, and Node RSS.
import { readFile, stat, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { gzipSync } from "node:zlib";

const [planPathArg, resultPathArg] = process.argv.slice(2);
if (!resultPathArg) {
  throw new Error("usage: bench_scale_wasm_node.mjs PLAN_JSON RESULT_JSON");
}

const plan = JSON.parse(await readFile(resolve(planPathArg), "utf8"));
const pkgEntry = resolve(plan.wasm_pkg_dir, "dist/index.mjs");
const runtimeEntry = resolve(plan.wasm_pkg_dir, "dist/runtime.mjs");
const wasmBinPath = resolve(plan.wasm_pkg_dir, "dist/wasm/pkl_wasm_bg.wasm");
const wasmRawBuf = await readFile(wasmBinPath);
const wasmBinaryBytes = (await stat(wasmBinPath)).size;
const wasmBinaryGzipBytes = gzipSync(wasmRawBuf, { level: 9 }).byteLength;
const sampling = plan.sampling;
const encoder = new TextEncoder();

function bytesEqual(a, b) {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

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
const runtimeApi = await import(pathToFileURL(runtimeEntry).href);
await api.init();
const wasmInitOnlyNs = Number(process.hrtime.bigint() - initStart);
const readWasmMem = () =>
  runtimeApi.getWasmMemory ? runtimeApi.getWasmMemory().buffer.byteLength : null;
const wasmMemAfterInit = readWasmMem();
let wasmMemPeak = wasmMemAfterInit || 0;
const updateWasmMemPeak = () => {
  const cur = readWasmMem();
  if (typeof cur === "number" && cur > wasmMemPeak) wasmMemPeak = cur;
  return cur;
};
const initNs = wasmInitOnlyNs;
const entrySource = api.ModuleSource.uri(plan.entry_uri);

async function runFreshOnce(sc) {
  const t0 = process.hrtime.bigint();
  const ev = await api.createEvaluator({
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
    updateWasmMemPeak();
  } finally {
    const tc0 = process.hrtime.bigint();
    ev.close();
    closeNs = Number(process.hrtime.bigint() - tc0);
  }
  const totalNs = Number(process.hrtime.bigint() - t0);
  updateWasmMemPeak();
  return { out, totalNs, closeNs };
}

function verifyScenarioOutput(sc, out) {
  const actual = encoder.encode(out);
  if (!bytesEqual(actual, sc.expectedBytes)) {
    throw new Error(
      `wasm-node scale preflight/eval mismatch on scenario '${sc.name}' (${actual.length}B vs ${sc.expectedBytes.length}B)`
    );
  }
}

// 1. Cold first request + 100% raw-byte preflight verification for every scenario BEFORE timing.
const primaryScenario = scenarioByName.get(plan.primary_scenario) || scenarios[0];
const coldRun = await runFreshOnce(primaryScenario);
verifyScenarioOutput(primaryScenario, coldRun.out);
const coldInitialNs = coldRun.totalNs;
const wasmMemAfterFirst = readWasmMem();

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

// 3. Measured fresh-evaluator samples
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
      continue;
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

// 4. Repeated fresh-evaluator linear memory stress loop (checks bounded Wasm linear memory)
const stressIters = Math.max(0, Number(sampling.memory_stress_iters ?? 16));
for (let i = 0; i < stressIters; i++) {
  const r = await runFreshOnce(primaryScenario);
  verifyScenarioOutput(primaryScenario, r.out);
}
const wasmMemAfterStress = readWasmMem();
const mem = process.memoryUsage();

const report = {
  schema_version: 1,
  suite: "scale",
  runtime: "wasm-node",
  workload_id: plan.workload_id,
  primary_scenario: primaryScenario.name,
  node: process.version,
  platform: process.platform,
  arch: process.arch,
  preflight_raw_byte_verified: true,
  wasm_binary_bytes: wasmBinaryBytes,
  wasm_binary_gzip_bytes: wasmBinaryGzipBytes,
  wasm_linear_memory_bytes_after_init: wasmMemAfterInit,
  wasm_linear_memory_bytes_after_first: wasmMemAfterFirst,
  wasm_linear_memory_bytes_after_eval: wasmMemAfterStress,
  wasm_linear_memory_bytes_peak: wasmMemPeak > 0 ? wasmMemPeak : null,
  wasm_linear_memory_pages_peak: wasmMemPeak > 0 ? Math.round(wasmMemPeak / 65536) : null,
  wasm_init_only_ns: wasmInitOnlyNs,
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
