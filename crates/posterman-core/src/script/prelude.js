"use strict";

(function initPostermanPrelude(host) {
  delete globalThis.__posterman_host;

  // Capture primordial built-ins before user scripts can override them.
  const jsonParse = JSON.parse;
  const jsonStringify = JSON.stringify;
  const objectFreeze = Object.freeze;
  const objectKeys = Object.keys;
  const objectEntries = Object.entries;
  const objectCreate = Object.create;
  const hasOwn = Object.prototype.hasOwnProperty;
  const arrayIsArray = Array.isArray;

  class AssertionError extends Error {
    constructor(message) {
      super(message);
      this.name = "AssertionError";
    }
  }

  class PostermanAbortError extends Error {
    constructor(message) {
      super(message || "Request aborted by script");
      this.name = "PostermanAbortError";
    }
  }

  function isPlainObject(v) {
    return v !== null && typeof v === "object" && !Array.isArray(v);
  }

  function formatValue(v) {
    if (typeof v === "string") return v;
    if (v === undefined) return "undefined";
    if (v === null) return "null";
    if (typeof v === "symbol" || typeof v === "function") return String(v);
    try {
      return JSON.stringify(v);
    } catch (_) {
      return String(v);
    }
  }

  function formatLogArgs(args) {
    return Array.from(args, formatValue).join(" ");
  }

  function deepEqual(a, b) {
    if (Object.is(a, b)) return true;
    if (
      a === null ||
      b === null ||
      typeof a !== "object" ||
      typeof b !== "object"
    ) {
      return false;
    }
    if (a instanceof Date || b instanceof Date) {
      return (
        a instanceof Date &&
        b instanceof Date &&
        Object.is(a.getTime(), b.getTime())
      );
    }
    if (a instanceof RegExp || b instanceof RegExp) {
      return (
        a instanceof RegExp &&
        b instanceof RegExp &&
        a.source === b.source &&
        a.flags === b.flags
      );
    }
    const aArr = arrayIsArray(a);
    const bArr = arrayIsArray(b);
    if (aArr !== bArr) return false;
    if (aArr) {
      if (a.length !== b.length) return false;
      for (let i = 0; i < a.length; i += 1) {
        if (!deepEqual(a[i], b[i])) return false;
      }
      return true;
    }
    const keysA = objectKeys(a);
    const keysB = objectKeys(b);
    if (keysA.length !== keysB.length) return false;
    for (let i = 0; i < keysA.length; i += 1) {
      const k = keysA[i];
      if (!hasOwn.call(b, k)) return false;
      if (!deepEqual(a[k], b[k])) return false;
    }
    return true;
  }

  function valueType(v) {
    if (v === null) return "null";
    if (Array.isArray(v)) return "array";
    return typeof v;
  }

  function makeMatchers(actual, negated) {
    function check(pass, message, negatedMessage) {
      const ok = negated ? !pass : pass;
      if (!ok) {
        throw new AssertionError(negated ? negatedMessage : message);
      }
    }

    const matchers = {
      toBe(expected) {
        check(
          Object.is(actual, expected),
          `Expected ${formatValue(actual)} to be ${formatValue(expected)}`,
          `Expected ${formatValue(actual)} not to be ${formatValue(expected)}`
        );
      },
      toEqual(expected) {
        check(
          deepEqual(actual, expected),
          `Expected ${formatValue(actual)} to equal ${formatValue(expected)}`,
          `Expected ${formatValue(actual)} not to equal ${formatValue(expected)}`
        );
      },
      toContain(item) {
        let contains = false;
        if (typeof actual === "string") {
          contains = actual.includes(String(item));
        } else if (Array.isArray(actual)) {
          contains = actual.some((el) => deepEqual(el, item));
        } else {
          throw new AssertionError(
            `Expected ${formatValue(actual)} to be a string or array for toContain()`
          );
        }
        check(
          contains,
          `Expected ${formatValue(actual)} to contain ${formatValue(item)}`,
          `Expected ${formatValue(actual)} not to contain ${formatValue(item)}`
        );
      },
      toMatch(pattern) {
        if (typeof actual !== "string") {
          throw new AssertionError(
            `Expected ${formatValue(actual)} to be a string for toMatch()`
          );
        }
        const re =
          pattern instanceof RegExp
            ? pattern
            : typeof pattern === "string"
              ? new RegExp(pattern)
              : null;
        if (!re) {
          throw new TypeError("toMatch() expects a RegExp or string pattern");
        }
        check(
          re.test(actual),
          `Expected ${formatValue(actual)} to match ${re}`,
          `Expected ${formatValue(actual)} not to match ${re}`
        );
      },
      toBeTruthy() {
        check(
          Boolean(actual),
          `Expected ${formatValue(actual)} to be truthy`,
          `Expected ${formatValue(actual)} not to be truthy`
        );
      },
      toHaveKey(key) {
        const keyStr = String(key);
        const has =
          actual !== null &&
          typeof actual === "object" &&
          Object.prototype.hasOwnProperty.call(actual, keyStr);
        check(
          has,
          `Expected ${formatValue(actual)} to have key ${formatValue(keyStr)}`,
          `Expected ${formatValue(actual)} not to have key ${formatValue(keyStr)}`
        );
      },
      toHaveLength(expected) {
        if (typeof expected !== "number" || !Number.isFinite(expected)) {
          throw new TypeError("toHaveLength() expects a finite number");
        }
        if (typeof actual !== "string" && !Array.isArray(actual)) {
          throw new AssertionError(
            `Expected ${formatValue(actual)} to be a string or array for toHaveLength()`
          );
        }
        check(
          actual.length === expected,
          `Expected length ${actual.length} to be ${expected}`,
          `Expected length ${actual.length} not to be ${expected}`
        );
      },
      toBeOneOf(list) {
        if (!Array.isArray(list)) {
          throw new TypeError("toBeOneOf() expects an array");
        }
        const found = list.some((item) => Object.is(actual, item));
        check(
          found,
          `Expected ${formatValue(actual)} to be one of ${formatValue(list)}`,
          `Expected ${formatValue(actual)} not to be one of ${formatValue(list)}`
        );
      },
      toBeType(expected) {
        if (typeof expected !== "string") {
          throw new TypeError("toBeType() expects a type name string");
        }
        const got = valueType(actual);
        check(
          got === expected,
          `Expected type ${formatValue(got)} to be ${formatValue(expected)}`,
          `Expected type ${formatValue(got)} not to be ${formatValue(expected)}`
        );
      },
      toBeGreaterThan(expected) {
        if (typeof actual !== "number" || typeof expected !== "number") {
          throw new AssertionError(
            `Expected numbers for toBeGreaterThan(), got ${formatValue(actual)} and ${formatValue(expected)}`
          );
        }
        check(
          actual > expected,
          `Expected ${actual} to be greater than ${expected}`,
          `Expected ${actual} not to be greater than ${expected}`
        );
      },
      toBeLessThan(expected) {
        if (typeof actual !== "number" || typeof expected !== "number") {
          throw new AssertionError(
            `Expected numbers for toBeLessThan(), got ${formatValue(actual)} and ${formatValue(expected)}`
          );
        }
        check(
          actual < expected,
          `Expected ${actual} to be less than ${expected}`,
          `Expected ${actual} not to be less than ${expected}`
        );
      },
    };

    if (!negated) {
      Object.defineProperty(matchers, "not", {
        value: Object.freeze(makeMatchers(actual, true)),
        enumerable: true,
      });
    }
    return Object.freeze(matchers);
  }

  function expect(actual) {
    return makeMatchers(actual, false);
  }

  function fail(message) {
    throw new AssertionError(message ? String(message) : "Assertion failed");
  }

  function isResourceError(err) {
    if (!err || typeof err !== "object") return false;
    if (err.name === "InternalError" || err.name === "PostermanAbortError") {
      return true;
    }
    const msg = String(err.message || "").toLowerCase();
    return (
      msg.includes("out of memory") ||
      msg.includes("stack overflow") ||
      msg.includes("maximum call stack") ||
      msg === "interrupted"
    );
  }

  function isPromiseLike(val) {
    if (val instanceof Promise) return true;
    if (val === null || (typeof val !== "object" && typeof val !== "function")) {
      return false;
    }
    const then = val.then;
    if (typeof then !== "function") return false;
    // Ignore monkey-patched Object.prototype.then unless overridden on the value.
    if (
      !hasOwn.call(val, "then") &&
      Object.prototype.then !== undefined &&
      then === Object.prototype.then
    ) {
      return false;
    }
    return true;
  }

  function assertSyncFunction(fn, label) {
    if (typeof fn !== "function") {
      throw new TypeError(`${label} must be a function`);
    }
    if (fn.constructor && fn.constructor.name === "AsyncFunction") {
      throw new TypeError(
        `Async ${label} functions are not supported; hooks must be synchronous`
      );
    }
  }

  function test(name, fn) {
    if (typeof name !== "string" || name.trim().length === 0) {
      throw new TypeError("test(name, fn) requires a non-empty test name");
    }
    assertSyncFunction(fn, "test");
    try {
      const out = fn();
      if (isPromiseLike(out)) {
        throw new TypeError(
          "Async test functions are not supported; tests must be synchronous"
        );
      }
      host.recordTest(
        jsonStringify({ name, passed: true, error: null, stack: null })
      );
    } catch (err) {
      if (isResourceError(err)) {
        throw err;
      }
      const message =
        err && typeof err === "object" && typeof err.message === "string"
          ? err.message
          : formatValue(err);
      const stack =
        err && typeof err === "object" && typeof err.stack === "string"
          ? err.stack
          : null;
      host.recordTest(
        jsonStringify({ name, passed: false, error: message, stack })
      );
    }
  }

  function log(...args) {
    host.log("log", formatLogArgs(args));
  }

  const consoleApi = Object.freeze({
    log(...args) {
      host.log("log", formatLogArgs(args));
    },
    warn(...args) {
      host.log("warn", formatLogArgs(args));
    },
    error(...args) {
      host.log("error", formatLogArgs(args));
    },
  });

  function coerceVarValue(value) {
    if (typeof value === "string") return value;
    if (typeof value === "number" || typeof value === "boolean") {
      return String(value);
    }
    throw new TypeError("vars.set() value must be a string, number, or boolean");
  }

  const varsApi = Object.freeze({
    get(name) {
      if (typeof name !== "string") {
        throw new TypeError("vars.get() expects a variable name string");
      }
      const raw = host.varGet(name);
      const parsed = jsonParse(raw);
      return parsed === null ? undefined : parsed;
    },
    require(name) {
      if (typeof name !== "string") {
        throw new TypeError("vars.require() expects a variable name string");
      }
      const value = varsApi.get(name);
      if (value === undefined) {
        throw new Error(`Required variable '${name}' is not set`);
      }
      return value;
    },
    set(name, value) {
      if (typeof name !== "string") {
        throw new TypeError("vars.set() expects a variable name string");
      }
      host.varSet(name, coerceVarValue(value));
    },
    unset(name) {
      if (typeof name !== "string") {
        throw new TypeError("vars.unset() expects a variable name string");
      }
      host.varUnset(name);
    },
  });

  function requireString(val, label) {
    if (typeof val !== "string") {
      throw new TypeError(`${label} must be a string`);
    }
    return val;
  }

  const cryptoApi = Object.freeze({
    uuid() {
      return host.cryptoUuid();
    },
    sha256(text) {
      return host.cryptoSha256(requireString(text, "crypto.sha256(text)"));
    },
    hmacSha256(key, text) {
      return host.cryptoHmacSha256(
        requireString(key, "crypto.hmacSha256(key, text) key"),
        requireString(text, "crypto.hmacSha256(key, text) text")
      );
    },
  });

  const base64Api = Object.freeze({
    encode(text) {
      return host.base64Encode(requireString(text, "base64.encode(text)"));
    },
    decode(text) {
      return host.base64Decode(requireString(text, "base64.decode(text)"));
    },
  });

  const urlApi = Object.freeze({
    encode(text) {
      return host.urlEncode(requireString(text, "url.encode(text)"));
    },
    decode(text) {
      return host.urlDecode(requireString(text, "url.decode(text)"));
    },
  });

  function now() {
    return host.now();
  }

  function buildHeadersSnapshot(pairs) {
    const map = Object.create(null);
    for (let i = 0; i < pairs.length; i += 1) {
      const key = pairs[i][0].toLowerCase();
      const val = pairs[i][1];
      if (Object.prototype.hasOwnProperty.call(map, key)) {
        map[key] = `${map[key]}, ${val}`;
      } else {
        map[key] = val;
      }
    }
    return Object.freeze(map);
  }

  function createRequestWrapper(initial) {
    let method = initial.method;
    let url = initial.url;
    let headers = initial.headers.map(([k, v]) => [String(k), String(v)]);
    let body = initial.body === undefined ? null : initial.body;
    let frozenForAfter = false;
    let headersSnapshot = buildHeadersSnapshot(headers);
    let parsedJsonReady = false;
    let parsedJsonCache = undefined;

    function assertMutable(op) {
      if (frozenForAfter) {
        throw new Error(`Cannot call ${op} in an after hook; request was already sent`);
      }
    }

    function invalidateBodyCache() {
      parsedJsonReady = false;
      parsedJsonCache = undefined;
    }

    const reqObj = {
      get method() {
        return method;
      },
      set method(val) {
        assertMutable("req.method = ...");
        const next = requireString(val, "req.method").trim();
        if (!next) {
          throw new TypeError("req.method must be a non-empty string");
        }
        method = next;
      },
      get url() {
        return url;
      },
      set url(val) {
        assertMutable("req.url = ...");
        const next = requireString(val, "req.url").trim();
        if (!next) {
          throw new TypeError("req.url must be a non-empty string");
        }
        url = next;
      },
      get headers() {
        return headersSnapshot;
      },
      get body() {
        return body;
      },
      set body(val) {
        assertMutable("req.body = ...");
        if (val === null || val === undefined) {
          body = null;
        } else if (typeof val === "string") {
          body = val;
        } else {
          throw new TypeError("req.body must be a string or null");
        }
        invalidateBodyCache();
      },
      json() {
        if (body === null || body.length === 0) {
          throw new Error("Request body is empty");
        }
        return jsonParse(body);
      },
      header(name) {
        const lower = requireString(name, "req.header(name)").toLowerCase();
        for (let i = 0; i < headers.length; i += 1) {
          if (headers[i][0].toLowerCase() === lower) {
            return headers[i][1];
          }
        }
        return undefined;
      },
      allHeaders(name) {
        const lower = requireString(name, "req.allHeaders(name)").toLowerCase();
        const out = [];
        for (let i = 0; i < headers.length; i += 1) {
          if (headers[i][0].toLowerCase() === lower) {
            out.push(headers[i][1]);
          }
        }
        return out;
      },
      setHeader(name, value) {
        assertMutable("req.setHeader()");
        const k = requireString(name, "req.setHeader(name, value) name");
        const v = requireString(value, "req.setHeader(name, value) value");
        const lower = k.toLowerCase();
        const next = [];
        let replaced = false;
        for (let i = 0; i < headers.length; i += 1) {
          if (headers[i][0].toLowerCase() === lower) {
            if (!replaced) {
              next.push([k, v]);
              replaced = true;
            }
          } else {
            next.push(headers[i]);
          }
        }
        if (!replaced) {
          next.push([k, v]);
        }
        headers = next;
        headersSnapshot = buildHeadersSnapshot(headers);
      },
      addHeader(name, value) {
        assertMutable("req.addHeader()");
        const k = requireString(name, "req.addHeader(name, value) name");
        const v = requireString(value, "req.addHeader(name, value) value");
        headers.push([k, v]);
        headersSnapshot = buildHeadersSnapshot(headers);
      },
      removeHeader(name) {
        assertMutable("req.removeHeader()");
        const lower = requireString(name, "req.removeHeader(name)").toLowerCase();
        headers = headers.filter(([k]) => k.toLowerCase() !== lower);
        headersSnapshot = buildHeadersSnapshot(headers);
      },
      query(name) {
        const k = requireString(name, "req.query(name)");
        const raw = host.urlQuery(
          jsonStringify({ op: "get", url, name: k, value: null })
        );
        const parsed = jsonParse(raw);
        return parsed === null ? undefined : parsed;
      },
      setQuery(name, value) {
        assertMutable("req.setQuery()");
        const k = requireString(name, "req.setQuery(name, value) name");
        const v =
          typeof value === "string" ||
          typeof value === "number" ||
          typeof value === "boolean"
            ? String(value)
            : (() => {
                throw new TypeError(
                  "req.setQuery(name, value) value must be a string, number, or boolean"
                );
              })();
        const raw = host.urlQuery(
          jsonStringify({ op: "set", url, name: k, value: v })
        );
        url = jsonParse(raw);
      },
      removeQuery(name) {
        assertMutable("req.removeQuery()");
        const k = requireString(name, "req.removeQuery(name)");
        const raw = host.urlQuery(
          jsonStringify({ op: "remove", url, name: k, value: null })
        );
        url = jsonParse(raw);
      },
      setBody(text) {
        assertMutable("req.setBody()");
        if (text === null || text === undefined) {
          body = null;
        } else if (typeof text === "string") {
          body = text;
        } else {
          throw new TypeError("req.setBody() expects a string or null");
        }
        invalidateBodyCache();
      },
      setJson(value) {
        assertMutable("req.setJson()");
        const serialized = JSON.stringify(value);
        if (serialized === undefined) {
          throw new TypeError("req.setJson() value is not JSON-serializable");
        }
        body = serialized;
        invalidateBodyCache();
        if (reqObj.header("content-type") === undefined) {
          reqObj.setHeader("Content-Type", "application/json");
        }
      },
      abort(message) {
        assertMutable("req.abort()");
        throw new PostermanAbortError(
          message === undefined ? undefined : String(message)
        );
      },
    };

    Object.seal(reqObj);

    return {
      publicObj: reqObj,
      freezeForAfter() {
        frozenForAfter = true;
      },
      snapshotJson() {
        return jsonStringify({ method, url, headers, body });
      },
    };
  }

  function createResponseWrapper(meta) {
    const headers = meta.headers.map(([k, v]) => [String(k), String(v)]);
    const headersSnapshot = buildHeadersSnapshot(headers);
    let textLoaded = false;
    let textCache = "";
    let jsonLoaded = false;
    let jsonCache = undefined;

    function text() {
      if (!textLoaded) {
        textCache = host.resText();
        textLoaded = true;
      }
      return textCache;
    }

    function json() {
      return jsonParse(text());
    }

    function header(name) {
      const lower = requireString(name, "res.header(name)").toLowerCase();
      for (let i = 0; i < headers.length; i += 1) {
        if (headers[i][0].toLowerCase() === lower) {
          return headers[i][1];
        }
      }
      return undefined;
    }

    function allHeaders(name) {
      const lower = requireString(name, "res.allHeaders(name)").toLowerCase();
      const out = [];
      for (let i = 0; i < headers.length; i += 1) {
        if (headers[i][0].toLowerCase() === lower) {
          out.push(headers[i][1]);
        }
      }
      return out;
    }

    return Object.freeze({
      status: meta.status,
      reason: meta.reason,
      url: meta.url,
      elapsedMs: meta.elapsedMs,
      headers: headersSnapshot,
      truncated: Boolean(meta.truncated),
      header,
      allHeaders,
      text,
      json,
    });
  }

  let registered = null;
  let registrationCount = 0;

  const postermanApi = Object.freeze({
    version: host.version(),
    script(definition) {
      registrationCount += 1;
      if (registrationCount > 1) {
        throw new Error("posterman.script() may only be called once per file");
      }
      if (!isPlainObject(definition)) {
        throw new TypeError("posterman.script() expects a configuration object");
      }
      if (definition.before !== undefined) {
        assertSyncFunction(definition.before, "before hook");
      }
      if (definition.after !== undefined) {
        assertSyncFunction(definition.after, "after hook");
      }
      const frozenRequests = objectCreate(null);
      if (definition.requests !== undefined) {
        if (!isPlainObject(definition.requests)) {
          throw new TypeError("posterman.script().requests must be an object");
        }
        for (const [id, entry] of objectEntries(definition.requests)) {
          if (!isPlainObject(entry)) {
            throw new TypeError(
              `posterman.script().requests[${jsonStringify(id)}] must be an object`
            );
          }
          if (entry.before !== undefined) {
            assertSyncFunction(entry.before, `requests[${jsonStringify(id)}].before hook`);
          }
          if (entry.after !== undefined) {
            assertSyncFunction(entry.after, `requests[${jsonStringify(id)}].after hook`);
          }
          frozenRequests[id] = objectFreeze({
            before: entry.before,
            after: entry.after,
          });
        }
      }
      registered = objectFreeze({
        before: definition.before,
        after: definition.after,
        requests: objectFreeze(frozenRequests),
      });
    },
  });

  globalThis.posterman = postermanApi;
  globalThis.vars = varsApi;
  globalThis.expect = expect;
  globalThis.test = test;
  globalThis.fail = fail;
  globalThis.log = log;
  globalThis.console = consoleApi;
  globalThis.crypto = cryptoApi;
  globalThis.base64 = base64Api;
  globalThis.url = urlApi;
  globalThis.now = now;

  // Private runner bridge returned directly to Rust (never exposed on globalThis).
  let currentReq = null;
  let currentRes = null;
  let currentCtx = null;

  return {
    inspect(requestIdJson) {
      const requestId = jsonParse(requestIdJson);
      if (!registered) {
        return jsonStringify({
          registered: false,
          hasFileBefore: false,
          hasFileAfter: false,
          hasRequestBefore: false,
          hasRequestAfter: false,
          requestKeys: [],
        });
      }
      const reqMap = registered.requests || objectCreate(null);
      const requestKeys = objectKeys(reqMap);
      const reqEntry =
        requestId !== null && hasOwn.call(reqMap, requestId)
          ? reqMap[requestId]
          : null;
      return jsonStringify({
        registered: true,
        hasFileBefore: typeof registered.before === "function",
        hasFileAfter: typeof registered.after === "function",
        hasRequestBefore: Boolean(reqEntry && typeof reqEntry.before === "function"),
        hasRequestAfter: Boolean(reqEntry && typeof reqEntry.after === "function"),
        requestKeys,
      });
    },
    init(ctxJson, reqJson) {
      const meta = jsonParse(ctxJson);
      currentCtx = {
        run: {},
        file: meta.file,
        requestId: meta.requestId,
        requestName: meta.requestName,
        env: meta.env,
        error: null,
      };
      currentReq = createRequestWrapper(jsonParse(reqJson));
      currentRes = null;
    },
    runBefore(scope, requestIdJson) {
      const fn =
        scope === "file"
          ? registered.before
          : registered.requests[jsonParse(requestIdJson)].before;
      const out = fn(currentReq.publicObj, currentCtx);
      if (isPromiseLike(out)) {
        throw new TypeError(
          "Async before hook functions are not supported; hooks must be synchronous"
        );
      }
    },
    readRequest() {
      return currentReq.snapshotJson();
    },
    setResponse(resMetaJson, errorJson) {
      currentReq.freezeForAfter();
      const resMeta = jsonParse(resMetaJson);
      const errMsg = jsonParse(errorJson);
      currentCtx.error = errMsg;
      currentRes = resMeta === null ? null : createResponseWrapper(resMeta);
    },
    runAfter(scope, requestIdJson) {
      const fn =
        scope === "file"
          ? registered.after
          : registered.requests[jsonParse(requestIdJson)].after;
      const out = fn(currentReq.publicObj, currentRes, currentCtx);
      if (isPromiseLike(out)) {
        throw new TypeError(
          "Async after hook functions are not supported; hooks must be synchronous"
        );
      }
    },
  };
})(globalThis.__posterman_host);
