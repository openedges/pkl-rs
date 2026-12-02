"use strict";

const { existsSync } = require("node:fs");
const { resolve } = require("node:path");

function detectLinuxLibc() {
  if (process.platform !== "linux") return null;
  try {
    const report =
      process.report && typeof process.report.getReport === "function"
        ? process.report.getReport()
        : null;
    if (report && report.header && report.header.glibcVersionRuntime) {
      return "gnu";
    }
    const shared = report && Array.isArray(report.sharedObjects) ? report.sharedObjects : [];
    if (shared.some((s) => typeof s === "string" && (s.includes("musl") || s.includes("ld-musl")))) {
      return "musl";
    }
  } catch {
    // Fall through to filesystem probe
  }
  if (
    existsSync("/lib/ld-musl-x86_64.so.1") ||
    existsSync("/lib/ld-musl-aarch64.so.1")
  ) {
    return "musl";
  }
  return "gnu";
}

function loadNativeAddon() {
  const linuxLibc = detectLinuxLibc();
  const candidates = [
    process.env.PKL_NAPI_ADDON_PATH,
    linuxLibc
      ? resolve(__dirname, "..", "native", `pkl_napi.linux-${process.arch}-${linuxLibc}.node`)
      : null,
    resolve(__dirname, "..", "native", `pkl_napi.${process.platform}-${process.arch}.node`),
    resolve(__dirname, "..", "native", "pkl_napi.node"),
  ].filter(Boolean);

  for (const candidate of candidates) {
    if (existsSync(candidate)) {
      return require(candidate);
    }
  }
  throw new Error(
    `Unable to load native @openedges/pkl-napi addon for ${process.platform}-${process.arch}${linuxLibc ? `-${linuxLibc}` : ""}. Checked: ${candidates.join(", ")}`,
  );
}

const native = loadNativeAddon();

const PKL_VERSION = native.productPklVersion ? native.productPklVersion() : "0.33.1";
const MAX_U64 = (1n << 64n) - 1n;
const MIN_I64 = -(1n << 63n);
const MAX_I64 = (1n << 63n) - 1n;
const FAST_UTF8_DECODER = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
const FAST_MODULE_URI_RE =
  /^[A-Za-z][A-Za-z0-9+.-]*:(?:\/\/\/[A-Za-z0-9\-._~/:$&'()*+,;=]*|\/(?!\/)[A-Za-z0-9\-._~/$&'()*+,;=]*|[A-Za-z0-9\-._~$&'()*+,;=][A-Za-z0-9\-._~/$&'()*+,;=]*)$/;
const VALID_DURATION_UNITS = new Set(["ns", "us", "ms", "s", "min", "h", "d"]);
const VALID_DATA_SIZE_UNITS = new Set([
  "b", "kb", "mb", "gb", "tb", "pb", "kib", "mib", "gib", "tib", "pib",
]);
const BLANK_OR_CTRL_RE = /^[\s\x00-\x20]*$/;
const DECODE_FALLBACK = Symbol("pkl.decode.fallback");

class PklError extends Error {
  constructor(message, kind = "evaluation", capability = undefined) {
    super(message);
    this.name = "PklError";
    this.kind = kind;
    this.code = kind;
    if (capability !== undefined) {
      this.capability = capability;
    }
  }
}

function unwrapOutcome(outcome) {
  if (!outcome || typeof outcome !== "object") {
    throw new PklError("Malformed native outcome from pkl-napi.", "evaluation");
  }
  if (!outcome.ok) {
    throw new PklError(
      outcome.message ?? "Unknown Pkl error",
      outcome.kind ?? "evaluation",
      outcome.capability,
    );
  }
  return outcome.value;
}

function capabilities() {
  return {
    vfs: false,
    asyncModuleLoader: true,
    asyncResourceLoader: true,
    nativeFs: true,
    nativeHttp: true,
    externalReaders: true,
    modulePathJar: true,
    projectResolution: true,
    packageCache: true,
    formatter: true,
    repl: true,
    schema: true,
    analyzeImports: true,
    bigint64: true,
    uint8ArrayBytes: true,
    clock64Bit: true,
    platform: process.platform,
    runtime: "napi-node",
    arch: process.arch,
  };
}

class ModuleSource {
  constructor(uri, contents = undefined) {
    if (typeof uri !== "string" || uri.length === 0) {
      throw new PklError("ModuleSource uri must be a non-empty string.", "invalid-argument");
    }
    if (contents !== undefined && typeof contents !== "string") {
      throw new PklError("ModuleSource contents must be a string or undefined.", "invalid-argument");
    }
    this.uri = uri;
    if (contents !== undefined) {
      this.contents = contents;
    }
    Object.freeze(this);
  }

  static text(text, uri = "repl:text") {
    if (typeof text !== "string") {
      throw new PklError("ModuleSource.text requires a string source.", "invalid-argument");
    }
    if (typeof uri !== "string" || uri.length === 0) {
      throw new PklError("ModuleSource.text uri must be a non-empty string.", "invalid-argument");
    }
    return new ModuleSource(uri, text);
  }

  static uri(uri) {
    if (typeof uri !== "string" || uri.length === 0) {
      throw new PklError("ModuleSource.uri requires a non-empty string.", "invalid-argument");
    }
    return new ModuleSource(uri, undefined);
  }

  static path(fsPath) {
    if (typeof fsPath !== "string" || fsPath.length === 0) {
      throw new PklError("ModuleSource.path requires a non-empty string path.", "invalid-argument");
    }
    const uri = unwrapOutcome(native.productPathToFileUri(fsPath));
    return new ModuleSource(uri, undefined);
  }

  static modulePath(modulePath) {
    if (typeof modulePath !== "string" || modulePath.length === 0) {
      throw new PklError(
        "ModuleSource.modulePath requires a non-empty string path.",
        "invalid-argument",
      );
    }
    const normalized = modulePath.startsWith("modulepath:")
      ? modulePath.slice("modulepath:".length)
      : modulePath;
    const uri = normalized.startsWith("/")
      ? `modulepath:${normalized}`
      : `modulepath:/${normalized}`;
    return new ModuleSource(uri, undefined);
  }
}

function normalizeSource(source) {
  if (source instanceof ModuleSource) {
    return { uri: source.uri, contents: source.contents };
  }
  if (source && typeof source === "object" && typeof source.uri === "string" && source.uri.length > 0) {
    if (source.contents !== undefined && typeof source.contents !== "string") {
      throw new PklError("ModuleSource.contents must be a string.", "invalid-argument");
    }
    return { uri: source.uri, contents: source.contents };
  }
  throw new PklError("Expected a ModuleSource instance.", "invalid-argument");
}

class PklDuration {
  constructor(value, unit) {
    this.value = value;
    this.unit = unit;
  }
}

class PklDataSize {
  constructor(value, unit) {
    this.value = value;
    this.unit = unit;
  }
}

class PklPair {
  constructor(first, second) {
    this.first = first;
    this.second = second;
  }
}

class PklRegex {
  constructor(pattern) {
    this.pattern = pattern;
  }
}

const SYM_ENTRIES = Symbol("pklEntries");
const SYM_ELEMENTS = Symbol("pklElements");

class PklObject {
  constructor(className, moduleUri, properties = {}, entries = undefined, elements = undefined) {
    this.className = className;
    this.moduleUri = moduleUri;
    this.properties = properties;
    if (entries !== undefined) {
      if (entries instanceof Map) {
        this[SYM_ENTRIES] = entries;
      } else if (entries !== null && typeof entries[Symbol.iterator] === "function") {
        this[SYM_ENTRIES] = new Map(entries);
      } else {
        throw new PklError(
          "PklObject entries must be a Map or iterable of [key, value] pairs",
          "invalid-argument",
        );
      }
    }
    if (elements !== undefined) {
      if (Array.isArray(elements)) {
        this[SYM_ELEMENTS] = elements;
      } else if (elements !== null && typeof elements[Symbol.iterator] === "function") {
        this[SYM_ELEMENTS] = Array.from(elements);
      } else {
        throw new PklError("PklObject elements must be an Array or iterable", "invalid-argument");
      }
    }
  }

  get entries() {
    let m = this[SYM_ENTRIES];
    if (m === undefined) {
      m = new Map();
      if (Object.isExtensible(this)) {
        this[SYM_ENTRIES] = m;
      }
    }
    return m;
  }

  set entries(val) {
    if (!(val instanceof Map)) {
      throw new PklError("PklObject.entries must be a Map", "invalid-argument");
    }
    this[SYM_ENTRIES] = val;
  }

  get elements() {
    let a = this[SYM_ELEMENTS];
    if (a === undefined) {
      a = [];
      if (Object.isExtensible(this)) {
        this[SYM_ELEMENTS] = a;
      }
    }
    return a;
  }

  set elements(val) {
    if (!Array.isArray(val)) {
      throw new PklError("PklObject.elements must be an Array", "invalid-argument");
    }
    this[SYM_ELEMENTS] = val;
  }

  toJSON() {
    const rawEntries = this[SYM_ENTRIES];
    const rawElements = this[SYM_ELEMENTS];
    return {
      className: this.className,
      moduleUri: this.moduleUri,
      properties: this.properties,
      entries: rawEntries !== undefined ? Array.from(rawEntries.entries()) : [],
      elements: rawElements !== undefined ? rawElements : [],
    };
  }

  static _peekEntries(obj) {
    const m = obj[SYM_ENTRIES];
    return m === undefined ? null : m;
  }

  static _peekElements(obj) {
    const a = obj[SYM_ELEMENTS];
    return a === undefined ? null : a;
  }
}

class PklClass {
  constructor(name, moduleUri) {
    this.name = name;
    this.moduleUri = moduleUri;
  }
}

class PklTypeAlias {
  constructor(name, moduleUri) {
    this.name = name;
    this.moduleUri = moduleUri;
  }
}

class PklIntSeq {
  constructor(start, end, step) {
    if (typeof start !== "bigint" || typeof end !== "bigint" || typeof step !== "bigint") {
      throw new PklError(
        "PklIntSeq start, end, and step must be BigInt values",
        "invalid-argument",
      );
    }
    this.start = start;
    this.end = end;
    this.step = step;
  }
}

class PklFunction {}

class PklReference {
  constructor(domain, data, path = []) {
    this.domain = domain;
    this.data = data;
    if (Array.isArray(path)) {
      this.path = path;
    } else if (path !== null && path !== undefined && typeof path[Symbol.iterator] === "function") {
      this.path = Array.from(path);
    } else {
      throw new PklError("PklReference path must be an Array or iterable", "invalid-argument");
    }
  }
}

function definePropSafe(obj, key, value) {
  Object.defineProperty(obj, key, {
    value,
    enumerable: true,
    writable: true,
    configurable: true,
  });
}

const MAX_HYDRATE_DEPTH = 256;
const MAX_DEHYDRATE_DEPTH = 128;

function hydrateValue(raw, depth = 0) {
  if (depth > MAX_HYDRATE_DEPTH) {
    throw new PklError("Maximum value nesting depth exceeded.", "decode");
  }
  if (
    raw === null ||
    raw === undefined ||
    typeof raw === "boolean" ||
    typeof raw === "number" ||
    typeof raw === "bigint" ||
    typeof raw === "string"
  ) {
    return raw;
  }
  if (raw instanceof Uint8Array) {
    return raw;
  }
  const nextDepth = depth + 1;
  if (Array.isArray(raw)) {
    const out = new Array(raw.length);
    for (let i = 0; i < raw.length; i += 1) {
      out[i] = hydrateValue(raw[i], nextDepth);
    }
    return out;
  }
  if (typeof raw === "object" && typeof raw.__pklTag === "string") {
    switch (raw.__pklTag) {
      case "set": {
        const set = new Set();
        for (const item of raw.items) {
          set.add(hydrateValue(item, nextDepth));
        }
        return set;
      }
      case "map": {
        const map = new Map();
        for (const [k, v] of raw.entries) {
          map.set(hydrateValue(k, nextDepth), hydrateValue(v, nextDepth));
        }
        return map;
      }
      case "duration":
        return new PklDuration(raw.value, raw.unit);
      case "dataSize":
        return new PklDataSize(raw.value, raw.unit);
      case "regex":
        return new PklRegex(raw.pattern);
      case "pair":
        return new PklPair(hydrateValue(raw.first, nextDepth), hydrateValue(raw.second, nextDepth));
      case "object": {
        const properties = {};
        for (const [k, v] of raw.properties) {
          definePropSafe(properties, k, hydrateValue(v, nextDepth));
        }
        const entries = new Map();
        for (const [k, v] of raw.entries) {
          entries.set(hydrateValue(k, nextDepth), hydrateValue(v, nextDepth));
        }
        const elements = raw.elements.map((item) => hydrateValue(item, nextDepth));
        return new PklObject(raw.className, raw.moduleUri, properties, entries, elements);
      }
      case "class":
        return new PklClass(raw.name, raw.moduleUri);
      case "typeAlias":
        return new PklTypeAlias(raw.name, raw.moduleUri);
      case "intSeq":
        return new PklIntSeq(raw.start, raw.end, raw.step);
      case "function":
        return new PklFunction();
      case "reference":
        return new PklReference(
          hydrateValue(raw.domain, nextDepth),
          hydrateValue(raw.data, nextDepth),
          raw.path.map((item) => hydrateValue(item, nextDepth)),
        );
      default:
        throw new PklError(`Unknown Pkl tag: ${raw.__pklTag}`, "decode");
    }
  }
  return raw;
}

function hydrateSchema(schema) {
  if (!schema || typeof schema !== "object") return schema;
  const hydrateAnnList = (list) => list.map((item) => hydrateValue(item, 0));
  if (Array.isArray(schema.annotations)) {
    schema.annotations = hydrateAnnList(schema.annotations);
  }
  if (schema.supermodule) {
    hydrateSchema(schema.supermodule);
  }
  const hydrateClass = (cls) => {
    if (!cls) return;
    if (Array.isArray(cls.annotations)) {
      cls.annotations = hydrateAnnList(cls.annotations);
    }
    for (const mapName of ["properties", "allProperties", "methods", "allMethods"]) {
      const m = cls[mapName];
      if (m && typeof m === "object") {
        for (const member of Object.values(m)) {
          if (member && Array.isArray(member.annotations)) {
            member.annotations = hydrateAnnList(member.annotations);
          }
        }
      }
    }
  };
  hydrateClass(schema.moduleClass);
  for (const mapName of ["classes", "allClasses"]) {
    const m = schema[mapName];
    if (m && typeof m === "object") {
      for (const cls of Object.values(m)) {
        hydrateClass(cls);
      }
    }
  }
  for (const mapName of ["typeAliases", "allTypeAliases"]) {
    const m = schema[mapName];
    if (m && typeof m === "object") {
      for (const alias of Object.values(m)) {
        if (alias && Array.isArray(alias.annotations)) {
          alias.annotations = hydrateAnnList(alias.annotations);
        }
      }
    }
  }
  return schema;
}

