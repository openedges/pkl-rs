// SPDX-License-Identifier: Apache-2.0
// Scale benchmark driver for `@openedges/pkl-wasm` inside real headless browsers
// via pinned Playwright (`tools/platform/package.json`).
// Exercises fresh-evaluator-per-edit workflows (`reactive-schema`, `yaml-translate`)
// with custom `memory:` moduleReaders, verifying 100% raw-byte parity against Java 0.33.1
// BEFORE timing and sampling browser process-tree RSS, Wasm linear memory, and JS heap.
import { createRequire } from "node:module";
import { createServer } from "node:http";
import { execFileSync } from "node:child_process";
import { readFile, writeFile } from "node:fs/promises";
import { resolve, extname, sep } from "node:path";
import { createHash } from "node:crypto";
import { gzipSync } from "node:zlib";

const [planPathArg, resultPathArg] = process.argv.slice(2);
if (!resultPathArg) {
  throw new Error("usage: bench_scale_wasm_browser.mjs PLAN_JSON RESULT_JSON");
}

const plan = JSON.parse(await readFile(resolve(planPathArg), "utf8"));
const repoRoot = resolve(plan.repo_root);
const platformDir = resolve(repoRoot, "tools/platform");
const requireFromPlatform = createRequire(resolve(platformDir, "package.json"));

const pkgManifest = JSON.parse(await readFile(resolve(platformDir, "package.json"), "utf8"));
const pkgLock = JSON.parse(await readFile(resolve(platformDir, "package-lock.json"), "utf8"));
const pin = pkgManifest.devDependencies.playwright;
const playwrightVersion = requireFromPlatform("playwright/package.json").version;
const playwrightCoreVersion = requireFromPlatform("playwright-core/package.json").version;
if (
  !/^\d+\.\d+\.\d+$/.test(pin) ||
  playwrightVersion !== pin ||
  playwrightCoreVersion !== pin ||
  pkgLock.packages[""].devDependencies.playwright !== pin ||
  pkgLock.packages["node_modules/playwright"].version !== pin ||
  pkgLock.packages["node_modules/playwright-core"].version !== pin
) {
  throw new Error(`Playwright pin mismatch: expected ${pin}, got ${playwrightVersion}/${playwrightCoreVersion}`);
}

const playwrightEngines = requireFromPlatform("playwright");
const browserEngine = plan.browser_engine || "chromium";
if (!["chromium", "firefox", "webkit"].includes(browserEngine)) {
  throw new Error(`Unsupported browser_engine: ${browserEngine}`);
}
const browserType = playwrightEngines[browserEngine];
const launchArgs = Array.isArray(plan.launch_args) ? plan.launch_args.map(String) : [];
const pkgDir = resolve(plan.wasm_pkg_dir);
const wasmRawBuf = await readFile(resolve(pkgDir, "dist/wasm/pkl_wasm_bg.wasm"));
const wasmBinaryBytes = wasmRawBuf.byteLength;
const wasmBinaryGzipBytes = gzipSync(wasmRawBuf, { level: 9 }).byteLength;

// Preload virtual modules & expected Java preflight bytes
const memoryModules = {};
for (const [uri, filePath] of Object.entries(plan.memory_modules)) {
  memoryModules[uri] = await readFile(resolve(filePath), "utf8");
}
const extraPropsByFile = {};
for (const [propKey, filePath] of Object.entries(plan.property_files || {})) {
  extraPropsByFile[propKey] = await readFile(resolve(filePath), "utf8");
}
const scenariosPayload = [];
for (const sc of plan.scenarios) {
  const expectedB64 = (await readFile(resolve(sc.expected_text_path))).toString("base64");
  scenariosPayload.push({
    name: sc.name,
    properties: { ...extraPropsByFile, ...(sc.properties || {}) },
    expectedB64,
  });
}

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".wasm": "application/wasm",
  ".json": "application/json; charset=utf-8",
};

