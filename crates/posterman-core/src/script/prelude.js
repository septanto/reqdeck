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
  const objectDefineProperty = Object.defineProperty;
  const toStr = String;
  const hasOwn = Object.prototype.hasOwnProperty;
  const arrayIsArray = Array.isArray;
  const arrayFrom = Array.from;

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
    return v !== null && typeof v === "object" && !arrayIsArray(v);
  }

  function safeString(v) {
    try {
      return toStr(v);
    } catch (_) {
      return "[unprintable value]";
    }
  }

  function formatValue(v) {
    if (typeof v === "string") return v;
    if (v === undefined) return "undefined";
    if (v === null) return "null";
    if (typeof v === "symbol" || typeof v === "function") return safeString(v);
    try {
      const out = jsonStringify(v);
      return out === undefined ? safeString(v) : out;
    } catch (_) {
      return safeString(v);
    }
  }

  function formatLogArgs(args) {
    return arrayFrom(args, formatValue).join(" ");
  }

  function pairHeaders(pairs) {
    const out = [];
    for (let i = 0; i < pairs.length; i += 1) {
      out[out.length] = [toStr(pairs[i][0]), toStr(pairs[i][1])];
    }
    return out;
  }

  function deepEqual(a, b, seen) {
    if (Object.is(a, b)) return true;
    if (
      a === null ||
      b === null ||
      typeof a !== "object" ||
      typeof b !== "object"
    ) {
      return false;
    }
    // Cycle guard: a pair already being compared higher up the stack is assumed equal.
    const stack = seen || [];
    for (let i = 0; i < stack.length; i += 1) {
      if (stack[i][0] === a && stack[i][1] === b) return true;
    }
    stack[stack.length] = [a, b];
    try {
      return deepEqualInner(a, b, stack);
    } finally {
      stack.length -= 1;
    }
  }

  function deepEqualInner(a, b, stack) {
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
        if (!deepEqual(a[i], b[i], stack)) return false;
      }
      return true;
    }
    const keysA = objectKeys(a);
    const keysB = objectKeys(b);
    if (keysA.length !== keysB.length) return false;
    for (let i = 0; i < keysA.length; i += 1) {
      const k = keysA[i];
      if (!hasOwn.call(b, k)) return false;
      if (!deepEqual(a[k], b[k], stack)) return false;
    }
    return true;
  }

  function valueType(v) {
    if (v === null) return "null";
    if (arrayIsArray(v)) return "array";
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
        } else if (arrayIsArray(actual)) {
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
          hasOwn.call(actual, keyStr);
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
        if (typeof actual !== "string" && !arrayIsArray(actual)) {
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
        if (!arrayIsArray(list)) {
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
      objectDefineProperty(matchers, "not", {
        value: objectFreeze(makeMatchers(actual, true)),
        enumerable: true,
      });
    }
    return objectFreeze(matchers);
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
    if (err.name === "RangeError") {
      const msg = String(err.message || "").toLowerCase();
      return msg.includes("maximum call stack");
    }
    return false;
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

  const consoleApi = objectFreeze({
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

  const varsApi = objectFreeze({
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
    env(name) {
      if (typeof name !== "string") {
        throw new TypeError("vars.env() expects a variable name string");
      }
      const raw = host.varEnv(name);
      const parsed = jsonParse(raw);
      return parsed === null ? undefined : parsed;
    },
  });

  function requireString(val, label) {
    if (typeof val !== "string") {
      throw new TypeError(`${label} must be a string`);
    }
    return val;
  }

  const cryptoApi = objectFreeze({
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

  const base64Api = objectFreeze({
    encode(text) {
      return host.base64Encode(requireString(text, "base64.encode(text)"));
    },
    decode(text) {
      return host.base64Decode(requireString(text, "base64.decode(text)"));
    },
  });

  const urlApi = objectFreeze({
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
    const map = objectCreate(null);
    for (let i = 0; i < pairs.length; i += 1) {
      const key = pairs[i][0].toLowerCase();
      const val = pairs[i][1];
      if (hasOwn.call(map, key)) {
        map[key] = `${map[key]}, ${val}`;
      } else {
        map[key] = val;
      }
    }
    return objectFreeze(map);
  }

  function createRequestWrapper(initial) {
    let method = initial.method;
    let url = initial.url;
    let headers = pairHeaders(initial.headers);
    let body = initial.body === undefined ? null : initial.body;
    let bodyOverridden = false;
    let frozenAfterSend = false;
    let headersSnapshot = buildHeadersSnapshot(headers);

    function assertMutable(op) {
      if (frozenAfterSend) {
        throw new Error(`Cannot call ${op} after the request has been sent`);
      }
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
        bodyOverridden = true;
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
        const kept = [];
        for (let i = 0; i < headers.length; i += 1) {
          if (headers[i][0].toLowerCase() !== lower) kept[kept.length] = headers[i];
        }
        headers = kept;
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
        bodyOverridden = true;
      },
      setJson(value) {
        assertMutable("req.setJson()");
        const serialized = jsonStringify(value);
        if (serialized === undefined) {
          throw new TypeError("req.setJson() value is not JSON-serializable");
        }
        body = serialized;
        bodyOverridden = true;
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
      freezeAfterSend() {
        frozenAfterSend = true;
      },
      snapshotJson() {
        return jsonStringify({
          method,
          url,
          headers,
          body,
          body_overridden: bodyOverridden,
        });
      },
    };
  }

  function createResponseWrapper(meta) {
    const headers = pairHeaders(meta.headers);
    const headersSnapshot = buildHeadersSnapshot(headers);
    let textLoaded = false;
    let textCache = "";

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

    return objectFreeze({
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

  let loadingFinished = false;
  let hasAnyRegistration = false;
  let beforeEachFn = null;
  let afterEachFn = null;
  let onErrorFn = null;
  const requestHooks = objectCreate(null);

  function assertTopLevel(name) {
    if (loadingFinished) {
      throw new Error(`${name}() must be called at top level`);
    }
  }

  function beforeEach(fn) {
    assertTopLevel("beforeEach");
    if (beforeEachFn !== null) {
      throw new Error("beforeEach() may only be called once per file");
    }
    assertSyncFunction(fn, "beforeEach hook");
    beforeEachFn = fn;
    hasAnyRegistration = true;
  }

  function afterEach(fn) {
    assertTopLevel("afterEach");
    if (afterEachFn !== null) {
      throw new Error("afterEach() may only be called once per file");
    }
    assertSyncFunction(fn, "afterEach hook");
    afterEachFn = fn;
    hasAnyRegistration = true;
  }

  function onError(fn) {
    assertTopLevel("onError");
    if (onErrorFn !== null) {
      throw new Error("onError() may only be called once per file");
    }
    assertSyncFunction(fn, "onError hook");
    onErrorFn = fn;
    hasAnyRegistration = true;
  }

  function request(id, hooks) {
    assertTopLevel("request");
    if (typeof id !== "string" || id.trim().length === 0) {
      throw new TypeError("request(id, hooks) requires a non-empty string id");
    }
    if (hasOwn.call(requestHooks, id)) {
      throw new Error(`Duplicate request(${jsonStringify(id)}) registration`);
    }
    if (!isPlainObject(hooks)) {
      throw new TypeError(
        `request(${jsonStringify(id)}, hooks) expects a hooks object`
      );
    }
    const keys = objectKeys(hooks);
    for (let i = 0; i < keys.length; i += 1) {
      const key = keys[i];
      if (key !== "before" && key !== "after" && key !== "onError") {
        throw new TypeError(
          `Unknown hook ${jsonStringify(key)} in request(${jsonStringify(id)}); expected "before", "after", or "onError"`
        );
      }
    }
    if (hooks.before !== undefined) {
      assertSyncFunction(
        hooks.before,
        `request(${jsonStringify(id)}).before hook`
      );
    }
    if (hooks.after !== undefined) {
      assertSyncFunction(
        hooks.after,
        `request(${jsonStringify(id)}).after hook`
      );
    }
    if (hooks.onError !== undefined) {
      assertSyncFunction(
        hooks.onError,
        `request(${jsonStringify(id)}).onError hook`
      );
    }
    requestHooks[id] = objectFreeze({
      before: hooks.before,
      after: hooks.after,
      onError: hooks.onError,
    });
    hasAnyRegistration = true;
  }

  const postermanApi = objectFreeze({
    version: host.version(),
  });

  globalThis.posterman = postermanApi;
  globalThis.beforeEach = beforeEach;
  globalThis.afterEach = afterEach;
  globalThis.onError = onError;
  globalThis.request = request;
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
  let currentErr = null;
  let currentCtx = null;

  return {
    inspect(requestIdJson) {
      loadingFinished = true;
      const requestId = jsonParse(requestIdJson);
      const requestKeys = objectKeys(requestHooks);
      const reqEntry =
        requestId !== null && hasOwn.call(requestHooks, requestId)
          ? requestHooks[requestId]
          : null;
      return jsonStringify({
        registered: hasAnyRegistration,
        hasBeforeEach: beforeEachFn !== null,
        hasAfterEach: afterEachFn !== null,
        hasOnError: onErrorFn !== null,
        hasRequestBefore: Boolean(
          reqEntry && typeof reqEntry.before === "function"
        ),
        hasRequestAfter: Boolean(
          reqEntry && typeof reqEntry.after === "function"
        ),
        hasRequestError: Boolean(
          reqEntry && typeof reqEntry.onError === "function"
        ),
        requestKeys,
      });
    },
    init(ctxJson, reqJson) {
      loadingFinished = true;
      const meta = jsonParse(ctxJson);
      currentCtx = {
        run: {},
        file: meta.file,
        requestId: meta.requestId,
        requestName: meta.requestName,
        env: meta.env,
      };
      currentReq = createRequestWrapper(jsonParse(reqJson));
      currentRes = null;
      currentErr = null;
    },
    runBefore(scope, requestIdJson) {
      const fn =
        scope === "file"
          ? beforeEachFn
          : requestHooks[jsonParse(requestIdJson)].before;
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
    setResponse(resMetaJson) {
      currentReq.freezeAfterSend();
      const resMeta = jsonParse(resMetaJson);
      currentRes = createResponseWrapper(resMeta);
      currentErr = null;
    },
    runAfter(scope, requestIdJson) {
      const fn =
        scope === "file"
          ? afterEachFn
          : requestHooks[jsonParse(requestIdJson)].after;
      const out = fn(currentRes, currentReq.publicObj, currentCtx);
      if (isPromiseLike(out)) {
        throw new TypeError(
          "Async after hook functions are not supported; hooks must be synchronous"
        );
      }
    },
    setError(errorJson) {
      currentReq.freezeAfterSend();
      currentRes = null;
      currentErr = jsonParse(errorJson);
    },
    runError(scope, requestIdJson) {
      const fn =
        scope === "file"
          ? onErrorFn
          : requestHooks[jsonParse(requestIdJson)].onError;
      const out = fn(currentErr, currentReq.publicObj, currentCtx);
      if (isPromiseLike(out)) {
        throw new TypeError(
          "Async onError hook functions are not supported; hooks must be synchronous"
        );
      }
    },
  };
})(globalThis.__posterman_host);