function dehydrateValue(val, depth = 0, seen = null) {
  if (depth > MAX_DEHYDRATE_DEPTH) {
    throw new PklError("Maximum value nesting depth exceeded.", "invalid-argument");
  }
  if (val === null) return null;
  if (typeof val === "boolean" || typeof val === "number" || typeof val === "string") {
    return val;
  }
  if (typeof val === "bigint") {
    if (val < MIN_I64 || val > MAX_I64) {
      throw new PklError(
        `BigInt ${val} is outside signed 64-bit integer range (${MIN_I64}..=${MAX_I64}).`,
        "invalid-argument",
      );
    }
    return val;
  }
  if (val instanceof Uint8Array) {
    return new Uint8Array(val.buffer, val.byteOffset, val.byteLength);
  }
  if (val instanceof PklDuration) {
    return { __pklTag: "duration", value: val.value, unit: val.unit };
  }
  if (val instanceof PklDataSize) {
    return { __pklTag: "dataSize", value: val.value, unit: val.unit };
  }
  if (val instanceof PklRegex) {
    return { __pklTag: "regex", pattern: val.pattern };
  }
  if (val instanceof PklClass) {
    return { __pklTag: "class", name: val.name, moduleUri: val.moduleUri };
  }
  if (val instanceof PklTypeAlias) {
    return { __pklTag: "typeAlias", name: val.name, moduleUri: val.moduleUri };
  }
  if (val instanceof PklIntSeq) {
    return {
      __pklTag: "intSeq",
      start: dehydrateValue(val.start, depth + 1, seen),
      end: dehydrateValue(val.end, depth + 1, seen),
      step: dehydrateValue(val.step, depth + 1, seen),
    };
  }
  if (val instanceof PklFunction) {
    return { __pklTag: "function" };
  }
  if (typeof val === "object") {
    const active = seen || new Set();
    if (active.has(val)) {
      throw new PklError(
        "Circular reference detected during Pkl value conversion.",
        "invalid-argument",
      );
    }
    active.add(val);
    const nextDepth = depth + 1;
    try {
      if (Array.isArray(val)) {
        const out = new Array(val.length);
        for (let i = 0; i < val.length; i += 1) {
          out[i] = dehydrateValue(val[i], nextDepth, active);
        }
        return out;
      }
      if (val instanceof Set) {
        const items = [];
        for (const item of val) {
          items.push(dehydrateValue(item, nextDepth, active));
        }
        return { __pklTag: "set", items };
      }
      if (val instanceof Map) {
        const entries = [];
        for (const [k, v] of val.entries()) {
          entries.push([
            dehydrateValue(k, nextDepth, active),
            dehydrateValue(v, nextDepth, active),
          ]);
        }
        return { __pklTag: "map", entries };
      }
      if (val instanceof PklPair) {
        return {
          __pklTag: "pair",
          first: dehydrateValue(val.first, nextDepth, active),
          second: dehydrateValue(val.second, nextDepth, active),
        };
      }
      if (val instanceof PklObject) {
        const properties = Object.entries(val.properties).map(([k, v]) => [
          k,
          dehydrateValue(v, nextDepth, active),
        ]);
        const rawEntries = PklObject._peekEntries(val);
        const entries = rawEntries
          ? Array.from(rawEntries.entries(), ([k, v]) => [
              dehydrateValue(k, nextDepth, active),
              dehydrateValue(v, nextDepth, active),
            ])
          : [];
        const rawElements = PklObject._peekElements(val);
        const elements = rawElements
          ? rawElements.map((item) => dehydrateValue(item, nextDepth, active))
          : [];
        return {
          __pklTag: "object",
          className: val.className,
          moduleUri: val.moduleUri,
          properties,
          entries,
          elements,
        };
      }
      if (val instanceof PklReference) {
        return {
          __pklTag: "reference",
          domain: dehydrateValue(val.domain, nextDepth, active),
          data: dehydrateValue(val.data, nextDepth, active),
          path: val.path.map((item) => dehydrateValue(item, nextDepth, active)),
        };
      }
      const properties = Object.entries(val).map(([k, v]) => [
        k,
        dehydrateValue(v, nextDepth, active),
      ]);
      return {
        __pklTag: "object",
        className: "Dynamic",
        moduleUri: "pkl:base",
        properties,
        entries: [],
        elements: [],
      };
    } finally {
      active.delete(val);
    }
  }
  throw new PklError(`Unsupported JS value type for Pkl conversion: ${typeof val}`, "invalid-argument");
}

function parseTimeoutMs(value) {
  if (value === undefined || value === null) return undefined;
  if (typeof value === "bigint") {
    if (value < 0n || value > MAX_U64) {
      throw new PklError(
        `timeoutMs must be an unsigned 64-bit integer (0..=${MAX_U64}), got ${value}.`,
        "invalid-argument",
      );
    }
    return value;
  }
  if (typeof value === "number") {
    if (!Number.isFinite(value) || !Number.isInteger(value) || !Number.isSafeInteger(value) || value < 0) {
      throw new PklError(
        `timeoutMs must be a non-negative safe integer or unsigned 64-bit BigInt, got ${value}.`,
        "invalid-argument",
      );
    }
    return BigInt(value);
  }
  throw new PklError(
    `timeoutMs must be a number or bigint, got ${typeof value}.`,
    "invalid-argument",
  );
}

function toKeyValueList(input, fieldName) {
  if (input === undefined || input === null) return undefined;
  const out = [];
  if (input instanceof Map) {
    for (const [k, v] of input.entries()) {
      if (v === undefined) continue;
      out.push({ key: String(k), value: String(v) });
    }
    return out;
  }
  if (typeof input === "object" && !Array.isArray(input)) {
    for (const [k, v] of Object.entries(input)) {
      if (v === undefined) continue;
      out.push({ key: k, value: String(v) });
    }
    return out;
  }
  throw new PklError(`${fieldName} must be an object or Map.`, "invalid-argument");
}

function decodeU16(arr) {
  if (!arr || arr.length === 0) return "";
  const CHUNK = 8192;
  if (arr.length <= CHUNK) {
    return String.fromCharCode(...arr);
  }
  let out = "";
  for (let i = 0; i < arr.length; i += CHUNK) {
    out += String.fromCharCode(...arr.subarray(i, Math.min(i + CHUNK, arr.length)));
  }
  return out;
}

function decodeBridgeFrame(frame) {
  if (!frame) return undefined;
  return {
    moduleUri: decodeU16(frame.moduleUriU16),
    memberName: frame.memberNameU16 ? decodeU16(frame.memberNameU16) : null,
    sourceLines: (frame.sourceLinesU16 || []).map(decodeU16),
    startLine: frame.startLine,
    startColumn: frame.startColumn,
    endLine: frame.endLine,
    endColumn: frame.endColumn,
  };
}

function normalizeColorOption(color) {
  if (color === undefined || color === null) return undefined;
  if (typeof color === "boolean") return color ? "always" : "never";
  if (typeof color === "string") {
    const lower = color.toLowerCase();
    if (lower === "never" || lower === "auto" || lower === "always") {
      return lower;
    }
  }
  throw new PklError(
    `Invalid color option "${color}". Expected boolean or "never" | "auto" | "always".`,
    "invalid-argument",
  );
}

function buildNativeOptions(options = {}) {
  if (options !== undefined && options !== null && typeof options !== "object") {
    throw new PklError("EvaluatorOptions must be an object.", "invalid-argument");
  }
  const opts = options || {};
  const nativeOpts = {};

  if (opts.allowedModules !== undefined) {
    if (!Array.isArray(opts.allowedModules)) {
      throw new PklError("allowedModules must be an array of strings.", "invalid-argument");
    }
    nativeOpts.allowedModules = opts.allowedModules.map(String);
  }
  if (opts.allowedResources !== undefined) {
    if (!Array.isArray(opts.allowedResources)) {
      throw new PklError("allowedResources must be an array of strings.", "invalid-argument");
    }
    nativeOpts.allowedResources = opts.allowedResources.map(String);
  }
  if (opts.rootDir !== undefined && opts.rootDir !== null) {
    nativeOpts.rootDir = String(opts.rootDir);
  }
  if (opts.workingDir !== undefined && opts.workingDir !== null) {
    nativeOpts.workingDir = String(opts.workingDir);
  }
  if (opts.modulePaths !== undefined) {
    if (!Array.isArray(opts.modulePaths)) {
      throw new PklError("modulePaths must be an array of paths.", "invalid-argument");
    }
    nativeOpts.modulePaths = opts.modulePaths.map(String);
  }
  if (opts.properties !== undefined) {
    nativeOpts.properties = toKeyValueList(opts.properties, "properties");
  }
  if (opts.env !== undefined) {
    nativeOpts.env = toKeyValueList(opts.env, "env");
  } else if (opts.project === undefined && opts.projectDir === undefined) {
    // Default to current Node process.env when neither explicit env nor project overrides it.
    nativeOpts.env = toKeyValueList(process.env, "env");
  }
  if (opts.outputFormat !== undefined && opts.outputFormat !== null) {
    nativeOpts.outputFormat = String(opts.outputFormat);
  }
  if (opts.traceMode !== undefined && opts.traceMode !== null) {
    if (opts.traceMode !== "compact" && opts.traceMode !== "pretty") {
      throw new PklError(
        `Invalid traceMode "${opts.traceMode}". Expected "compact" or "pretty".`,
        "invalid-argument",
      );
    }
    nativeOpts.traceMode = opts.traceMode;
  }
  if (opts.powerAssertions !== undefined) {
    nativeOpts.powerAssertions = Boolean(opts.powerAssertions);
  }
  const color = normalizeColorOption(opts.color);
  if (color !== undefined) {
    nativeOpts.color = color;
  }
  const timeoutMs = parseTimeoutMs(opts.timeoutMs);
  if (timeoutMs !== undefined) {
    nativeOpts.timeoutMs = timeoutMs;
  }
  if (opts.noCache === true || opts.cacheDir === null) {
    nativeOpts.noCache = true;
  } else if (opts.cacheDir !== undefined) {
    const cacheDirStr = String(opts.cacheDir);
    if (cacheDirStr.length === 0) {
      throw new PklError("cacheDir must not be an empty string.", "configuration");
    }
    nativeOpts.cacheDir = cacheDirStr;
  }
  if (opts.projectDir !== undefined && opts.projectDir !== null) {
    nativeOpts.projectDir = String(opts.projectDir);
  }
  if (opts.testMode !== undefined) {
    nativeOpts.testMode = Boolean(opts.testMode);
  }

  if (opts.http !== undefined && opts.http !== null) {
    const http = opts.http;
    const nativeHttp = {};
    const certFiles = [];
    const certPems = [];
    if (Array.isArray(http.caCertificates)) {
      for (const cert of http.caCertificates) {
        if (cert instanceof Uint8Array) {
          certPems.push(new Uint8Array(cert.buffer, cert.byteOffset, cert.byteLength));
        } else if (typeof cert === "string") {
          if (cert.includes("-----BEGIN")) {
            certPems.push(Buffer.from(cert, "utf8"));
          } else {
            certFiles.push(cert);
          }
        } else {
          throw new PklError(
            "http.caCertificates entries must be file paths, PEM strings, or Uint8Array.",
            "invalid-argument",
          );
        }
      }
    }
    if (Array.isArray(http.caCertificateFiles)) {
      for (const filePath of http.caCertificateFiles) {
        if (typeof filePath !== "string") {
          throw new PklError(
            "http.caCertificateFiles entries must be file path strings.",
            "invalid-argument",
          );
        }
        certFiles.push(filePath);
      }
    }
    if (Array.isArray(http.caCertificatePems)) {
      for (const pem of http.caCertificatePems) {
        if (pem instanceof Uint8Array) {
          certPems.push(new Uint8Array(pem.buffer, pem.byteOffset, pem.byteLength));
        } else if (typeof pem === "string") {
          certPems.push(Buffer.from(pem, "utf8"));
        } else {
          throw new PklError(
            "http.caCertificatePems entries must be PEM strings or Uint8Array.",
            "invalid-argument",
          );
        }
      }
    }
    if (certFiles.length > 0) nativeHttp.caCertificateFiles = certFiles;
    if (certPems.length > 0) nativeHttp.caCertificatePems = certPems;
    if (http.proxy !== undefined && http.proxy !== null) {
      if (http.proxy.address !== undefined && http.proxy.address !== null) {
        nativeHttp.proxyAddress = String(http.proxy.address);
      }
      if (Array.isArray(http.proxy.noProxy)) {
        nativeHttp.noProxy = http.proxy.noProxy.map(String);
      }
    }
    if (http.rewrites !== undefined && http.rewrites !== null) {
      nativeHttp.rewrites = toKeyValueList(http.rewrites, "http.rewrites");
    }
    if (http.headers !== undefined && http.headers !== null) {
      const entries = [];
      for (const [urlPattern, hdrMap] of Object.entries(http.headers)) {
        if (!hdrMap || typeof hdrMap !== "object") continue;
        for (const [name, value] of Object.entries(hdrMap)) {
          entries.push({ urlPattern, name, value: String(value) });
        }
      }
      nativeHttp.headers = entries;
    }
    if (http.testPort !== undefined && http.testPort !== null) {
      const port = Number(http.testPort);
      if (!Number.isInteger(port) || port < 0 || port > 65535) {
        throw new PklError(`Invalid http.testPort \`${http.testPort}\`.`, "invalid-argument");
      }
      nativeHttp.testPort = port;
    }
    nativeOpts.http = nativeHttp;
  }

  if (opts.externalModuleReaders && typeof opts.externalModuleReaders === "object") {
    nativeOpts.externalModuleReaders = Object.entries(opts.externalModuleReaders).map(
      ([scheme, cfg]) => {
        if (!cfg || typeof cfg !== "object" || typeof cfg.executable !== "string" || !cfg.executable) {
          throw new PklError(
            `externalModuleReaders[\`${scheme}\`] must be an object with a non-empty string executable.`,
            "invalid-argument",
          );
        }
        return {
          scheme: scheme.replace(/:$/, ""),
          executable: cfg.executable,
          arguments: Array.isArray(cfg.arguments) ? cfg.arguments.map(String) : [],
        };
      },
    );
  }
  if (opts.externalResourceReaders && typeof opts.externalResourceReaders === "object") {
    nativeOpts.externalResourceReaders = Object.entries(opts.externalResourceReaders).map(
      ([scheme, cfg]) => {
        if (!cfg || typeof cfg !== "object" || typeof cfg.executable !== "string" || !cfg.executable) {
          throw new PklError(
            `externalResourceReaders[\`${scheme}\`] must be an object with a non-empty string executable.`,
            "invalid-argument",
          );
        }
        return {
          scheme: scheme.replace(/:$/, ""),
          executable: cfg.executable,
          arguments: Array.isArray(cfg.arguments) ? cfg.arguments.map(String) : [],
        };
      },
    );
  }

  const moduleReaders = Array.isArray(opts.moduleReaders) ? opts.moduleReaders : [];
  if (moduleReaders.length > 0) {
    nativeOpts.moduleReaders = moduleReaders.map((r, index) => {
      if (!r || typeof r.scheme !== "string" || typeof r.read !== "function") {
        throw new PklError(
          `moduleReaders[${index}] must have string scheme and read() function.`,
          "invalid-argument",
        );
      }
      return {
        index,
        scheme: r.scheme.replace(/:$/, ""),
        isLocal: Boolean(r.isLocal),
        isGlobbable: Boolean(r.isGlobbable),
        hasHierarchicalUris: Boolean(r.hasHierarchicalUris),
        hasFragmentPaths: Boolean(r.hasFragmentPaths),
        isCached: r.isCached === undefined ? true : Boolean(r.isCached),
        hasHasElement: typeof r.hasElement === "function",
        hasListElements: typeof r.listElements === "function",
      };
    });
  }

  const resourceReaders = Array.isArray(opts.resourceReaders) ? opts.resourceReaders : [];
  if (resourceReaders.length > 0) {
    nativeOpts.resourceReaders = resourceReaders.map((r, index) => {
      if (!r || typeof r.scheme !== "string" || typeof r.read !== "function") {
        throw new PklError(
          `resourceReaders[${index}] must have string scheme and read() function.`,
          "invalid-argument",
        );
      }
      return {
        index,
        scheme: r.scheme.replace(/:$/, ""),
        isGlobbable: Boolean(r.isGlobbable),
        hasHierarchicalUris: Boolean(r.hasHierarchicalUris),
        hasHasElement: typeof r.hasElement === "function",
        hasListElements: typeof r.listElements === "function",
      };
    });
  }

  const logger = opts.logger || null;
  if (logger !== null) {
    nativeOpts.hasCustomLogger = true;
    nativeOpts.hasLoggerTrace = typeof logger.trace === "function";
    nativeOpts.hasLoggerWarn = typeof logger.warn === "function";
  }

  const frameTransformer = typeof opts.frameTransformer === "function" ? opts.frameTransformer : null;
  if (frameTransformer) {
    nativeOpts.hasFrameTransformer = true;
  }

  const securityManager = opts.securityManager || null;
  if (securityManager) {
    nativeOpts.hasSecurityResolveModule = typeof securityManager.checkResolveModule === "function";
    nativeOpts.hasSecurityImportModule = typeof securityManager.checkImportModule === "function";
    nativeOpts.hasSecurityReadResource = typeof securityManager.checkReadResource === "function";
    nativeOpts.hasSecurityResolveResource =
      typeof securityManager.checkResolveResource === "function";
  }

  const hasCallbacks = Boolean(
    logger ||
      frameTransformer ||
      (securityManager &&
        (nativeOpts.hasSecurityResolveModule ||
          nativeOpts.hasSecurityImportModule ||
          nativeOpts.hasSecurityReadResource ||
          nativeOpts.hasSecurityResolveResource)) ||
      moduleReaders.length > 0 ||
      resourceReaders.length > 0,
  );

  let nativeProject = undefined;
  if (opts.project !== undefined && opts.project !== null) {
    if (opts.project instanceof Project && opts.project._native) {
      nativeProject = opts.project._native;
    } else {
      throw new PklError("options.project must be a Project instance.", "invalid-argument");
    }
  }

  let bridgeTarget = null;
  const setBridgeTarget = (target) => {
    bridgeTarget = target;
  };

  const safeErrMsg = (err) => {
    try {
      if (err instanceof Error && typeof err.message === "string") return err.message;
      return String(err);
    } catch {
      return "Unknown callback error";
    }
  };

  const bridgeCallback = hasCallbacks
    ? (req) => {
        void (async () => {
          const target = bridgeTarget;
          if (!target) return;
          try {
            const payload = await dispatchBridgeRequest(req, {
              logger,
              frameTransformer,
              securityManager,
              moduleReaders,
              resourceReaders,
            });
            try {
              target.completeBridgeCallback(req.id, { ok: true, ...payload });
            } catch (marshalErr) {
              try {
                target.completeBridgeCallback(req.id, {
                  ok: false,
                  errorKind: "evaluation",
                  errorMessage: safeErrMsg(marshalErr),
                });
              } catch {
                // Target may have been closed concurrently
              }
            }
          } catch (err) {
            const isSecurity = err instanceof PklError && err.kind === "security";
            const isIo = err instanceof PklError && err.kind === "io";
            const msg = safeErrMsg(err);
            try {
              target.completeBridgeCallback(req.id, {
                ok: false,
                errorKind: isSecurity ? "security" : isIo ? "io" : "evaluation",
                errorMessage: msg,
              });
            } catch {
              // Target may have been closed concurrently
            }
          }
        })();
      }
    : undefined;

  return {
    nativeOpts,
    nativeProject,
    bridgeCallback,
    setBridgeTarget,
    signal: opts.signal,
  };
}