function classifyBrowserProcessRole(cmd, ppid, driverPid) {
  const lower = cmd.toLowerCase();
  if (
    lower.includes("--type=renderer") ||
    lower.includes("-contentproc") ||
    lower.includes("webcontent") ||
    lower.includes("webkitwebprocess") ||
    lower.includes("wpewebprocess")
  ) {
    return "renderer";
  }
  if (
    lower.includes("--type=gpu-process") ||
    lower.includes("gpuprocess") ||
    lower.includes("webkitgpuprocess") ||
    lower.includes("plugin-container")
  ) {
    return "gpu";
  }
  if (
    lower.includes("--type=utility") ||
    lower.includes("--type=zygote") ||
    lower.includes("--type=crashpad") ||
    lower.includes("chrome_crashpad_handler") ||
    lower.includes("webkitnetworkprocess") ||
    lower.includes("wpenetworkprocess") ||
    lower.includes("com.apple.webkit.networking")
  ) {
    return "utility_network";
  }
  if (ppid === driverPid || (!lower.includes("--type=") && !lower.includes("helper"))) {
    return "browser_main";
  }
  return "other";
}

function sampleDescendantTreeRssBytes(parentPid) {
  const raw = execFileSync("/bin/ps", ["-ww", "-axo", "pid=,ppid=,rss=,args="], {
    encoding: "utf8",
    env: { ...process.env, COLUMNS: "4096" },
  });
  const children = new Map();
  const rssKib = new Map();
  const ppidOf = new Map();
  const cmdOf = new Map();
  for (const line of raw.split("\n")) {
    const trimmed = line.trim();
    if (!trimmed) continue;
    const m = /^(\d+)\s+(\d+)\s+(\d+)\s*(.*)$/.exec(trimmed);
    if (!m) continue;
    const pid = Number(m[1]);
    const ppid = Number(m[2]);
    const rss = Number(m[3]);
    const cmd = m[4] || "";
    if (!Number.isFinite(pid) || !Number.isFinite(ppid) || !Number.isFinite(rss)) continue;
    rssKib.set(pid, rss);
    ppidOf.set(pid, ppid);
    cmdOf.set(pid, cmd);
    if (!children.has(ppid)) children.set(ppid, []);
    children.get(ppid).push(pid);
  }
  const visited = [];
  const stack = [...(children.get(parentPid) || [])];
  const seen = new Set();
  while (stack.length > 0) {
    const pid = stack.pop();
    if (seen.has(pid)) continue;
    seen.add(pid);
    if (rssKib.has(pid)) visited.push(pid);
    for (const child of children.get(pid) || []) {
      stack.push(child);
    }
  }
  let totalKib = 0;
  const roleBytes = { browser_main: 0, renderer: 0, gpu: 0, utility_network: 0, other: 0 };
  const processes = [];
  for (const pid of visited) {
    const kib = rssKib.get(pid) || 0;
    const bytes = kib * 1024;
    const cmd = cmdOf.get(pid) || "";
    if (/^(?:\/bin\/)?ps\b/.test(cmd.trim())) continue;
    const role = classifyBrowserProcessRole(cmd, ppidOf.get(pid), parentPid);
    totalKib += kib;
    roleBytes[role] = (roleBytes[role] || 0) + bytes;
    processes.push({
      pid,
      ppid: ppidOf.get(pid),
      rss_bytes: bytes,
      role,
      cmd_prefix: cmd.slice(0, 140),
    });
  }
  processes.sort((a, b) => b.rss_bytes - a.rss_bytes);
  return {
    total_bytes: totalKib * 1024,
    process_count: processes.length,
    pids: processes.map((p) => p.pid),
    role_rss_bytes: roleBytes,
    processes,
  };
}

const ISOLATION_HEADERS = {
  "Cross-Origin-Opener-Policy": "same-origin",
  "Cross-Origin-Embedder-Policy": "require-corp",
  "Cross-Origin-Resource-Policy": "same-origin",
};

const browserErrors = [];
const server = createServer(async (request, response) => {
  try {
    const url = new URL(request.url, "http://127.0.0.1");
    if (url.pathname === "/") {
      response.writeHead(200, { "Content-Type": "text/html; charset=utf-8", ...ISOLATION_HEADERS });
      response.end("<!doctype html><title>Scale Wasm Browser Benchmark</title>");
      return;
    }
    if (url.pathname.startsWith("/pkg/")) {
      const rel = decodeURIComponent(url.pathname.slice("/pkg/".length));
      const candidate = resolve(pkgDir, rel);
      if (candidate.startsWith(pkgDir + sep)) {
        const bytes = await readFile(candidate);
        const ct = MIME[extname(candidate)] || "application/octet-stream";
        response.writeHead(200, { "Content-Type": ct, ...ISOLATION_HEADERS });
        response.end(bytes);
        return;
      }
    }
    response.writeHead(404, ISOLATION_HEADERS);
    response.end();
  } catch {
    response.writeHead(404, ISOLATION_HEADERS);
    response.end();
  }
});

