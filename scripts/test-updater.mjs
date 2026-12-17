import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";
import ts from "typescript";

const source = readFileSync(new URL("../src/updater.ts", import.meta.url), "utf8");
const compiled = ts.transpileModule(source, {
  compilerOptions: {
    module: ts.ModuleKind.CommonJS,
    target: ts.ScriptTarget.ES2022,
    esModuleInterop: true,
    resolveJsonModule: true,
  },
}).outputText;

function loadUpdater(config, behavior = {}) {
  const calls = { checks: 0, relaunches: 0, toasts: [] };
  const module = { exports: {} };
  const imports = {
    "@tauri-apps/api/app": { getVersion: async () => "0.1.0" },
    "../src-tauri/tauri.conf.json": config,
    "./lib/tauri-updater": {
      check: async () => {
        calls.checks++;
        return behavior.check?.() ?? null;
      },
    },
    "./lib/tauri-process": {
      relaunch: async () => {
        calls.relaunches++;
      },
    },
    "./prefs": {
      getProxySettingsCache: () => ({ enabled: false }),
      getUpdaterProxyUrl: () => null,
      loadProxySettings: async () => ({ enabled: false }),
    },
    "./toast": { toast: (...args) => calls.toasts.push(args) },
  };
  vm.runInNewContext(compiled, {
    module,
    exports: module.exports,
    require(specifier) {
      assert.ok(Object.hasOwn(imports, specifier), `unexpected import: ${specifier}`);
      return imports[specifier];
    },
    console,
  }, { filename: "src/updater.ts" });
  return { updater: module.exports, calls };
}

const configured = {
  plugins: {
    updater: {
      pubkey: "test-public-key",
      endpoints: ["https://example.test/latest.json"],
    },
  },
};

test("placeholder config disables checks without network calls", async () => {
  const { updater, calls } = loadUpdater({
    plugins: { updater: { pubkey: "REPLACE_WITH_TAURI_UPDATER_PUBKEY", endpoints: [] } },
  });
  assert.equal(updater.UPDATER_ENABLED, false);
  await updater.checkForAppUpdate();
  assert.equal(calls.checks, 0);
  assert.equal(updater.getUpdateState().status, "error");
  assert.match(updater.getUpdateState().message, /自动更新未启用/);
});

test("configured check reports latest when no update exists", async () => {
  const { updater, calls } = loadUpdater(configured);
  assert.equal(updater.UPDATER_ENABLED, true);
  await updater.checkForAppUpdate();
  assert.equal(calls.checks, 1);
  assert.equal(updater.getUpdateState().status, "latest");
  assert.equal(calls.toasts.length, 1);
});

test("available update downloads, reports progress, and waits for explicit relaunch", async () => {
  const update = {
    version: "0.1.1",
    async downloadAndInstall(onEvent) {
      onEvent({ event: "Started", data: { contentLength: 10 } });
      onEvent({ event: "Progress", data: { chunkLength: 4 } });
      assert.equal(updater.getUpdateState().progress, 40);
      onEvent({ event: "Progress", data: { chunkLength: 6 } });
    },
    async close() {},
  };
  const { updater, calls } = loadUpdater(configured, { check: () => update });
  await updater.checkForAppUpdate({ silent: true });
  assert.equal(updater.getUpdateState().status, "available");
  assert.equal(updater.getUpdateState().version, "0.1.1");
  assert.equal(calls.toasts.length, 1);

  await updater.downloadAndInstallUpdate();
  assert.equal(updater.getUpdateState().status, "ready");
  assert.equal(updater.getUpdateState().progress, 100);
  assert.equal(calls.relaunches, 0);

  await updater.relaunchToUpdate();
  assert.equal(calls.relaunches, 1);
});

test("missing release manifest is explained to the user", async () => {
  const { updater } = loadUpdater(configured, {
    check: () => { throw new Error("HTTP 404"); },
  });
  await updater.checkForAppUpdate();
  assert.equal(updater.getUpdateState().status, "error");
  assert.match(updater.getUpdateState().message, /latest\.json/);
});

test("bad update signature is reported without claiming installation succeeded", async () => {
  const { updater } = loadUpdater(configured, {
    check: () => ({
      version: "0.1.1",
      async downloadAndInstall() { throw new Error("signature invalid"); },
      async close() {},
    }),
  });
  await updater.checkForAppUpdate();
  await updater.downloadAndInstallUpdate();
  assert.equal(updater.getUpdateState().status, "error");
  assert.match(updater.getUpdateState().message, /签名校验失败/);
});

test("silent check failure preserves an already-available update handle", async () => {
  let shouldFail = false;
  const update = {
    version: "0.1.2",
    async downloadAndInstall() {},
    async close() {},
  };
  const { updater } = loadUpdater(configured, {
    check: () => {
      if (shouldFail) throw new Error("network timeout");
      return update;
    },
  });
  await updater.checkForAppUpdate({ silent: true });
  assert.equal(updater.getUpdateState().status, "available");

  shouldFail = true;
  await updater.checkForAppUpdate({ silent: true });
  assert.equal(updater.getUpdateState().status, "available");
  assert.equal(updater.getUpdateState().version, "0.1.2");

  await updater.downloadAndInstallUpdate();
  assert.equal(updater.getUpdateState().status, "ready");
});

test("downloadAndInstallUpdate re-checks when handle is missing and clears stale version on non-silent error", async () => {
  let attempt = 0;
  const update = {
    version: "0.1.2",
    async downloadAndInstall() {},
    async close() {},
  };
  const { updater, calls } = loadUpdater(configured, {
    check: () => {
      attempt++;
      if (attempt === 1) return update;
      if (attempt === 2) throw new Error("HTTP 404");
      return update;
    },
  });
  await updater.checkForAppUpdate({ silent: true });
  assert.equal(updater.getUpdateState().version, "0.1.2");

  await updater.checkForAppUpdate({ silent: false });
  assert.equal(updater.getUpdateState().status, "error");
  assert.equal(updater.getUpdateState().version, null);

  await updater.downloadAndInstallUpdate();
  assert.equal(calls.checks, 3);
  assert.equal(updater.getUpdateState().status, "ready");
});