async function dispatchBridgeRequest(req, hooks) {
  switch (req.op) {
    case "log": {
      const msg = decodeU16(req.messageU16);
      const frame = decodeBridgeFrame(req.frame);
      if (req.level === "trace" && hooks.logger && typeof hooks.logger.trace === "function") {
        await hooks.logger.trace(msg, frame);
      } else if (req.level === "warn" && hooks.logger && typeof hooks.logger.warn === "function") {
        await hooks.logger.warn(msg, frame);
      }
      return {};
    }
    case "transformFrame": {
      const frame = decodeBridgeFrame(req.frame);
      const transformed = await hooks.frameTransformer(frame);
      if (!transformed || typeof transformed !== "object") {
        return {};
      }
      const resolvedMemberName =
        transformed.memberName !== undefined ? transformed.memberName : frame.memberName;
      return {
        frame: {
          moduleUri: String(transformed.moduleUri ?? frame.moduleUri),
          memberName:
            resolvedMemberName === null || resolvedMemberName === undefined
              ? undefined
              : String(resolvedMemberName),
          sourceLines: Array.isArray(transformed.sourceLines)
            ? transformed.sourceLines.map(String)
            : frame.sourceLines,
          startLine: Number(transformed.startLine ?? frame.startLine),
          startColumn: Number(transformed.startColumn ?? frame.startColumn),
          endLine: Number(transformed.endLine ?? frame.endLine),
          endColumn: Number(transformed.endColumn ?? frame.endColumn),
        },
      };
    }
    case "checkResolveModule": {
      await hooks.securityManager.checkResolveModule(decodeU16(req.uriU16));
      return {};
    }
    case "checkImportModule": {
      await hooks.securityManager.checkImportModule(
        decodeU16(req.uriU16),
        decodeU16(req.uri2U16),
      );
      return {};
    }
    case "checkReadResource": {
      await hooks.securityManager.checkReadResource(decodeU16(req.uriU16));
      return {};
    }
    case "checkResolveResource": {
      await hooks.securityManager.checkResolveResource(decodeU16(req.uriU16));
      return {};
    }
    case "moduleRead": {
      const reader = hooks.moduleReaders[req.readerIndex];
      const text = await reader.read(decodeU16(req.uriU16));
      if (text === null || text === undefined) {
        return { text: undefined };
      }
      if (text instanceof Uint8Array) {
        return { text: FAST_UTF8_DECODER.decode(text) };
      }
      return { text: String(text) };
    }
    case "moduleHasElement": {
      const reader = hooks.moduleReaders[req.readerIndex];
      const exists = await reader.hasElement(decodeU16(req.uriU16));
      return { boolValue: Boolean(exists) };
    }
    case "moduleListElements": {
      const reader = hooks.moduleReaders[req.readerIndex];
      const elements = await reader.listElements(decodeU16(req.uriU16));
      return {
        elements: Array.isArray(elements)
          ? elements.map((el) => ({
              name: String(el.name),
              isDirectory: Boolean(el.isDirectory),
            }))
          : [],
      };
    }
    case "resourceRead": {
      const reader = hooks.resourceReaders[req.readerIndex];
      const value = await reader.read(decodeU16(req.uriU16));
      if (value === null || value === undefined) {
        return { missing: true };
      }
      if (value instanceof Uint8Array) {
        return { bytes: new Uint8Array(value.buffer, value.byteOffset, value.byteLength) };
      }
      if (typeof value === "string") {
        return { text: value };
      }
      if (typeof value === "object" && value.bytes instanceof Uint8Array) {
        return {
          bytes: new Uint8Array(value.bytes.buffer, value.bytes.byteOffset, value.bytes.byteLength),
        };
      }
      if (typeof value === "object" && typeof value.text === "string") {
        return { text: value.text };
      }
      throw new PklError(
        `ResourceReader.read must return Uint8Array, string, null, or undefined.`,
        "invalid-argument",
      );
    }
    case "resourceHasElement": {
      const reader = hooks.resourceReaders[req.readerIndex];
      const exists = await reader.hasElement(decodeU16(req.uriU16));
      return { boolValue: Boolean(exists) };
    }
    case "resourceListElements": {
      const reader = hooks.resourceReaders[req.readerIndex];
      const elements = await reader.listElements(decodeU16(req.uriU16));
      return {
        elements: Array.isArray(elements)
          ? elements.map((el) => ({
              name: String(el.name),
              isDirectory: Boolean(el.isDirectory),
            }))
          : [],
      };
    }
    default:
      throw new PklError(`Unknown bridge callback op: ${req.op}`, "evaluation");
  }
}

class Project {
  constructor(nativeProject) {
    this._native = nativeProject;
    const info = nativeProject.info();
    this.projectDir = info.projectDir;
    this.projectFileUri = info.projectFileUri;
    this.projectBaseUri = info.projectBaseUri;
    this.package = info.package;
    this.evaluatorSettings = info.evaluatorSettings;
    this.tests = info.tests;
    Object.freeze(this);
  }

  static async load(dirOrFile, options = undefined) {
    if (typeof dirOrFile !== "string" || dirOrFile.length === 0) {
      throw new PklError("Project.load requires a directory or file path.", "invalid-argument");
    }
    const env = options?.env !== undefined ? toKeyValueList(options.env, "env") : undefined;
    const props =
      options?.properties !== undefined
        ? toKeyValueList(options.properties, "properties")
        : undefined;
    const outcome = await native.NativeProject.load(dirOrFile, env, props);
    return new Project(unwrapOutcome(outcome));
  }

  static loadSync(dirOrFile, options = undefined) {
    if (typeof dirOrFile !== "string" || dirOrFile.length === 0) {
      throw new PklError("Project.loadSync requires a directory or file path.", "invalid-argument");
    }
    const env = options?.env !== undefined ? toKeyValueList(options.env, "env") : undefined;
    const props =
      options?.properties !== undefined
        ? toKeyValueList(options.properties, "properties")
        : undefined;
    const outcome = native.NativeProject.loadSync(dirOrFile, env, props);
    return new Project(unwrapOutcome(outcome));
  }
}

class Evaluator {
  constructor(nativeEval, signal = undefined, clearBridge = null) {
    this._native = nativeEval;
    this._closed = false;
    this._closePromise = null;
    this._nextCallId = 1n;
    this._pendingFastContinue = 0;
    this._colCache = { ab: null, base: -1, len: -1, gen: 0, hdr: null, rootFn: null };
    this._colAlignedBuf = null;
    this._fastUriIds = new Map();
    this._fastExprIds = new Map();
    this._clearBridge = clearBridge;
    this._signal = signal || null;
    this._onAbort = null;
    if (this._signal && !this._signal.aborted) {
      this._onAbort = () => {
        this.cancel();
      };
      this._signal.addEventListener("abort", this._onAbort, { once: true });
    }
  }

  get isClosed() {
    return this._closed || this._native.isClosed;
  }

  cancel() {
    if (!this._closed) {
      this._native.cancel();
    }
  }

  close() {
    if (this._closed) {
      return this._closePromise || Promise.resolve();
    }
    this._closed = true;
    this._colCache = null;
    this._colAlignedBuf = null;
    this._fastUriIds = null;
    this._fastExprIds = null;
    if (this._clearBridge) {
      this._clearBridge();
      this._clearBridge = null;
    }
    if (this._signal && this._onAbort) {
      this._signal.removeEventListener("abort", this._onAbort);
      this._onAbort = null;
    }
    const closedImmediately = this._native.closeNow();
    if (closedImmediately) {
      this._closePromise = Promise.resolve();
      return this._closePromise;
    }
    this._closePromise = this._native.closeAsync();
    return this._closePromise;
  }

  async _continueFastAsync(binary, callOptions) {
    this._pendingFastContinue += 1;
    let invoked = false;
    try {
      return await this._runAsync(callOptions, (t, id) => {
        invoked = true;
        return this._native.continuePendingFast(binary, t, id);
      });
    } finally {
      if (!invoked && typeof this._native?.abortPendingFast === "function") {
        try {
          this._native.abortPendingFast();
        } catch {
          // Ignore if already closed
        }
      }
      this._pendingFastContinue -= 1;
    }
  }

  async _runAsync(callOptions, invoke) {
    if (this.isClosed) {
      throw new PklError("Evaluator has been closed.", "closed");
    }
    const callSignal = callOptions?.signal;
    if (this._signal?.aborted || callSignal?.aborted) {
      throw new PklError("Evaluation was cancelled.", "cancelled");
    }
    const timeoutMs = parseTimeoutMs(callOptions?.timeoutMs);
    const callId = this._nextCallId++;
    let onCallAbort = null;
    if (callSignal) {
      onCallAbort = () => {
        this._native.cancelCall(callId);
      };
      callSignal.addEventListener("abort", onCallAbort, { once: true });
    }
    try {
      const outcome = await invoke(timeoutMs, callId);
      return unwrapOutcome(outcome);
    } finally {
      if (callSignal && onCallAbort) {
        callSignal.removeEventListener("abort", onCallAbort);
      }
    }
  }

  _runSync(callOptions, invoke) {
    if (this.isClosed) {
      throw new PklError("Evaluator has been closed.", "closed");
    }
    if (this._signal?.aborted || callOptions?.signal?.aborted) {
      throw new PklError("Evaluation was cancelled.", "cancelled");
    }
    const timeoutMs = parseTimeoutMs(callOptions?.timeoutMs);
    return unwrapOutcome(invoke(timeoutMs));
  }

  _getFastUriId(uri) {
    if (this._fastUriIds === null || typeof this._native.registerFastUri !== "function") {
      return undefined;
    }
    let id = this._fastUriIds.get(uri);
    if (id === undefined && this._fastUriIds.size < 64) {
      const registered = this._native.registerFastUri(uri);
      if (registered !== 0xffffffff) {
        id = registered;
        this._fastUriIds.set(uri, id);
      }
    }
    return id;
  }

  _getFastExprId(expr) {
    if (this._fastExprIds === null || typeof this._native.registerFastExpr !== "function") {
      return undefined;
    }
    let id = this._fastExprIds.get(expr);
    if (id === undefined && this._fastExprIds.size < 64) {
      const registered = this._native.registerFastExpr(expr);
      if (registered !== 0xffffffff) {
        id = registered;
        this._fastExprIds.set(expr, id);
      }
    }
    return id;
  }

  async evaluateOutputText(source, callOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    if (
      !(contents !== undefined && uri === "repl:text") &&
      !this._closed &&
      this._pendingFastContinue === 0 &&
      !this._signal?.aborted &&
      !callOptions?.signal &&
      callOptions?.timeoutMs === undefined
    ) {
      const uriId = this._getFastUriId(uri);
      if (uriId !== undefined) {
        const fast = this._native.tryEvaluateOutputTextFastById(uriId, contents !== undefined);
        if (typeof fast === "string") {
          return fast;
        }
        if (fast !== null && fast !== undefined) {
          if (fast.__continueAsync) {
            return this._continueFastAsync(false, callOptions);
          }
          return unwrapOutcome(fast);
        }
      } else {
        const fast = this._native.tryEvaluateOutputTextFast(uri, contents);
        if (fast !== null && fast !== undefined) {
          if (fast.__continueAsync) {
            return this._continueFastAsync(false, callOptions);
          }
          return unwrapOutcome(fast);
        }
      }
    }
    return this._runAsync(callOptions, (t, id) =>
      this._native.evaluateOutputText(uri, contents, t, id),
    );
  }

  evaluateOutputTextSync(source, callOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    return this._runSync(callOptions, (t) =>
      this._native.evaluateOutputTextSync(uri, contents, t),
    );
  }

  async evaluateOutputBytes(source, callOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    return this._runAsync(callOptions, (t, id) =>
      this._native.evaluateOutputBytes(uri, contents, t, id),
    );
  }