await new Promise((res) => server.listen(0, "127.0.0.1", res));
const uiPort = server.address().port;

let browser;
try {
  const browserExecutable = browserType.executablePath();
  const browserExecutableSha256 = createHash("sha256").update(await readFile(browserExecutable)).digest("hex");
  const launchOpts = { headless: true, executablePath: browserExecutable };
  if (launchArgs.length > 0 && browserEngine !== "webkit") {
    launchOpts.args = launchArgs;
  }
  browser = await browserType.launch(launchOpts);
  const driverPid = process.pid;
  const rssSamples = [];
  const takeRss = (label) => {
    const snap = sampleDescendantTreeRssBytes(driverPid);
    rssSamples.push({ label, ...snap });
    return snap;
  };
  takeRss("after-launch");

  const page = await browser.newPage();
  page.on("pageerror", (err) => browserErrors.push(err.stack || String(err)));
  await page.goto(`http://127.0.0.1:${uiPort}/`);
  takeRss("after-goto");

  const samplerTimer = setInterval(() => {
    try {
      takeRss("during-eval");
    } catch {
      // ignore transient ps error
    }
  }, 500);

  let pageResult;
  try {
    pageResult = await page.evaluate(
      async ({ entryUri, memoryModules: modObj, scenarios: scList, primaryName, sampling }) => {
        const encoder = new TextEncoder();
        const decodeB64 = (b64) => {
          const bin = atob(b64);
          const out = new Uint8Array(bin.length);
          for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
          return out;
        };
        const bytesEqual = (a, b) => {
          if (a.length !== b.length) return false;
          for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
          return true;
        };

        const moduleMap = new Map(Object.entries(modObj));
        const scenarios = scList.map((sc) => ({
          name: sc.name,
          properties: sc.properties,
          expectedBytes: decodeB64(sc.expectedB64),
        }));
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

        const initStart = performance.now();
        const api = await import("/pkg/dist/index.mjs");
        const runtimeApi = await import("/pkg/dist/runtime.mjs");
        await api.init();
        const wasmInitOnlyNs = Math.max(1, Math.round((performance.now() - initStart) * 1e6));
        const readWasmMem = () =>
          runtimeApi.getWasmMemory ? runtimeApi.getWasmMemory().buffer.byteLength : null;
        const wasmMemAfterInit = readWasmMem();
        let wasmMemPeak = wasmMemAfterInit || 0;
        const updateWasmMemPeak = () => {
          const cur = readWasmMem();
          if (typeof cur === "number" && cur > wasmMemPeak) wasmMemPeak = cur;
        };
        const entrySource = api.ModuleSource.uri(entryUri);

        const runFreshOnce = async (sc) => {
          const t0 = performance.now();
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
            const tc0 = performance.now();
            ev.close();
            closeNs = Math.max(1, Math.round((performance.now() - tc0) * 1e6));
          }
          const totalNs = Math.max(1, Math.round((performance.now() - t0) * 1e6));
          updateWasmMemPeak();
          return { out, totalNs, closeNs };
        };

        const verifyScenarioOutput = (sc, out) => {
          const actual = encoder.encode(out);
          if (!bytesEqual(actual, sc.expectedBytes)) {
            throw new Error(
              `wasm-browser scale mismatch on '${sc.name}' (${actual.length}B vs ${sc.expectedBytes.length}B)`
            );
          }
        };

        const primaryScenario = scenarioByName.get(primaryName) || scenarios[0];
        const coldRun = await runFreshOnce(primaryScenario);
        verifyScenarioOutput(primaryScenario, coldRun.out);
        const coldInitialNs = coldRun.totalNs;
        const wasmMemAfterFirst = readWasmMem();

        for (const sc of scenarios) {
          if (sc.name === primaryScenario.name) continue;
          const r = await runFreshOnce(sc);
          verifyScenarioOutput(sc, r.out);
        }

        const warmupIters = Math.max(1, Number(sampling.warmup_iterations || 2));
        const warmupRows = [];
        const warmupStart = performance.now();
        for (let i = 0; i < warmupIters; i++) {
          const r = await runFreshOnce(primaryScenario);
          verifyScenarioOutput(primaryScenario, r.out);
          warmupRows.push({ phase: "warmup", index: i, elapsed_ns: r.totalNs, iterations: 1, ns_per_op: r.totalNs });
        }
        const warmupElapsedNs = Math.max(1, Math.round((performance.now() - warmupStart) * 1e6));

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
            if (sc.name === "preflight" && scenarioByName.has("edit")) continue;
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

        const stressIters = Math.max(0, Number(sampling.memory_stress_iters ?? 16));
        for (let i = 0; i < stressIters; i++) {
          const r = await runFreshOnce(primaryScenario);
          verifyScenarioOutput(primaryScenario, r.out);
        }
        const wasmMemAfterStress = readWasmMem();
        const pm = performance.memory;
        const jsHeapAfterEval = pm
          ? {
              jsHeapSizeLimit: pm.jsHeapSizeLimit,
              totalJSHeapSize: pm.totalJSHeapSize,
              usedJSHeapSize: pm.usedJSHeapSize,
            }
          : null;

        return {
          preflight_raw_byte_verified: true,
          cross_origin_isolated: Boolean(globalThis.crossOriginIsolated),
          wasm_linear_memory_bytes_after_init: wasmMemAfterInit,
          wasm_linear_memory_bytes_after_first: wasmMemAfterFirst,
          wasm_linear_memory_bytes_after_eval: wasmMemAfterStress,
          wasm_linear_memory_bytes_peak: wasmMemPeak > 0 ? wasmMemPeak : null,
          wasm_linear_memory_pages_peak: wasmMemPeak > 0 ? Math.round(wasmMemPeak / 65536) : null,
          js_heap_after_eval: jsHeapAfterEval,
          wasm_init_only_ns: wasmInitOnlyNs,
          initialize_ns: wasmInitOnlyNs,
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
        };
      },
      {
        entryUri: plan.entry_uri,
        memoryModules,
        scenarios: scenariosPayload,
        primaryName: plan.primary_scenario || scenariosPayload[0].name,
        sampling: plan.sampling,
      }
    );
  } finally {
    clearInterval(samplerTimer);
  }
  takeRss("after-eval");

  let peakSample = rssSamples[0];
  for (const s of rssSamples) {
    if (s.total_bytes > peakSample.total_bytes) peakSample = s;
  }
  const peakTreeRss = peakSample.total_bytes;
  const peakRendererRss = Math.max(...rssSamples.map((s) => s.role_rss_bytes?.renderer || 0));
  const output = {
    schema_version: 1,
    suite: "scale",
    runtime: "wasm-browser",
    workload_id: plan.workload_id,
    primary_scenario: plan.primary_scenario || scenariosPayload[0].name,
    browser_engine: browserEngine,
    launch_args: launchArgs,
    node: process.version,
    browser: browser.version(),
    browserExecutable,
    browserExecutableSha256,
    playwright: playwrightVersion,
    playwrightCore: playwrightCoreVersion,
    playwrightPin: pin,
    browserErrors,
    driver_pid: driverPid,
    wasm_binary_bytes: wasmBinaryBytes,
    wasm_binary_gzip_bytes: wasmBinaryGzipBytes,
    chromium_peak_tree_rss_bytes: peakTreeRss,
    peak_tree_rss_bytes: peakTreeRss,
    peak_renderer_rss_bytes: peakRendererRss,
    peak_role_rss_bytes: peakSample.role_rss_bytes || {},
    peak_process_breakdown: peakSample.processes || [],
    chromium_rss_samples: rssSamples.map(({ processes: _p, ...rest }) => rest),
    memory_boundary:
      "Sum of RSS across browser + renderer + GPU/utility child process tree sampled via /bin/ps (with per-role breakdown and Wasm linear memory separately recorded), plus separate Node driver wait4 peak RSS",
    ...pageResult,
  };
  await writeFile(resolve(resultPathArg), JSON.stringify(output, null, 2) + "\n", "utf8");
  if (browserErrors.length > 0) {
    throw new Error(`${browserEngine} reported uncaught page errors: ${browserErrors.join("; ")}`);
  }
} finally {
  if (browser) await browser.close();
  await new Promise((res) => server.close(res));
}