  evaluateOutputBytesSync(source, callOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    return this._runSync(callOptions, (t) =>
      this._native.evaluateOutputBytesSync(uri, contents, t),
    );
  }

  async evaluateOutputFiles(source, callOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    const entries = await this._runAsync(callOptions, (t, id) =>
      this._native.evaluateOutputFiles(uri, contents, t, id),
    );
    const out = new Map();
    for (const entry of entries) {
      out.set(entry.path, entry.bytes);
    }
    return out;
  }

  evaluateOutputFilesSync(source, callOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    const entries = this._runSync(callOptions, (t) =>
      this._native.evaluateOutputFilesSync(uri, contents, t),
    );
    const out = new Map();
    for (const entry of entries) {
      out.set(entry.path, entry.bytes);
    }
    return out;
  }

  async evaluateOutputValue(source, callOptions = undefined) {
    return this.evaluateExpressionValue(source, "output.value", callOptions);
  }

  evaluateOutputValueSync(source, callOptions = undefined) {
    const bytes = this.evaluateExpressionPklBinarySync(source, "output.value", callOptions);
    return decodePklBinary(bytes);
  }

  async evaluateExpression(source, expr, callOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    if (typeof expr !== "string") {
      throw new PklError("Expression must be a string.", "invalid-argument");
    }
    if (
      !(contents !== undefined && uri === "repl:text") &&
      !this._closed &&
      this._pendingFastContinue === 0 &&
      !this._signal?.aborted &&
      !callOptions?.signal &&
      callOptions?.timeoutMs === undefined
    ) {
      const uriId = this._getFastUriId(uri);
      const exprId = uriId !== undefined ? this._getFastExprId(expr) : undefined;
      if (uriId !== undefined && exprId !== undefined) {
        const fast = this._native.tryEvaluateExpressionFastById(
          uriId,
          contents !== undefined,
          exprId,
        );
        if (typeof fast === "string") {
          return fast;
        }
        if (fast !== null && fast !== undefined) {
          if (fast.__continueAsync) {
            return this._continueFastAsync(false, callOptions);
          }
          return unwrapOutcome(fast);
        }
      } else {
        const fast = this._native.tryEvaluateExpressionFast(uri, contents, expr);
        if (fast !== null && fast !== undefined) {
          if (fast.__continueAsync) {
            return this._continueFastAsync(false, callOptions);
          }
          return unwrapOutcome(fast);
        }
      }
    }
    return this._runAsync(callOptions, (t, id) =>
      this._native.evaluateExpression(uri, contents, expr, t, id),
    );
  }

  evaluateExpressionSync(source, expr, callOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    if (typeof expr !== "string") {
      throw new PklError("Expression must be a string.", "invalid-argument");
    }
    return this._runSync(callOptions, (t) =>
      this._native.evaluateExpressionSync(uri, contents, expr, t),
    );
  }

  async evaluateExpressionValue(source, expr, callOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    if (typeof expr !== "string") {
      throw new PklError("Expression must be a string.", "invalid-argument");
    }
    if (
      !(contents !== undefined && uri === "repl:text") &&
      !this._closed &&
      this._pendingFastContinue === 0 &&
      !this._signal?.aborted &&
      !callOptions?.signal &&
      callOptions?.timeoutMs === undefined
    ) {
      const hasContents = contents !== undefined;
      const uriId = this._getFastUriId(uri);
      let exprTag = -1;
      let exprId = 0;
      if (expr === "module") {
        exprTag = 0;
      } else if (expr === "output.value") {
        exprTag = 1;
      } else if (uriId !== undefined) {
        const eid = this._getFastExprId(expr);
        if (eid !== undefined) {
          exprTag = 2;
          exprId = eid;
        }
      }
      if (
        uriId !== undefined &&
        exprTag >= 0 &&
        this._colCache !== null &&
        typeof this._native.tryEvaluateExpressionColumnarFastById === "function"
      ) {
        const cache = this._colCache;
        const cachedGen = cache.ab !== null ? cache.gen : 0;
        const cachedLen = cache.ab !== null ? cache.len : 0;
        const colRes = this._native.tryEvaluateExpressionColumnarFastById(
          uriId,
          hasContents,
          exprTag,
          exprId,
          cachedGen,
          cachedLen,
        );
        if (colRes === true) {
          const unpacked = unpackColumnarSlice(cache.ab, cache.base, cache.len, cache);
          if (unpacked !== DECODE_FALLBACK) {
            return unpacked;
          }
        } else if (colRes !== null && colRes !== undefined) {
          const byteLen = colRes.byteLength;
          const canCache = byteLen <= 262144;
          let ab;
          let base;
          if (canCache) {
            cache.gen = 0;
            cache.rootFn = null;
            if (this._colAlignedBuf === null || this._colAlignedBuf.byteLength < byteLen) {
              this._colAlignedBuf = new Uint8Array(Math.max(byteLen, 4096));
            }
            this._colAlignedBuf.set(colRes, 0);
            ab = this._colAlignedBuf.buffer;
            base = 0;
          } else {
            this._colCache = { ab: null, base: -1, len: -1, gen: 0, hdr: null, rootFn: null };
            this._colAlignedBuf = null;
            ab = colRes.buffer;
            base = colRes.byteOffset;
          }
          const unpacked = unpackColumnarSlice(ab, base, byteLen, canCache ? this._colCache : null);
          if (unpacked !== DECODE_FALLBACK) {
            return unpacked;
          }
        }
      } else if (expr === "module" || expr === "output.value") {
        const colBuf = this._native.tryEvaluateExpressionColumnarFast(uri, contents, expr);
        if (colBuf !== null && colBuf !== undefined) {
          const unpacked = unpackColumnarBuffer(colBuf);
          if (unpacked !== DECODE_FALLBACK) {
            return unpacked;
          }
        }
      }
      const fast = this._native.tryEvaluateExpressionPklBinaryFast(uri, contents, expr);
      if (fast !== null && fast !== undefined) {
        if (fast.__continueAsync) {
          const bytes = await this._continueFastAsync(true, callOptions);
          return decodePklBinary(bytes);
        }
        return decodePklBinary(unwrapOutcome(fast));
      }
    }
    const bytes = await this._runAsync(callOptions, (t, id) =>
      this._native.evaluateExpressionPklBinary(uri, contents, expr, t, id),
    );
    return decodePklBinary(bytes);
  }

  evaluateExpressionValueSync(source, expr, callOptions = undefined) {
    const bytes = this.evaluateExpressionPklBinarySync(source, expr, callOptions);
    return decodePklBinary(bytes);
  }

  async evaluateExpressionPklBinary(source, expr, callOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    if (typeof expr !== "string") {
      throw new PklError("Expression must be a string.", "invalid-argument");
    }
    if (
      !(contents !== undefined && uri === "repl:text") &&
      !this._closed &&
      this._pendingFastContinue === 0 &&
      !this._signal?.aborted &&
      !callOptions?.signal &&
      callOptions?.timeoutMs === undefined
    ) {
      const fast = this._native.tryEvaluateExpressionPklBinaryFast(uri, contents, expr);
      if (fast !== null && fast !== undefined) {
        if (fast.__continueAsync) {
          return this._continueFastAsync(true, callOptions);
        }
        const buf = unwrapOutcome(fast);
        return new Uint8Array(buf);
      }
    }
    return this._runAsync(callOptions, (t, id) =>
      this._native.evaluateExpressionPklBinary(uri, contents, expr, t, id),
    );
  }

  evaluateExpressionPklBinarySync(source, expr, callOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    if (typeof expr !== "string") {
      throw new PklError("Expression must be a string.", "invalid-argument");
    }
    return this._runSync(callOptions, (t) =>
      this._native.evaluateExpressionPklBinarySync(uri, contents, expr, t),
    );
  }

  async evaluateSchema(source, callOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    const schema = await this._runAsync(callOptions, (t, id) =>
      this._native.evaluateSchema(uri, contents, t, id),
    );
    return hydrateSchema(schema);
  }

  evaluateSchemaSync(source, callOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    const schema = this._runSync(callOptions, (t) =>
      this._native.evaluateSchemaSync(uri, contents, t),
    );
    return hydrateSchema(schema);
  }

  async evaluateTest(source, testOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    const overwrite = Boolean(testOptions?.overwrite);
    const reporter = testOptions?.reporter ?? "spec";
    return this._runAsync(testOptions, (t, id) =>
      this._native.evaluateTest(uri, contents, overwrite, reporter, t, id),
    );
  }

  evaluateTestSync(source, testOptions = undefined) {
    const { uri, contents } = normalizeSource(source);
    const overwrite = Boolean(testOptions?.overwrite);
    const reporter = testOptions?.reporter ?? "spec";
    return this._runSync(testOptions, (t) =>
      this._native.evaluateTestSync(uri, contents, overwrite, reporter, t),
    );
  }
}

function createEvaluatorSync(options = undefined) {
  const { nativeOpts, nativeProject, bridgeCallback, setBridgeTarget, signal } =
    buildNativeOptions(options);
  const nativeEval = unwrapOutcome(
    native.NativeEvaluator.create(nativeOpts, nativeProject, bridgeCallback),
  );
  setBridgeTarget(nativeEval);
  return new Evaluator(nativeEval, signal, () => setBridgeTarget(null));
}

async function createEvaluator(options = undefined) {
  return createEvaluatorSync(options);
}

class ReplSession {
  constructor(nativeRepl, signal = undefined, clearBridge = null) {
    this._native = nativeRepl;
    this._closed = false;
    this._closePromise = null;
    this._clearBridge = clearBridge;
    this._signal = signal || null;
    this._onAbort = null;
    if (this._signal && !this._signal.aborted) {
      this._onAbort = () => {
        this._native.cancel();
      };
      this._signal.addEventListener("abort", this._onAbort, { once: true });
    }
  }

  get isClosed() {
    return this._closed || this._native.isClosed;
  }

  _checkOpen() {
    if (this.isClosed) {
      throw new PklError("REPL session has been closed.", "closed");
    }
    if (this._signal?.aborted) {
      throw new PklError("Evaluation was cancelled.", "cancelled");
    }
  }

  async eval(input, options = undefined) {
    this._checkOpen();
    if (typeof input !== "string") {
      throw new PklError("ReplSession.eval input must be a string.", "invalid-argument");
    }
    const force = Boolean(options?.force);
    const evalDefinitions = Boolean(options?.evalDefinitions);
    const id = options?.id !== undefined ? String(options.id) : undefined;
    return unwrapOutcome(await this._native.eval(input, force, evalDefinitions, id));
  }

  async load(uriOrSource, options = undefined) {
    this._checkOpen();
    let uri;
    let contents = undefined;
    if (typeof uriOrSource === "string") {
      if (uriOrSource.length === 0) {
        throw new PklError(
          "ReplSession.load requires a non-empty URI string or ModuleSource.",
          "invalid-argument",
        );
      }
      uri = uriOrSource;
    } else if (
      uriOrSource &&
      typeof uriOrSource === "object" &&
      typeof uriOrSource.uri === "string" &&
      uriOrSource.uri.length > 0
    ) {
      uri = uriOrSource.uri;
      if (uriOrSource.contents !== undefined && uriOrSource.contents !== null) {
        if (typeof uriOrSource.contents !== "string") {
          throw new PklError("ModuleSource.contents must be a string.", "invalid-argument");
        }
        contents = uriOrSource.contents;
      }
    } else {
      throw new PklError(
        "ReplSession.load requires a non-empty URI string or ModuleSource.",
        "invalid-argument",
      );
    }
    const id = options?.id !== undefined ? String(options.id) : undefined;
    return unwrapOutcome(await this._native.load(uri, contents, id));
  }

  async complete(prefix, options = undefined) {
    this._checkOpen();
    if (typeof prefix !== "string") {
      throw new PklError("ReplSession.complete prefix must be a string.", "invalid-argument");
    }
    const id = options?.id !== undefined ? String(options.id) : undefined;
    return unwrapOutcome(await this._native.complete(prefix, id));
  }

  async reset(options = undefined) {
    this._checkOpen();
    const id = options?.id !== undefined ? String(options.id) : undefined;
    unwrapOutcome(await this._native.reset(id));
  }

  cancel() {
    if (!this._closed) {
      this._native.cancel();
    }
  }

  close() {
    if (this._closed) {
      return this._closePromise || Promise.resolve();
    }
    this._closed = true;
    if (this._clearBridge) {
      this._clearBridge();
      this._clearBridge = null;
    }
    if (this._signal && this._onAbort) {
      this._signal.removeEventListener("abort", this._onAbort);
      this._onAbort = null;
    }
    if (this._native.close()) {
      this._closePromise = Promise.resolve();
      return this._closePromise;
    }
    this._closePromise = this._native.closeAsync();
    return this._closePromise;
  }
}

async function createRepl(options = undefined) {
  const { nativeOpts, nativeProject, bridgeCallback, setBridgeTarget, signal } =
    buildNativeOptions(options);
  const nativeRepl = unwrapOutcome(
    native.NativeReplSession.create(nativeOpts, nativeProject, bridgeCallback),
  );
  setBridgeTarget(nativeRepl);
  return new ReplSession(nativeRepl, signal, () => setBridgeTarget(null));
}

async function analyzeImportGraph(uris, options = undefined) {
  if (!Array.isArray(uris)) {
    throw new PklError("analyzeImportGraph uris must be an array.", "invalid-argument");
  }
  const normalized = uris.map((item) => {
    if (typeof item === "string") return item;
    if (item && typeof item === "object" && typeof item.uri === "string") return item.uri;
    throw new PklError(
      "analyzeImportGraph entries must be URI strings or ModuleSource instances.",
      "invalid-argument",
    );
  });
  const { nativeOpts, nativeProject, bridgeCallback, setBridgeTarget, signal } =
    buildNativeOptions(options);
  if (signal?.aborted) {
    throw new PklError("Import graph analysis was cancelled.", "cancelled");
  }
  const analyzer = unwrapOutcome(
    native.NativeAnalyzer.create(nativeOpts, nativeProject, bridgeCallback),
  );
  setBridgeTarget(analyzer);
  let onAbort = null;
  if (signal) {
    onAbort = () => analyzer.cancel();
    signal.addEventListener("abort", onAbort, { once: true });
  }
  try {
    return unwrapOutcome(await analyzer.importGraph(normalized));
  } finally {
    setBridgeTarget(null);
    if (typeof analyzer.close === "function") {
      analyzer.close();
    }
    if (signal && onAbort) {
      signal.removeEventListener("abort", onAbort);
    }
  }
}

function format(source, options = undefined) {
  if (typeof source !== "string") {
    throw new PklError("format source must be a string.", "invalid-argument");
  }
  const grammarVersion = options?.grammarVersion;
  if (
    grammarVersion !== undefined &&
    grammarVersion !== null &&
    grammarVersion !== 1 &&
    grammarVersion !== 2
  ) {
    throw new PklError(
      `Invalid grammarVersion "${grammarVersion}". Expected 1 or 2.`,
      "invalid-argument",
    );
  }
  return unwrapOutcome(native.productFormat(source, grammarVersion ?? undefined));
}

const DECODE_STATE = new Int32Array(1);
const INTERN_OFF = new Int32Array(64);
const INTERN_LEN = new Int32Array(64);
const INTERN_STR = new Array(64);
const KEY_CACHE = new Map();

function internPropKey(s) {
  let k = KEY_CACHE.get(s);
  if (k !== undefined) return k;
  const tmp = { [s]: 0 };
  k = Object.keys(tmp)[0];
  if (KEY_CACHE.size < 256) KEY_CACHE.set(k, k);
  return k;
}

const SHORT_UTF8_CODES = new Uint16Array(64);

function fastDecodeShortUtf8(bytes, pos, end) {
  let outLen = 0;
  let i = pos;
  while (i < end) {
    const b0 = bytes[i++];
    if (b0 < 0x80) {
      SHORT_UTF8_CODES[outLen++] = b0;
    } else if (b0 >= 0xc2 && b0 <= 0xdf) {
      if (i >= end) return DECODE_FALLBACK;
      const b1 = bytes[i++];
      if ((b1 & 0xc0) !== 0x80) return DECODE_FALLBACK;
      SHORT_UTF8_CODES[outLen++] = ((b0 & 0x1f) << 6) | (b1 & 0x3f);
    } else if (b0 >= 0xe0 && b0 <= 0xef) {
      if (i + 1 >= end) return DECODE_FALLBACK;
      const b1 = bytes[i++];
      const b2 = bytes[i++];
      if ((b1 & 0xc0) !== 0x80 || (b2 & 0xc0) !== 0x80) return DECODE_FALLBACK;
      if (b0 === 0xe0 && b1 < 0xa0) return DECODE_FALLBACK;
      if (b0 === 0xed && b1 >= 0xa0) return DECODE_FALLBACK;
      SHORT_UTF8_CODES[outLen++] = ((b0 & 0x0f) << 12) | ((b1 & 0x3f) << 6) | (b2 & 0x3f);
    } else if (b0 >= 0xf0 && b0 <= 0xf4) {
      if (i + 2 >= end) return DECODE_FALLBACK;
      const b1 = bytes[i++];
      const b2 = bytes[i++];
      const b3 = bytes[i++];
      if ((b1 & 0xc0) !== 0x80 || (b2 & 0xc0) !== 0x80 || (b3 & 0xc0) !== 0x80) {
        return DECODE_FALLBACK;
      }
      if (b0 === 0xf0 && b1 < 0x90) return DECODE_FALLBACK;
      if (b0 === 0xf4 && b1 > 0x8f) return DECODE_FALLBACK;
      const cp =
        (((b0 & 0x07) << 18) | ((b1 & 0x3f) << 12) | ((b2 & 0x3f) << 6) | (b3 & 0x3f)) -
        0x10000;
      SHORT_UTF8_CODES[outLen++] = 0xd800 | (cp >> 10);
      SHORT_UTF8_CODES[outLen++] = 0xdc00 | (cp & 0x3ff);
    } else {
      return DECODE_FALLBACK;
    }
  }
  return String.fromCharCode.apply(null, SHORT_UTF8_CODES.subarray(0, outLen));
}

function fastReadStr(bytes, view, len, pos, asKey) {
  if (pos >= len) return DECODE_FALLBACK;
  const b = bytes[pos++];
  let n;
  if (b >= 0xa0 && b <= 0xbf) {
    n = b & 0x1f;
  } else if (b === 0xd9) {
    if (pos >= len) return DECODE_FALLBACK;
    n = bytes[pos++];
  } else if (b === 0xda) {
    if (pos + 2 > len) return DECODE_FALLBACK;
    n = view.getUint16(pos, false);
    pos += 2;
  } else if (b === 0xdb) {
    if (pos + 4 > len) return DECODE_FALLBACK;
    n = view.getUint32(pos, false);
    pos += 4;
  } else {
    return DECODE_FALLBACK;
  }
  const end = pos + n;
  if (end > len) return DECODE_FALLBACK;
  DECODE_STATE[0] = end;
  if (n === 0) return "";
  if (n <= 24) {
    const slot = (bytes[pos] * 31 + bytes[end - 1] * 17 + n * 7) & 63;
    if (INTERN_LEN[slot] === n) {
      const prev = INTERN_OFF[slot];
      let eq = true;
      for (let k = 0; k < n; k += 1) {
        if (bytes[prev + k] !== bytes[pos + k]) {
          eq = false;
          break;
        }
      }
      if (eq) return INTERN_STR[slot];
    }
    let ascii = true;
    for (let i = pos; i < end; i += 1) {
      if (bytes[i] >= 0x80) {
        ascii = false;
        break;
      }
    }
    if (ascii) {
      let s;
      if (n === 1) s = String.fromCharCode(bytes[pos]);
      else if (n === 2) s = String.fromCharCode(bytes[pos], bytes[pos + 1]);
      else if (n === 3) s = String.fromCharCode(bytes[pos], bytes[pos + 1], bytes[pos + 2]);
      else if (n === 4) {
        s = String.fromCharCode(bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]);
      } else if (n === 5) {
        s = String.fromCharCode(
          bytes[pos],
          bytes[pos + 1],
          bytes[pos + 2],
          bytes[pos + 3],
          bytes[pos + 4],
        );
      } else if (n === 6) {
        s = String.fromCharCode(
          bytes[pos],
          bytes[pos + 1],
          bytes[pos + 2],
          bytes[pos + 3],
          bytes[pos + 4],
          bytes[pos + 5],
        );
      } else if (n === 7) {
        s = String.fromCharCode(
          bytes[pos],
          bytes[pos + 1],
          bytes[pos + 2],
          bytes[pos + 3],
          bytes[pos + 4],
          bytes[pos + 5],
          bytes[pos + 6],
        );
      } else if (n === 8) {
        s = String.fromCharCode(
          bytes[pos],
          bytes[pos + 1],
          bytes[pos + 2],
          bytes[pos + 3],
          bytes[pos + 4],
          bytes[pos + 5],
          bytes[pos + 6],
          bytes[pos + 7],
        );
      } else {
        s = "";
        for (let i = pos; i < end; i += 1) s += String.fromCharCode(bytes[i]);
      }
      if (asKey) s = internPropKey(s);
      INTERN_OFF[slot] = pos;
      INTERN_LEN[slot] = n;
      INTERN_STR[slot] = s;
      return s;
    }
  }
  if (n <= 64) {
    const decoded = fastDecodeShortUtf8(bytes, pos, end);
    if (decoded === DECODE_FALLBACK) return DECODE_FALLBACK;
    return asKey ? internPropKey(decoded) : decoded;
  }
  try {
    return FAST_UTF8_DECODER.decode(bytes.subarray(pos, end));
  } catch {
    return DECODE_FALLBACK;
  }
}

function fastReadArrayLen(bytes, view, len, pos) {
  if (pos >= len) return -1;
  const b = bytes[pos++];
  if (b >= 0x90 && b <= 0x9f) {
    DECODE_STATE[0] = pos;
    return b & 0x0f;
  }
  if (b === 0xdc) {
    if (pos + 2 > len) return -1;
    DECODE_STATE[0] = pos + 2;
    return view.getUint16(pos, false);
  }
  if (b === 0xdd) {
    if (pos + 4 > len) return -1;
    DECODE_STATE[0] = pos + 4;
    return view.getUint32(pos, false);
  }
  return -1;
}

function fastReadMapLen(bytes, view, len, pos) {
  if (pos >= len) return -1;
  const b = bytes[pos++];
  if (b >= 0x80 && b <= 0x8f) {
    DECODE_STATE[0] = pos;
    return b & 0x0f;
  }
  if (b === 0xde) {
    if (pos + 2 > len) return -1;
    DECODE_STATE[0] = pos + 2;
    return view.getUint16(pos, false);
  }
  if (b === 0xdf) {
    if (pos + 4 > len) return -1;
    DECODE_STATE[0] = pos + 4;
    return view.getUint32(pos, false);
  }
  return -1;
}

function fastReadInt64(bytes, view, len, pos) {
  if (pos >= len) return DECODE_FALLBACK;
  const b = bytes[pos++];
  if (b <= 0x7f) {
    DECODE_STATE[0] = pos;
    return BigInt(b);
  }
  if (b >= 0xe0) {
    DECODE_STATE[0] = pos;
    return BigInt(b - 256);
  }
  if (b === 0xcc) {
    if (pos >= len) return DECODE_FALLBACK;
    DECODE_STATE[0] = pos + 1;
    return BigInt(bytes[pos]);
  }
  if (b === 0xcd) {
    if (pos + 2 > len) return DECODE_FALLBACK;
    DECODE_STATE[0] = pos + 2;
    return BigInt(view.getUint16(pos, false));
  }
  if (b === 0xce) {
    if (pos + 4 > len) return DECODE_FALLBACK;
    DECODE_STATE[0] = pos + 4;
    return BigInt(view.getUint32(pos, false));
  }
  if (b === 0xcf) {
    if (pos + 8 > len) return DECODE_FALLBACK;
    const v = view.getBigUint64(pos, false);
    if (v > MAX_I64) return DECODE_FALLBACK;
    DECODE_STATE[0] = pos + 8;
    return v;
  }
  if (b === 0xd0) {
    if (pos >= len) return DECODE_FALLBACK;
    DECODE_STATE[0] = pos + 1;
    return BigInt(view.getInt8(pos));
  }
  if (b === 0xd1) {
    if (pos + 2 > len) return DECODE_FALLBACK;
    DECODE_STATE[0] = pos + 2;
    return BigInt(view.getInt16(pos, false));
  }
  if (b === 0xd2) {
    if (pos + 4 > len) return DECODE_FALLBACK;
    DECODE_STATE[0] = pos + 4;
    return BigInt(view.getInt32(pos, false));
  }
  if (b === 0xd3) {
    if (pos + 8 > len) return DECODE_FALLBACK;
    DECODE_STATE[0] = pos + 8;
    return view.getBigInt64(pos, false);
  }
  return DECODE_FALLBACK;
}

function fastReadFloat(bytes, view, len, pos) {
  if (pos >= len) return DECODE_FALLBACK;
  const b = bytes[pos++];
  if (b === 0xca) {
    if (pos + 4 > len) return DECODE_FALLBACK;
    DECODE_STATE[0] = pos + 4;
    return view.getFloat32(pos, false);
  }
  if (b === 0xcb) {
    if (pos + 8 > len) return DECODE_FALLBACK;
    DECODE_STATE[0] = pos + 8;
    return view.getFloat64(pos, false);
  }
  return DECODE_FALLBACK;
}

function fastDecodeVal(bytes, view, len, depth) {
  let pos = DECODE_STATE[0];
  if (depth > 64 || pos >= len) return DECODE_FALLBACK;
  const b = bytes[pos];
  if (b <= 0x7f) {
    DECODE_STATE[0] = pos + 1;
    return BigInt(b);
  }
  if (b >= 0xe0) {
    DECODE_STATE[0] = pos + 1;
    return BigInt(b - 256);
  }
  if (b >= 0xa0 && b <= 0xbf) {
    return fastReadStr(bytes, view, len, pos, false);
  }
  if (b === 0xc0) {
    DECODE_STATE[0] = pos + 1;
    return null;
  }
  if (b === 0xc2) {
    DECODE_STATE[0] = pos + 1;
    return false;
  }
  if (b === 0xc3) {
    DECODE_STATE[0] = pos + 1;
    return true;
  }
  if (b === 0xca || b === 0xcb) {
    return fastReadFloat(bytes, view, len, pos);
  }
  if (b >= 0xcc && b <= 0xd3) {
    return fastReadInt64(bytes, view, len, pos);
  }
  if (b === 0xd9 || b === 0xda || b === 0xdb) {
    return fastReadStr(bytes, view, len, pos, false);
  }
  if ((b >= 0x90 && b <= 0x9f) || b === 0xdc || b === 0xdd) {
    const alen = fastReadArrayLen(bytes, view, len, pos);
    pos = DECODE_STATE[0];
    if (alen < 1 || pos >= len) return DECODE_FALLBACK;
    const code = bytes[pos++];
    if (code > 0x7f) return DECODE_FALLBACK;

    if (code === 0x01) {
      if (alen !== 4) return DECODE_FALLBACK;
      const className = fastReadStr(bytes, view, len, pos, false);
      if (
        className === DECODE_FALLBACK ||
        className.length === 0 ||
        ((className.charCodeAt(0) <= 0x20 || className.charCodeAt(0) >= 0x80) &&
          BLANK_OR_CTRL_RE.test(className))
      ) {
        return DECODE_FALLBACK;
      }
      pos = DECODE_STATE[0];
      const moduleUri = fastReadStr(bytes, view, len, pos, false);
      if (
        moduleUri === DECODE_FALLBACK ||
        moduleUri.length === 0 ||
        (moduleUri !== "pkl:base" && !FAST_MODULE_URI_RE.test(moduleUri))
      ) {
        return DECODE_FALLBACK;
      }
      pos = DECODE_STATE[0];
      const mcount = fastReadArrayLen(bytes, view, len, pos);
      pos = DECODE_STATE[0];
      if (mcount < 0 || mcount * 3 > len - pos) return DECODE_FALLBACK;
      const props = {};
      const entries = new Map();
      const elements = [];
      const nextDepth = depth + 1;
      for (let i = 0; i < mcount; i += 1) {
        if (pos + 2 > len) return DECODE_FALLBACK;
        if (bytes[pos++] !== 0x93) return DECODE_FALLBACK;
        const mcode = bytes[pos++];
        if (mcode === 0x10) {
          const k = fastReadStr(bytes, view, len, pos, true);
          if (k === DECODE_FALLBACK) return DECODE_FALLBACK;
          pos = DECODE_STATE[0];
          if (pos >= len) return DECODE_FALLBACK;
          const vb = bytes[pos];
          let v;
          if (vb === 0xd3) {
            if (pos + 9 > len) return DECODE_FALLBACK;
            v = view.getBigInt64(pos + 1, false);
            pos += 9;
          } else if (vb === 0xcf) {
            if (pos + 9 > len) return DECODE_FALLBACK;
            v = view.getBigUint64(pos + 1, false);
            if (v > MAX_I64) return DECODE_FALLBACK;
            pos += 9;
          } else if (vb === 0xc2) {
            v = false;
            pos += 1;
          } else if (vb === 0xc3) {
            v = true;
            pos += 1;
          } else if (vb === 0xc0) {
            v = null;
            pos += 1;
          } else if (vb <= 0x7f) {
            v = BigInt(vb);
            pos += 1;
          } else if (vb >= 0xe0) {
            v = BigInt(vb - 256);
            pos += 1;
          } else if (vb >= 0xa0 && vb <= 0xbf) {
            v = fastReadStr(bytes, view, len, pos, false);
            if (v === DECODE_FALLBACK) return DECODE_FALLBACK;
            pos = DECODE_STATE[0];
          } else if (
            pos + 4 <= len &&
            vb === 0x92 &&
            bytes[pos + 1] === 0x0f &&
            bytes[pos + 2] === 0xc4
          ) {
            const blen = bytes[pos + 3];
            const p = pos + 4;
            if (p + blen > len) return DECODE_FALLBACK;
            if (blen <= 16) {
              v = new Uint8Array(blen);
              for (let j = 0; j < blen; j += 1) v[j] = bytes[p + j];
            } else {
              v = bytes.slice(p, p + blen);
            }
            pos = p + blen;
          } else {
            DECODE_STATE[0] = pos;
            v = fastDecodeVal(bytes, view, len, nextDepth);
            if (v === DECODE_FALLBACK) return DECODE_FALLBACK;
            pos = DECODE_STATE[0];
          }
          if (k === "__proto__") {
            Object.defineProperty(props, k, {
              value: v,
              enumerable: true,
              writable: true,
              configurable: true,
            });
          } else {
            props[k] = v;
          }
        } else if (mcode === 0x11) {
          DECODE_STATE[0] = pos;
          const k = fastDecodeVal(bytes, view, len, nextDepth);
          if (k === DECODE_FALLBACK) return DECODE_FALLBACK;
          const v = fastDecodeVal(bytes, view, len, nextDepth);
          if (v === DECODE_FALLBACK) return DECODE_FALLBACK;
          pos = DECODE_STATE[0];
          entries.set(k, v);
        } else if (mcode === 0x12) {
          const idx = fastReadInt64(bytes, view, len, pos);
          if (idx === DECODE_FALLBACK) return DECODE_FALLBACK;
          const v = fastDecodeVal(bytes, view, len, nextDepth);
          if (v === DECODE_FALLBACK) return DECODE_FALLBACK;
          pos = DECODE_STATE[0];
          elements.push(v);
        } else {
          return DECODE_FALLBACK;
        }
      }
      DECODE_STATE[0] = pos;
      return new PklObject(className, moduleUri, props, entries, elements);
    }

    if (code === 0x04 || code === 0x05) {
      if (alen !== 2) return DECODE_FALLBACK;
      const count = fastReadArrayLen(bytes, view, len, pos);
      if (count < 0 || count > len - DECODE_STATE[0]) return DECODE_FALLBACK;
      const out = new Array(count);
      const nextDepth = depth + 1;
      for (let i = 0; i < count; i += 1) {
        const item = fastDecodeVal(bytes, view, len, nextDepth);
        if (item === DECODE_FALLBACK) return DECODE_FALLBACK;
        out[i] = item;
      }
      return out;
    }

    if (code === 0x02 || code === 0x03) {
      if (alen !== 2) return DECODE_FALLBACK;
      const count = fastReadMapLen(bytes, view, len, pos);
      if (count < 0 || count * 2 > len - DECODE_STATE[0]) return DECODE_FALLBACK;
      const out = new Map();
      const nextDepth = depth + 1;
      for (let i = 0; i < count; i += 1) {
        const k = fastDecodeVal(bytes, view, len, nextDepth);
        if (k === DECODE_FALLBACK) return DECODE_FALLBACK;
        const v = fastDecodeVal(bytes, view, len, nextDepth);
        if (v === DECODE_FALLBACK) return DECODE_FALLBACK;
        out.set(k, v);
      }
      return out;
    }

    if (code === 0x06) {
      if (alen !== 2) return DECODE_FALLBACK;
      const count = fastReadArrayLen(bytes, view, len, pos);
      if (count < 0 || count > len - DECODE_STATE[0]) return DECODE_FALLBACK;
      const out = new Set();
      const nextDepth = depth + 1;
      for (let i = 0; i < count; i += 1) {
        const item = fastDecodeVal(bytes, view, len, nextDepth);
        if (item === DECODE_FALLBACK) return DECODE_FALLBACK;
        out.add(item);
      }
      return out;
    }

    if (code === 0x0f) {
      if (alen !== 2 || pos >= len) return DECODE_FALLBACK;
      const bb = bytes[pos++];
      let blen;
      if (bb === 0xc4) {
        if (pos >= len) return DECODE_FALLBACK;
        blen = bytes[pos++];
      } else if (bb === 0xc5) {
        if (pos + 2 > len) return DECODE_FALLBACK;
        blen = view.getUint16(pos, false);
        pos += 2;
      } else if (bb === 0xc6) {
        if (pos + 4 > len) return DECODE_FALLBACK;
        blen = view.getUint32(pos, false);
        pos += 4;
      } else {
        return DECODE_FALLBACK;
      }
      if (pos + blen > len) return DECODE_FALLBACK;
      let owned;
      if (blen <= 16) {
        owned = new Uint8Array(blen);
        for (let j = 0; j < blen; j += 1) owned[j] = bytes[pos + j];
      } else {
        owned = bytes.slice(pos, pos + blen);
      }
      DECODE_STATE[0] = pos + blen;
      return owned;
    }

    if (code === 0x07) {
      if (alen !== 3) return DECODE_FALLBACK;
      const val = fastReadFloat(bytes, view, len, pos);
      if (val === DECODE_FALLBACK) return DECODE_FALLBACK;
      const unit = fastReadStr(bytes, view, len, DECODE_STATE[0], false);
      if (unit === DECODE_FALLBACK || !VALID_DURATION_UNITS.has(unit)) {
        return DECODE_FALLBACK;
      }
      return new PklDuration(val, unit);
    }

    if (code === 0x08) {
      if (alen !== 3) return DECODE_FALLBACK;
      const val = fastReadFloat(bytes, view, len, pos);
      if (val === DECODE_FALLBACK) return DECODE_FALLBACK;
      const unit = fastReadStr(bytes, view, len, DECODE_STATE[0], false);
      if (unit === DECODE_FALLBACK || !VALID_DATA_SIZE_UNITS.has(unit)) {
        return DECODE_FALLBACK;
      }
      return new PklDataSize(val, unit);
    }

    if (code === 0x09) {
      if (alen !== 3) return DECODE_FALLBACK;
      DECODE_STATE[0] = pos;
      const nextDepth = depth + 1;
      const first = fastDecodeVal(bytes, view, len, nextDepth);
      if (first === DECODE_FALLBACK) return DECODE_FALLBACK;
      const second = fastDecodeVal(bytes, view, len, nextDepth);
      if (second === DECODE_FALLBACK) return DECODE_FALLBACK;
      return new PklPair(first, second);
    }

    return DECODE_FALLBACK;
  }
  return DECODE_FALLBACK;
}

function tryDecodePklBinaryFast(bytes) {
  if (!(bytes instanceof Uint8Array) || bytes.byteLength === 0) {
    return DECODE_FALLBACK;
  }
  const len = bytes.byteLength;
  const view = new DataView(bytes.buffer, bytes.byteOffset, len);
  DECODE_STATE[0] = 0;
  INTERN_LEN.fill(-1);
  const out = fastDecodeVal(bytes, view, len, 0);
  if (out === DECODE_FALLBACK || DECODE_STATE[0] !== len) {
    return DECODE_FALLBACK;
  }
  return out;
}

const COLUMNAR_MAGIC = 0x504b4c01;
const MAX_COLUMNAR_DEPTH = 64;
const IS_LITTLE_ENDIAN = new Uint8Array(new Uint32Array([1]).buffer)[0] === 1;
let canUseNewFunction = true;
const SHAPE_PROPS_FACTORIES = new Map();
const COLUMNAR_TABLE_READERS = new Map();
let columnarAlignBuf = null;
const COL_STATE = new Float64Array(7);

function isValidColumnarSection(off, count, elemSize, align, byteLen) {
  return (
    off >= 80 &&
    off <= byteLen &&
    (off & (align - 1)) === 0 &&
    count * elemSize <= byteLen - off
  );
}

function getShapePropsFactory(keys) {
  if (!canUseNewFunction || keys.length === 0 || keys.length > 32) return null;
  for (let i = 0; i < keys.length; i += 1) {
    if (keys[i] === "__proto__") return null;
  }
  const sig = JSON.stringify(keys);
  let fn = SHAPE_PROPS_FACTORIES.get(sig);
  if (fn !== undefined) return fn;
  try {
    const params = new Array(keys.length);
    const fields = new Array(keys.length);
    for (let i = 0; i < keys.length; i += 1) {
      params[i] = `v${i}`;
      fields[i] = `${JSON.stringify(keys[i])}:v${i}`;
    }
    fn = new Function(params.join(","), `return {${fields.join(",")}};`);
  } catch {
    canUseNewFunction = false;
    return null;
  }
  if (SHAPE_PROPS_FACTORIES.size < 256) SHAPE_PROPS_FACTORIES.set(sig, fn);
  return fn;
}

function getColumnarTableReader(keys, colTypes, usePreSliced = false) {
  if (!canUseNewFunction || keys.length === 0 || keys.length > 32) return null;
  for (let i = 0; i < keys.length; i += 1) {
    if (keys[i] === "__proto__") return null;
  }
  const sig = `${JSON.stringify(keys)}|${colTypes.join(",")}|${usePreSliced ? 1 : 0}`;
  let fn = COLUMNAR_TABLE_READERS.get(sig);
  if (fn !== undefined) return fn;
  try {
    const lines = [
      "const out = new Array(count);",
      "let bi = st[0], si = st[1], soff = st[2], bo = st[3], bli = st[4], fli = st[5], bbi = st[6];",
      "for (let i = 0; i < count; i += 1) {",
    ];
    const propExprs = new Array(keys.length);
    for (let c = 0; c < keys.length; c += 1) {
      const t = colTypes[c];
      const k = JSON.stringify(keys[c]);
      if (t === 1) {
        propExprs[c] = `${k}: bigs[bi++]`;
      } else if (t === 2) {
        propExprs[c] = `${k}: bools[bbi++] !== 0`;
      } else if (t === 3) {
        if (usePreSliced) {
          propExprs[c] = `${k}: valStrs[si++]`;
        } else {
          lines.push(
            `  const l${c} = lens[si++]; const s${c} = bigStr.slice(soff, soff + l${c}); soff += l${c};`,
          );
          propExprs[c] = `${k}: s${c}`;
        }
      } else if (t === 4) {
        lines.push(
          `  const bn${c} = binLens[bli++]; let u${c}; if (bn${c} === 4) { u${c} = new Uint8Array(4); u${c}[0] = bins[bo]; u${c}[1] = bins[bo + 1]; u${c}[2] = bins[bo + 2]; u${c}[3] = bins[bo + 3]; } else if (bn${c} === 0) { u${c} = new Uint8Array(0); } else if (bn${c} <= 16) { u${c} = new Uint8Array(bn${c}); for (let j = 0; j < bn${c}; j += 1) u${c}[j] = bins[bo + j]; } else { u${c} = bins.slice(bo, bo + bn${c}); } bo += bn${c};`,
        );
        propExprs[c] = `${k}: u${c}`;
      } else if (t === 5) {
        propExprs[c] = `${k}: floats[fli++]`;
      } else if (t === 6) {
        propExprs[c] = `${k}: null`;
      } else {
        return null;
      }
    }
    lines.push(
      `  out[i] = new PklObject(cls, uri, {${propExprs.join(",")}});`,
    );
    lines.push("}");
    lines.push(
      "st[0] = bi; st[1] = si; st[2] = soff; st[3] = bo; st[4] = bli; st[5] = fli; st[6] = bbi;",
    );
    lines.push("return out;");
    fn = new Function(
      "PklObject",
      "cls",
      "uri",
      "count",
      "bigs",
      "bools",
      "floats",
      "lens",
      "bigStr",
      "bins",
      "binLens",
      "st",
      "valStrs",
      lines.join("\n"),
    );
  } catch {
    canUseNewFunction = false;
    return null;
  }
  if (COLUMNAR_TABLE_READERS.size < 256) COLUMNAR_TABLE_READERS.set(sig, fn);
  return fn;
}

function emitOwnedBytesCopy(varName, lenConst, offExpr, bufName) {
  if (lenConst === 0) {
    return `const ${varName} = new Uint8Array(0);`;
  }
  if (lenConst <= 8) {
    let s = `const ${varName} = new Uint8Array(${lenConst});`;
    for (let j = 0; j < lenConst; j += 1) {
      s += ` ${varName}[${j}] = ${bufName}[${offExpr}${j === 0 ? "" : ` + ${j}`}];`;
    }
    return s;
  }
  if (lenConst <= 16) {
    return `const ${varName} = new Uint8Array(${lenConst}); for (let j = 0; j < ${lenConst}; j += 1) ${varName}[j] = ${bufName}[${offExpr} + j];`;
  }
  return `const ${varName} = ${bufName}.slice(${offExpr}, ${offExpr} + ${lenConst});`;
}

function compileColumnarRootUnpacker(vc) {
  if (
    !canUseNewFunction ||
    vc.bigVals === null ||
    vc.valStrs === null ||
    vc.valStrs === false ||
    vc.ops.length > 256
  ) {
    return false;
  }
  const ops = vc.ops;
  const opsLen = ops.length;
  const bigsLen = vc.bigVals.length;
  const floatsLen = vc.floats.length;
  const boolsLen = vc.bools.length;
  const strsLen = vc.valStrs.length;
  const binLens = vc.binLens;
  const binLensLen = binLens.length;
  const binBytesLen = vc.binBytes.length;
  const shapes = vc.shapes;
  const shapesLen = shapes.length;

  let op = vc.rootOp;
  let bi = 0;
  let fli = 0;
  let bbi = 0;
  let si = 0;
  let bli = 0;
  let bo = 0;
  let tmpId = 0;
  let nodeCount = 0;
  const lines = [];
  const shapeVars = new Map();

  function shapeRef(shIdx) {
    let name = shapeVars.get(shIdx);
    if (name === undefined) {
      name = `sh${shIdx}`;
      shapeVars.set(shIdx, name);
      lines.unshift(`const ${name} = shapes[${shIdx}];`);
    }
    return name;
  }

  function emitVal(depth) {
    if (depth > MAX_COLUMNAR_DEPTH || op >= opsLen || ++nodeCount > 64) return null;
    const tag = ops[op++];
    if (tag === 0) return "null";
    if (tag === 1) {
      if (bi >= bigsLen) return null;
      return `bigs[${bi++}]`;
    }
    if (tag === 2) {
      if (fli >= floatsLen) return null;
      return `floats[${fli++}]`;
    }
    if (tag === 3) return "false";
    if (tag === 4) return "true";
    if (tag === 5) {
      if (si >= strsLen) return null;
      return `valStrs[${si++}]`;
    }
    if (tag === 6) {
      if (bli >= binLensLen) return null;
      const n = binLens[bli++];
      if (bo + n > binBytesLen) return null;
      const v = `b${tmpId++}`;
      lines.push(emitOwnedBytesCopy(v, n, String(bo), "binBytes"));
      bo += n;
      return v;
    }
    if (tag === 7) {
      if (op >= opsLen) return null;
      const n = ops[op++];
      if (n < 0 || n > 32 || n > opsLen - op) return null;
      const elems = new Array(n);
      for (let i = 0; i < n; i += 1) {
        const expr = emitVal(depth + 1);
        if (expr === null) return null;
        elems[i] = expr;
      }
      return `[${elems.join(",")}]`;
    }
    if (tag === 10) {
      if (op >= opsLen) return null;
      const shIdx = ops[op++];
      if (shIdx < 0 || shIdx >= shapesLen) return null;
      const sh = shapes[shIdx];
      const keys = sh.keys;
      const klen = keys.length;
      if (klen > 32) return null;
      const pairs = new Array(klen);
      for (let i = 0; i < klen; i += 1) {
        const k = keys[i];
        if (k === "__proto__") return null;
        const expr = emitVal(depth + 1);
        if (expr === null) return null;
        pairs[i] = `${JSON.stringify(k)}:${expr}`;
      }
      const sr = shapeRef(shIdx);
      return `new PklObject(${sr}.cls,${sr}.uri,{${pairs.join(",")}})`;
    }
    if (tag === 12) {
      if (op + 2 > opsLen) return null;
      const shIdx = ops[op++];
      const count = ops[op++];
      if (shIdx < 0 || shIdx >= shapesLen || count < 0 || count > 2_000_000) return null;
      const sh = shapes[shIdx];
      const keys = sh.keys;
      const klen = keys.length;
      if (klen === 0 || klen > 32 || op + klen > opsLen) return null;
      const colTypes = new Array(klen);
      let needBigs = 0;
      let needBools = 0;
      let needStrs = 0;
      let needBins = 0;
      let needFloats = 0;
      for (let c = 0; c < klen; c += 1) {
        if (keys[c] === "__proto__") return null;
        const t = ops[op++];
        colTypes[c] = t;
        if (t === 1) needBigs += count;
        else if (t === 2) needBools += count;
        else if (t === 3) needStrs += count;
        else if (t === 4) needBins += count;
        else if (t === 5) needFloats += count;
        else if (t !== 6) return null;
      }
      if (count === 0) {
        return "[]";
      }
      if (
        bi + needBigs > bigsLen ||
        bbi + needBools > boolsLen ||
        si + needStrs > strsLen ||
        bli + needBins > binLensLen ||
        fli + needFloats > floatsLen
      ) {
        return null;
      }
      let totalBinBytes = 0;
      let constBinLen = -1;
      if (needBins > 0) {
        const firstLen = binLens[bli];
        let uniform = firstLen <= 8;
        for (let i = 0; i < needBins; i += 1) {
          const l = binLens[bli + i];
          totalBinBytes += l;
          if (uniform && l !== firstLen) uniform = false;
        }
        if (bo + totalBinBytes > binBytesLen) return null;
        if (uniform) constBinLen = firstLen;
      }
      const id = tmpId++;
      const arrVar = `a${id}`;
      const sr = shapeRef(shIdx);
      const clsVar = `c${id}`;
      const uriVar = `u${id}`;
      lines.push(`const ${arrVar} = new Array(${count});`);
      lines.push(`const ${clsVar} = ${sr}.cls, ${uriVar} = ${sr}.uri;`);
      const decls = [];
      if (needBigs > 0) decls.push(`bi${id} = ${bi}`);
      if (needBools > 0) decls.push(`bbi${id} = ${bbi}`);
      if (needStrs > 0) decls.push(`si${id} = ${si}`);
      if (needFloats > 0) decls.push(`fli${id} = ${fli}`);
      if (needBins > 0) {
        decls.push(`bo${id} = ${bo}`);
        if (constBinLen < 0) decls.push(`bli${id} = ${bli}`);
      }
      if (decls.length > 0) lines.push(`let ${decls.join(", ")};`);
      lines.push(`for (let i${id} = 0; i${id} < ${count}; i${id} += 1) {`);
      const propExprs = new Array(klen);
      for (let c = 0; c < klen; c += 1) {
        const t = colTypes[c];
        const k = JSON.stringify(keys[c]);
        if (t === 1) {
          propExprs[c] = `${k}:bigs[bi${id}++]`;
        } else if (t === 2) {
          propExprs[c] = `${k}:bools[bbi${id}++] !== 0`;
        } else if (t === 3) {
          propExprs[c] = `${k}:valStrs[si${id}++]`;
        } else if (t === 4) {
          const bv = `ub${id}_${c}`;
          if (constBinLen >= 0) {
            lines.push(`  ${emitOwnedBytesCopy(bv, constBinLen, `bo${id}`, "binBytes")}`);
            if (constBinLen > 0) lines.push(`  bo${id} += ${constBinLen};`);
          } else {
            lines.push(
              `  const bn${c} = binLens[bli${id}++]; let ${bv}; if (bn${c} === 4) { ${bv} = new Uint8Array(4); ${bv}[0] = binBytes[bo${id}]; ${bv}[1] = binBytes[bo${id} + 1]; ${bv}[2] = binBytes[bo${id} + 2]; ${bv}[3] = binBytes[bo${id} + 3]; } else if (bn${c} === 0) { ${bv} = new Uint8Array(0); } else if (bn${c} <= 16) { ${bv} = new Uint8Array(bn${c}); for (let j = 0; j < bn${c}; j += 1) ${bv}[j] = binBytes[bo${id} + j]; } else { ${bv} = binBytes.slice(bo${id}, bo${id} + bn${c}); } bo${id} += bn${c};`,
            );
          }
          propExprs[c] = `${k}:${bv}`;
        } else if (t === 5) {
          propExprs[c] = `${k}:floats[fli${id}++]`;
        } else {
          propExprs[c] = `${k}:null`;
        }
      }
      lines.push(`  ${arrVar}[i${id}] = new PklObject(${clsVar},${uriVar},{${propExprs.join(",")}});`);
      lines.push("}");
      bi += needBigs;
      bbi += needBools;
      si += needStrs;
      bli += needBins;
      bo += totalBinBytes;
      fli += needFloats;
      return arrVar;
    }
    if (tag === 13) {
      if (fli >= floatsLen || si >= strsLen) return null;
      return `new PklDuration(floats[${fli++}],valStrs[${si++}])`;
    }
    if (tag === 14) {
      if (fli >= floatsLen || si >= strsLen) return null;
      return `new PklDataSize(floats[${fli++}],valStrs[${si++}])`;
    }
    if (tag === 15) {
      const a = emitVal(depth + 1);
      if (a === null) return null;
      const b = emitVal(depth + 1);
      if (b === null) return null;
      return `new PklPair(${a},${b})`;
    }
    if (tag === 16) {
      if (si >= strsLen) return null;
      return `new PklRegex(valStrs[${si++}])`;
    }
    if (tag === 17) {
      if (bi + 3 > bigsLen) return null;
      const s0 = bi++;
      const s1 = bi++;
      const s2 = bi++;
      return `new PklIntSeq(bigs[${s0}],bigs[${s1}],bigs[${s2}])`;
    }
    if (tag === 18) {
      return "new PklFunction()";
    }
    return null;
  }

  const rootExpr = emitVal(0);
  if (rootExpr === null || op !== opsLen) {
    return false;
  }
  lines.push(`return ${rootExpr};`);
  try {
    return new Function(
      "PklObject",
      "PklDuration",
      "PklDataSize",
      "PklPair",
      "PklRegex",
      "PklIntSeq",
      "PklFunction",
      "bigs",
      "floats",
      "bools",
      "valStrs",
      "binBytes",
      "binLens",
      "shapes",
      lines.join("\n"),
    );
  } catch {
    canUseNewFunction = false;
    return false;
  }
}

const COL_READ = {
  ops: null,
  bigs: null,
  floats: null,
  bools: null,
  strLens: null,
  valStrs: null,
  binLens: null,
  binBytes: null,
  shapes: null,
  bigStr: "",
  op: 0,
  bi: 0,
  fli: 0,
  bbi: 0,
  si: 0,
  soff: 0,
  bli: 0,
  bo: 0,
  opsLen: 0,
  bigsLen: 0,
  floatsLen: 0,
  boolsLen: 0,
  strLensLen: 0,
  bigStrLen: 0,
  binLensLen: 0,
  binBytesLen: 0,
  shapesLen: 0,
};

function readColumnarVal(depth) {
  const c = COL_READ;
  if (depth > MAX_COLUMNAR_DEPTH || c.op >= c.opsLen) return DECODE_FALLBACK;
  const tag = c.ops[c.op++];
  if (tag === 0) return null;
  if (tag === 1) {
    if (c.bi >= c.bigsLen) return DECODE_FALLBACK;
    return c.bigs[c.bi++];
  }
  if (tag === 2) {
    if (c.fli >= c.floatsLen) return DECODE_FALLBACK;
    return c.floats[c.fli++];
  }
  if (tag === 3) return false;
  if (tag === 4) return true;
  if (tag === 5) {
    if (c.si >= c.strLensLen) return DECODE_FALLBACK;
    if (c.valStrs !== null) {
      return c.valStrs[c.si++];
    }
    const l = c.strLens[c.si++];
    if (c.soff + l > c.bigStrLen) return DECODE_FALLBACK;
    const s = c.bigStr.slice(c.soff, c.soff + l);
    c.soff += l;
    return s;
  }
  if (tag === 6) {
    if (c.bli >= c.binLensLen) return DECODE_FALLBACK;
    const n = c.binLens[c.bli++];
    if (c.bo + n > c.binBytesLen) return DECODE_FALLBACK;
    let owned;
    if (n === 4) {
      owned = new Uint8Array(4);
      owned[0] = c.binBytes[c.bo];
      owned[1] = c.binBytes[c.bo + 1];
      owned[2] = c.binBytes[c.bo + 2];
      owned[3] = c.binBytes[c.bo + 3];
    } else if (n === 0) {
      owned = new Uint8Array(0);
    } else if (n <= 16) {
      owned = new Uint8Array(n);
      for (let j = 0; j < n; j += 1) owned[j] = c.binBytes[c.bo + j];
    } else {
      owned = c.binBytes.slice(c.bo, c.bo + n);
    }
    c.bo += n;
    return owned;
  }
  if (tag === 7) {
    if (c.op >= c.opsLen) return DECODE_FALLBACK;
    const n = c.ops[c.op++];
    if (n < 0 || n > c.opsLen - c.op) return DECODE_FALLBACK;
    const arr = new Array(n);
    const nextDepth = depth + 1;
    for (let i = 0; i < n; i += 1) {
      const item = readColumnarVal(nextDepth);
      if (item === DECODE_FALLBACK) return DECODE_FALLBACK;
      arr[i] = item;
    }
    return arr;
  }
  if (tag === 10) {
    if (c.op >= c.opsLen) return DECODE_FALLBACK;
    const shIdx = c.ops[c.op++];
    if (shIdx < 0 || shIdx >= c.shapesLen) return DECODE_FALLBACK;
    const sh = c.shapes[shIdx];
    const keys = sh.keys;
    const klen = keys.length;
    const nextDepth = depth + 1;
    let props;
    if (sh.fn !== null) {
      if (klen === 4) {
        const a0 = readColumnarVal(nextDepth);
        const a1 = readColumnarVal(nextDepth);
        const a2 = readColumnarVal(nextDepth);
        const a3 = readColumnarVal(nextDepth);
        if (
          a0 === DECODE_FALLBACK ||
          a1 === DECODE_FALLBACK ||
          a2 === DECODE_FALLBACK ||
          a3 === DECODE_FALLBACK
        ) {
          return DECODE_FALLBACK;
        }
        props = sh.fn(a0, a1, a2, a3);
      } else if (klen === 5) {
        const a0 = readColumnarVal(nextDepth);
        const a1 = readColumnarVal(nextDepth);
        const a2 = readColumnarVal(nextDepth);
        const a3 = readColumnarVal(nextDepth);
        const a4 = readColumnarVal(nextDepth);
        if (
          a0 === DECODE_FALLBACK ||
          a1 === DECODE_FALLBACK ||
          a2 === DECODE_FALLBACK ||
          a3 === DECODE_FALLBACK ||
          a4 === DECODE_FALLBACK
        ) {
          return DECODE_FALLBACK;
        }
        props = sh.fn(a0, a1, a2, a3, a4);
      } else {
        const vals = new Array(klen);
        for (let i = 0; i < klen; i += 1) {
          const v = readColumnarVal(nextDepth);
          if (v === DECODE_FALLBACK) return DECODE_FALLBACK;
          vals[i] = v;
        }
        props = sh.fn.apply(null, vals);
      }
    } else {
      props = {};
      for (let i = 0; i < klen; i += 1) {
        const v = readColumnarVal(nextDepth);
        if (v === DECODE_FALLBACK) return DECODE_FALLBACK;
        const k = keys[i];
        if (k === "__proto__") {
          definePropSafe(props, k, v);
        } else {
          props[k] = v;
        }
      }
    }
    return new PklObject(sh.cls, sh.uri, props);
  }
  if (tag === 12) {
    if (c.op + 2 > c.opsLen) return DECODE_FALLBACK;
    const shIdx = c.ops[c.op++];
    const count = c.ops[c.op++];
    if (shIdx < 0 || shIdx >= c.shapesLen || count < 0) return DECODE_FALLBACK;
    const sh = c.shapes[shIdx];
    const keys = sh.keys;
    const klen = keys.length;
    if (c.op + klen > c.opsLen) return DECODE_FALLBACK;
    const colOpStart = c.op;
    c.op += klen;
    let needBigs = 0;
    let needBools = 0;
    let needStrs = 0;
    let needBins = 0;
    let needFloats = 0;
    for (let col = 0; col < klen; col += 1) {
      const t = c.ops[colOpStart + col];
      if (t === 1) needBigs += count;
      else if (t === 2) needBools += count;
      else if (t === 3) needStrs += count;
      else if (t === 4) needBins += count;
      else if (t === 5) needFloats += count;
      else if (t !== 6) return DECODE_FALLBACK;
    }
    if (
      count > 2_000_000 ||
      c.bi + needBigs > c.bigsLen ||
      c.bbi + needBools > c.boolsLen ||
      c.si + needStrs > c.strLensLen ||
      c.bli + needBins > c.binLensLen ||
      c.fli + needFloats > c.floatsLen
    ) {
      return DECODE_FALLBACK;
    }
    if (needBins > 0) {
      let totalBinBytes = 0;
      for (let i = 0; i < needBins; i += 1) totalBinBytes += c.binLens[c.bli + i];
      if (c.bo + totalBinBytes > c.binBytesLen) return DECODE_FALLBACK;
    }
    const usePreSliced = c.valStrs !== null;
    let reader = usePreSliced ? sh.tableReaderPre : sh.tableReader;
    const readerOpStart = usePreSliced ? sh.tableOpStartPre : sh.tableOpStart;
    if (reader === null || reader === undefined || readerOpStart !== colOpStart) {
      const colTypes = new Array(klen);
      for (let col = 0; col < klen; col += 1) colTypes[col] = c.ops[colOpStart + col];
      reader = getColumnarTableReader(keys, colTypes, usePreSliced);
      if (usePreSliced) {
        sh.tableReaderPre = reader;
        sh.tableOpStartPre = colOpStart;
      } else {
        sh.tableReader = reader;
        sh.tableOpStart = colOpStart;
      }
    }
    if (reader !== null) {
      COL_STATE[0] = c.bi;
      COL_STATE[1] = c.si;
      COL_STATE[2] = c.soff;
      COL_STATE[3] = c.bo;
      COL_STATE[4] = c.bli;
      COL_STATE[5] = c.fli;
      COL_STATE[6] = c.bbi;
      const out = reader(
        PklObject,
        sh.cls,
        sh.uri,
        count,
        c.bigs,
        c.bools,
        c.floats,
        c.strLens,
        c.bigStr,
        c.binBytes,
        c.binLens,
        COL_STATE,
        c.valStrs,
      );
      c.bi = COL_STATE[0];
      c.si = COL_STATE[1];
      c.soff = COL_STATE[2];
      c.bo = COL_STATE[3];
      c.bli = COL_STATE[4];
      c.fli = COL_STATE[5];
      c.bbi = COL_STATE[6];
      if ((!usePreSliced && c.soff > c.bigStrLen) || c.bo > c.binBytesLen) return DECODE_FALLBACK;
      return out;
    }
    const out = new Array(count);
    for (let i = 0; i < count; i += 1) {
      const props = {};
      for (let col = 0; col < klen; col += 1) {
        const t = c.ops[colOpStart + col];
        let v;
        if (t === 1) v = c.bigs[c.bi++];
        else if (t === 2) v = c.bools[c.bbi++] !== 0;
        else if (t === 3) {
          if (usePreSliced) {
            v = c.valStrs[c.si++];
          } else {
            const l = c.strLens[c.si++];
            if (c.soff + l > c.bigStrLen) return DECODE_FALLBACK;
            v = c.bigStr.slice(c.soff, c.soff + l);
            c.soff += l;
          }
        } else if (t === 4) {
          const bn = c.binLens[c.bli++];
          if (c.bo + bn > c.binBytesLen) return DECODE_FALLBACK;
          if (bn === 4) {
            v = new Uint8Array(4);
            v[0] = c.binBytes[c.bo];
            v[1] = c.binBytes[c.bo + 1];
            v[2] = c.binBytes[c.bo + 2];
            v[3] = c.binBytes[c.bo + 3];
          } else if (bn === 0) {
            v = new Uint8Array(0);
          } else if (bn <= 16) {
            v = new Uint8Array(bn);
            for (let j = 0; j < bn; j += 1) v[j] = c.binBytes[c.bo + j];
          } else {
            v = c.binBytes.slice(c.bo, c.bo + bn);
          }
          c.bo += bn;
        } else if (t === 5) v = c.floats[c.fli++];
        else if (t === 6) v = null;
        else return DECODE_FALLBACK;
        const k = keys[col];
        if (k === "__proto__") {
          definePropSafe(props, k, v);
        } else {
          props[k] = v;
        }
      }
      out[i] = new PklObject(sh.cls, sh.uri, props);
    }
    return out;
  }
  if (tag === 13) {
    if (c.fli >= c.floatsLen || c.si >= c.strLensLen) return DECODE_FALLBACK;
    const val = c.floats[c.fli++];
    let unit;
    if (c.valStrs !== null) {
      unit = c.valStrs[c.si++];
    } else {
      const l = c.strLens[c.si++];
      if (c.soff + l > c.bigStrLen) return DECODE_FALLBACK;
      unit = c.bigStr.slice(c.soff, c.soff + l);
      c.soff += l;
    }
    return new PklDuration(val, unit);
  }
  if (tag === 14) {
    if (c.fli >= c.floatsLen || c.si >= c.strLensLen) return DECODE_FALLBACK;
    const val = c.floats[c.fli++];
    let unit;
    if (c.valStrs !== null) {
      unit = c.valStrs[c.si++];
    } else {
      const l = c.strLens[c.si++];
      if (c.soff + l > c.bigStrLen) return DECODE_FALLBACK;
      unit = c.bigStr.slice(c.soff, c.soff + l);
      c.soff += l;
    }
    return new PklDataSize(val, unit);
  }
  if (tag === 15) {
    const nextDepth = depth + 1;
    const first = readColumnarVal(nextDepth);
    if (first === DECODE_FALLBACK) return DECODE_FALLBACK;
    const second = readColumnarVal(nextDepth);
    if (second === DECODE_FALLBACK) return DECODE_FALLBACK;
    return new PklPair(first, second);
  }
  if (tag === 16) {
    if (c.si >= c.strLensLen) return DECODE_FALLBACK;
    let pat;
    if (c.valStrs !== null) {
      pat = c.valStrs[c.si++];
    } else {
      const l = c.strLens[c.si++];
      if (c.soff + l > c.bigStrLen) return DECODE_FALLBACK;
      pat = c.bigStr.slice(c.soff, c.soff + l);
      c.soff += l;
    }
    return new PklRegex(pat);
  }
  if (tag === 17) {
    if (c.bi + 3 > c.bigsLen) return DECODE_FALLBACK;
    const start = c.bigs[c.bi++];
    const end = c.bigs[c.bi++];
    const step = c.bigs[c.bi++];
    return new PklIntSeq(start, end, step);
  }
  if (tag === 18) {
    return new PklFunction();
  }
  return DECODE_FALLBACK;
}

function unpackColumnarBuffer(bytes, viewCache = null) {
  if (!IS_LITTLE_ENDIAN || !(bytes instanceof Uint8Array) || bytes.byteLength < 80) {
    return DECODE_FALLBACK;
  }
  return unpackColumnarSlice(bytes.buffer, bytes.byteOffset, bytes.byteLength, viewCache);
}

function unpackColumnarSlice(rawAb, rawBase, rawByteLen, viewCache = null) {
  if (
    !IS_LITTLE_ENDIAN ||
    !rawAb ||
    !Number.isInteger(rawBase) ||
    !Number.isInteger(rawByteLen) ||
    rawBase < 0 ||
    rawByteLen < 80 ||
    rawBase + rawByteLen > rawAb.byteLength
  ) {
    return DECODE_FALLBACK;
  }
  let ab = rawAb;
  let base = rawBase;
  const byteLen = rawByteLen;
  let alignedCopyOversized = false;
  let canCacheViews = viewCache !== null;
  if ((rawBase & 7) !== 0) {
    canCacheViews = false;
    if (columnarAlignBuf === null || columnarAlignBuf.byteLength < byteLen) {
      columnarAlignBuf = new Uint8Array(Math.max(byteLen, 4096));
    }
    columnarAlignBuf.set(new Uint8Array(rawAb, rawBase, byteLen), 0);
    ab = columnarAlignBuf.buffer;
    base = 0;
    alignedCopyOversized = columnarAlignBuf.byteLength > 262144;
  }
  try {
    return unpackColumnarAligned(ab, base, byteLen, canCacheViews ? viewCache : null);
  } finally {
    if (alignedCopyOversized) {
      columnarAlignBuf = null;
    }
  }
}

function unpackColumnarAligned(ab, base, byteLen, viewCache) {
  const canCacheViews = viewCache !== null;

  let ops;
  let bigs;
  let floats;
  let bools;
  let strLens;
  let valStrs = null;
  let binLens;
  let binBytes;
  let shapes;
  let shapeStrCount;
  let rootOp;
  let bigStr;
  let soff;

  if (
    canCacheViews &&
    viewCache.ab === ab &&
    viewCache.base === base &&
    viewCache.len === byteLen &&
    viewCache.hdr[0] === COLUMNAR_MAGIC &&
    viewCache.hdr[19] === viewCache.gen &&
    viewCache.gen !== 0
  ) {
    if (typeof viewCache.rootFn === "function") {
      return viewCache.rootFn(
        PklObject,
        PklDuration,
        PklDataSize,
        PklPair,
        PklRegex,
        PklIntSeq,
        PklFunction,
        viewCache.bigVals,
        viewCache.floats,
        viewCache.bools,
        viewCache.valStrs,
        viewCache.binBytes,
        viewCache.binLens,
        viewCache.shapes,
      );
    }
    ops = viewCache.ops;
    floats = viewCache.floats;
    bools = viewCache.bools;
    strLens = viewCache.strLens;
    binLens = viewCache.binLens;
    binBytes = viewCache.binBytes;
    shapes = viewCache.shapes;
    shapeStrCount = viewCache.shapeStrCount;
    rootOp = viewCache.rootOp;
    bigStr = viewCache.valBigStr;
    soff = 0;
    if (viewCache.bigVals === null) {
      const rawBigs = viewCache.bigs;
      const bLen = rawBigs.length;
      const cachedBigs = new Array(bLen);
      for (let i = 0; i < bLen; i += 1) cachedBigs[i] = rawBigs[i];
      viewCache.bigVals = cachedBigs;
    }
    bigs = viewCache.bigVals;
    if (viewCache.valStrs === null) {
      const vCount = strLens.length - shapeStrCount;
      const cachedStrs = new Array(vCount);
      let pos = 0;
      const bsLen = bigStr.length;
      let ok = true;
      for (let i = 0; i < vCount; i += 1) {
        const l = strLens[shapeStrCount + i];
        if (pos + l > bsLen) {
          ok = false;
          break;
        }
        cachedStrs[i] = bigStr.slice(pos, pos + l);
        pos += l;
      }
      viewCache.valStrs = ok ? cachedStrs : false;
    }
    if (viewCache.valStrs !== false) {
      valStrs = viewCache.valStrs;
      if (viewCache.rootFn === null) {
        viewCache.rootFn = compileColumnarRootUnpacker(viewCache);
      }
      if (typeof viewCache.rootFn === "function") {
        return viewCache.rootFn(
          PklObject,
          PklDuration,
          PklDataSize,
          PklPair,
          PklRegex,
          PklIntSeq,
          PklFunction,
          bigs,
          floats,
          bools,
          valStrs,
          binBytes,
          binLens,
          shapes,
        );
      }
    }
  } else {
    const header = new Uint32Array(ab, base, 20);
    if (header[0] !== COLUMNAR_MAGIC) {
      return DECODE_FALLBACK;
    }
    if (
      !isValidColumnarSection(header[1], header[2], 4, 4, byteLen) ||
      !isValidColumnarSection(header[3], header[4], 8, 8, byteLen) ||
      !isValidColumnarSection(header[5], header[6], 8, 8, byteLen) ||
      !isValidColumnarSection(header[7], header[8], 1, 1, byteLen) ||
      !isValidColumnarSection(header[9], header[10], 4, 4, byteLen) ||
      !isValidColumnarSection(header[11], header[12], 1, 1, byteLen) ||
      !isValidColumnarSection(header[13], header[14], 4, 4, byteLen) ||
      !isValidColumnarSection(header[15], header[16], 1, 1, byteLen)
    ) {
      return DECODE_FALLBACK;
    }
    ops = new Int32Array(ab, base + header[1], header[2]);
    bigs = new BigInt64Array(ab, base + header[3], header[4]);
    floats = new Float64Array(ab, base + header[5], header[6]);
    bools = new Uint8Array(ab, base + header[7], header[8]);
    strLens = new Uint32Array(ab, base + header[9], header[10]);
    const strUtf8 = new Uint8Array(ab, base + header[11], header[12]);
    binLens = new Uint32Array(ab, base + header[13], header[14]);
    binBytes = new Uint8Array(ab, base + header[15], header[16]);
    const shapeCount = header[17];
    shapeStrCount = header[18];

    if (shapeStrCount > strLens.length || shapeCount * 3 > ops.length) {
      return DECODE_FALLBACK;
    }

    if (strUtf8.byteLength === 0) {
      bigStr = "";
    } else {
      try {
        bigStr = FAST_UTF8_DECODER.decode(strUtf8);
      } catch {
        return DECODE_FALLBACK;
      }
    }

    soff = 0;
    const bigStrTotalLen = bigStr.length;
    const shapeStrs = new Array(shapeStrCount);
    for (let i = 0; i < shapeStrCount; i += 1) {
      const l = strLens[i];
      if (soff + l > bigStrTotalLen) return DECODE_FALLBACK;
      shapeStrs[i] = bigStr.slice(soff, soff + l);
      soff += l;
    }

    let opIdx = 0;
    const opsTotalLen = ops.length;
    shapes = new Array(shapeCount);
    for (let s = 0; s < shapeCount; s += 1) {
      if (opIdx + 3 > opsTotalLen) return DECODE_FALLBACK;
      const clsIdx = ops[opIdx++];
      const uriIdx = ops[opIdx++];
      const klen = ops[opIdx++];
      if (
        clsIdx < 0 ||
        clsIdx >= shapeStrCount ||
        uriIdx < 0 ||
        uriIdx >= shapeStrCount ||
        klen < 0 ||
        klen > opsTotalLen - opIdx
      ) {
        return DECODE_FALLBACK;
      }
      const cls = shapeStrs[clsIdx];
      const uri = shapeStrs[uriIdx];
      const keys = new Array(klen);
      for (let k = 0; k < klen; k += 1) {
        const keyIdx = ops[opIdx++];
        if (keyIdx < 0 || keyIdx >= shapeStrCount) return DECODE_FALLBACK;
        keys[k] = shapeStrs[keyIdx];
      }
      shapes[s] = {
        cls,
        uri,
        keys,
        fn: getShapePropsFactory(keys),
        tableReader: null,
        tableOpStart: -1,
        tableReaderPre: null,
        tableOpStartPre: -1,
      };
    }
    rootOp = opIdx;

    if (canCacheViews && header[19] !== 0) {
      viewCache.ab = ab;
      viewCache.base = base;
      viewCache.len = byteLen;
      viewCache.gen = header[19];
      viewCache.hdr = header;
      viewCache.ops = ops;
      viewCache.bigs = bigs;
      viewCache.floats = floats;
      viewCache.bools = bools;
      viewCache.strLens = strLens;
      viewCache.binLens = binLens;
      viewCache.binBytes = binBytes;
      viewCache.shapes = shapes;
      viewCache.shapeStrCount = shapeStrCount;
      viewCache.rootOp = rootOp;
      viewCache.valBigStr = soff === 0 ? bigStr : bigStr.slice(soff);
      viewCache.bigVals = null;
      viewCache.valStrs = null;
      viewCache.rootFn = null;
    }
  }

  const c = COL_READ;
  c.ops = ops;
  c.bigs = bigs;
  c.floats = floats;
  c.bools = bools;
  c.strLens = strLens;
  c.valStrs = valStrs;
  c.binLens = binLens;
  c.binBytes = binBytes;
  c.shapes = shapes;
  c.bigStr = bigStr;
  c.op = rootOp;
  c.bi = 0;
  c.fli = 0;
  c.bbi = 0;
  c.si = valStrs !== null ? 0 : shapeStrCount;
  c.soff = soff;
  c.bli = 0;
  c.bo = 0;
  c.opsLen = ops.length;
  c.bigsLen = bigs.length;
  c.floatsLen = floats.length;
  c.boolsLen = bools.length;
  c.strLensLen = valStrs !== null ? valStrs.length : strLens.length;
  c.bigStrLen = bigStr.length;
  c.binLensLen = binLens.length;
  c.binBytesLen = binBytes.length;
  c.shapesLen = shapes.length;

  try {
    const root = readColumnarVal(0);
    if (
      root === DECODE_FALLBACK ||
      c.op !== c.opsLen ||
      (valStrs === null && c.soff > c.bigStrLen) ||
      c.bo > c.binBytesLen
    ) {
      return DECODE_FALLBACK;
    }
    return root;
  } finally {
    c.ops = null;
    c.bigs = null;
    c.floats = null;
    c.bools = null;
    c.strLens = null;
    c.valStrs = null;
    c.binLens = null;
    c.binBytes = null;
    c.shapes = null;
    c.bigStr = "";
  }
}

function decodePklBinary(bytes, options = undefined) {
  if (!(bytes instanceof Uint8Array)) {
    throw new PklError("decodePklBinary expects a Uint8Array.", "invalid-argument");
  }
  const strict = Boolean(options?.strict);
  if (!strict) {
    const fast = tryDecodePklBinaryFast(bytes);
    if (fast !== DECODE_FALLBACK) {
      return fast;
    }
  }
  const raw = unwrapOutcome(
    native.productDecodePklBinary(
      new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength),
      strict,
    ),
  );
  return hydrateValue(raw);
}

function monotonicClockMs() {
  return native.productMonotonicClockMs();
}

const publicExports = {
  PKL_VERSION,
  capabilities,
  PklError,
  ModuleSource,
  PklDuration,
  PklDataSize,
  PklPair,
  PklRegex,
  PklObject,
  PklClass,
  PklTypeAlias,
  PklIntSeq,
  PklFunction,
  PklReference,
  Evaluator,
  Project,
  ReplSession,
  createEvaluator,
  createEvaluatorSync,
  createRepl,
  analyzeImportGraph,
  format,
  decodePklBinary,
  monotonicClockMs,
};

Object.defineProperty(publicExports, Symbol.for("@openedges/pkl-napi/testing-internals"), {
  value: Object.freeze({
    native,
    unwrapOutcome,
    dehydrateValue,
    hydrateValue,
  }),
  enumerable: false,
  configurable: false,
  writable: false,
});

module.exports = publicExports;
