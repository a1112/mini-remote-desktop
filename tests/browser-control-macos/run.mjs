#!/usr/bin/env node

import { existsSync, mkdirSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { basename, dirname, resolve } from "node:path";
import { execFileSync, spawn } from "node:child_process";
import { setTimeout as sleep } from "node:timers/promises";
import { browserAssertions, eventAssertions, targetAssertions } from "./assertions.mjs";
import { inspectLocalTarget } from "./preflight.mjs";

const scriptDir = dirname(new URL(import.meta.url).pathname);
const repoRoot = resolve(scriptDir, "../..");
const CLEANUP_GRACE_MS = 3_000;
const childErrors = new WeakMap();

function usage() {
  console.error(`Usage: node tests/browser-control-macos/run.mjs [options] [-- <browser-driver> [args...]]

The driver must use the production browser guest flow and read credentials from
its own environment or password file. The runner only observes PID-filtered
macOS CGEvents emitted by mrd-service; it never injects events itself.

Options:
  --timeout-ms MS        Observer, target, and driver timeout (default: 120000)
  --output-dir PATH      Evidence directory (default: artifacts/e2e/browser-control-macos/<timestamp>)
  --observer PATH        Prebuilt observer binary; otherwise compile the Swift observer
  --target PATH          Prebuilt AppKit target; otherwise compile the Swift target

Required environment:
  MRD_BROWSER_DEVICE_ID  Registered target device ID; local IPC also supplies the service PID
`);
}

function parseArgs(argv) {
  const separator = argv.indexOf("--");
  const beforeSeparator = separator < 0 ? argv : argv.slice(0, separator);
  const customDriver = separator < 0 ? [] : argv.slice(separator + 1);
  if (separator >= 0 && customDriver.length === 0) {
    usage();
    throw new Error("a browser driver is required after --");
  }
  const options = {
    timeoutMs: Number(process.env.MRD_MACOS_BROWSER_CONTROL_TIMEOUT_MS ?? 120_000),
    outputDir: process.env.MRD_MACOS_BROWSER_CONTROL_OUTPUT_DIR,
    observer: process.env.MRD_MACOS_INPUT_OBSERVER,
    target: process.env.MRD_MACOS_CONTROL_TARGET,
  };
  for (let index = 0; index < beforeSeparator.length; index += 1) {
    const flag = beforeSeparator[index];
    const value = beforeSeparator[index + 1];
    if (flag === "--timeout-ms" && value) {
      options.timeoutMs = Number(value);
      index += 1;
    } else if (flag === "--output-dir" && value) {
      options.outputDir = value;
      index += 1;
    } else if (flag === "--observer" && value) {
      options.observer = value;
      index += 1;
    } else if (flag === "--target" && value) {
      options.target = value;
      index += 1;
    } else {
      usage();
      throw new Error(`unknown or incomplete option: ${flag}`);
    }
  }
  if (!Number.isSafeInteger(options.timeoutMs) || options.timeoutMs < 1000) throw new Error("--timeout-ms must be at least 1000");
  const driver = customDriver.length ? customDriver : [process.execPath, resolve(scriptDir, "browser-driver.mjs")];
  return { options, driver };
}

function timestampSlug(date = new Date()) {
  return date.toISOString().replace(/[-:.TZ]/g, "").slice(0, 14);
}

function writeJson(path, value) {
  writeFileSync(path, `${JSON.stringify(value, null, 2)}\n`, "utf8");
}

function parseObserverOutput(path) {
  if (!existsSync(path)) return { events: [], malformed: 0, missing: true };
  let malformed = 0;
  const events = [];
  for (const line of readFileSync(path, "utf8").split(/\r?\n/).filter(Boolean)) {
    try {
      const value = JSON.parse(line);
      if (!value || typeof value !== "object" || Array.isArray(value)) malformed += 1;
      else events.push(value);
    } catch {
      malformed += 1;
    }
  }
  return { events, malformed, missing: false };
}

function parseTargetOutput(path) {
  if (!existsSync(path)) return { value: null, malformed: 0, missing: true };
  try {
    const value = JSON.parse(readFileSync(path, "utf8"));
    return { value: value && typeof value === "object" && !Array.isArray(value) ? value : null, malformed: value && typeof value === "object" && !Array.isArray(value) ? 0 : 1, missing: false };
  } catch {
    return { value: null, malformed: 1, missing: false };
  }
}

function parseBrowserOutput(path) {
  if (!existsSync(path)) return { value: null, malformed: 0, missing: true };
  try {
    const value = JSON.parse(readFileSync(path, "utf8"));
    return { value: value && typeof value === "object" && !Array.isArray(value) ? value : null, malformed: value && typeof value === "object" && !Array.isArray(value) ? 0 : 1, missing: false };
  } catch {
    return { value: null, malformed: 1, missing: false };
  }
}

async function waitForFile(path, timeoutMs, child = null) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (existsSync(path)) return true;
    if (child && (childErrors.has(child) || child.exitCode !== null || child.signalCode !== null)) return false;
    await sleep(25);
  }
  return false;
}

function compileObserver(source, binary) {
  mkdirSync(dirname(binary), { recursive: true });
  execFileSync("swiftc", [source, "-O", "-o", binary], { stdio: "inherit" });
}

function compileTarget(source, binary) {
  mkdirSync(dirname(binary), { recursive: true });
  execFileSync("swiftc", [source, "-O", "-framework", "AppKit", "-framework", "CoreGraphics", "-o", binary], { stdio: "inherit" });
}

function killChild(child) {
  if (child.exitCode !== null || child.signalCode !== null) return;
  terminateDriverGroup(child, "SIGTERM");
  setTimeout(() => {
    if (child.exitCode === null && child.signalCode === null) terminateDriverGroup(child, "SIGKILL");
  }, 2_000).unref();
}

function terminateDriverGroup(child, signal) {
  // The driver owns a detached process group so a timeout cannot leave a
  // headless Chrome/WebRTC child alive after Node is terminated. Native
  // observer/target children are not detached; their group kill falls back to
  // the direct child signal.
  if (child?.pid) {
    try {
      process.kill(-child.pid, signal);
      return;
    } catch {
      // Not a process-group leader; use the direct child below.
    }
  }
  try { child?.kill(signal); } catch { /* already exited */ }
}

function childResult(child) {
  return new Promise((resolvePromise) => {
    let settled = false;
    const finish = result => {
      if (settled) return;
      settled = true;
      resolvePromise(result);
    };
    if (child.exitCode !== null || child.signalCode !== null) {
      finish({ code: child.exitCode, signal: child.signalCode, error: null });
      return;
    }
    child.once("close", (code, signal) => finish({ code, signal, error: null }));
    child.once("error", error => {
      childErrors.set(child, error);
      finish({ code: null, signal: null, error: error instanceof Error ? error.message : String(error) });
    });
  });
}

async function awaitChildWithGrace(child, resultPromise, graceMs = CLEANUP_GRACE_MS) {
  let timer;
  const timeout = new Promise(resolvePromise => {
    timer = setTimeout(() => resolvePromise(null), graceMs);
  });
  const result = await Promise.race([resultPromise, timeout]);
  if (timer) clearTimeout(timer);
  if (result) return { result, forced: false };

  killChild(child);
  const forcedResult = await Promise.race([resultPromise, sleep(2_500).then(() => null)]);
  if (forcedResult) return { result: forcedResult, forced: true };

  // killChild schedules SIGKILL after two seconds; make the final escalation
  // explicit before returning a bounded synthetic result to the caller.
  terminateDriverGroup(child, "SIGKILL");
  const finalResult = await Promise.race([resultPromise, sleep(500).then(() => null)]);
  return {
    result: finalResult ?? { code: null, signal: "SIGKILL", error: "child did not exit after cleanup force-kill" },
    forced: true,
  };
}

async function main() {
  const startedAt = new Date();
  const { options, driver } = parseArgs(process.argv.slice(2));
  const outputDir = resolve(options.outputDir ?? resolve(repoRoot, "artifacts/e2e/browser-control-macos", timestampSlug(startedAt)));
  mkdirSync(outputDir, { recursive: true });
  const reportPath = resolve(outputDir, "report.json");
  const markdownPath = resolve(outputDir, "report.md");
  const browserOutput = resolve(outputDir, "browser-driver.json");
  const observerOutput = resolve(outputDir, "macos-events.jsonl");
  const observerReady = resolve(outputDir, "observer.ready");
  const observerStop = resolve(outputDir, "observer.stop");
  const observerSource = resolve(scriptDir, "MacosInputObserver.swift");
  const observerBinary = resolve(options.observer ?? resolve(outputDir, "MacosInputObserver"));
  const targetOutput = resolve(outputDir, "control-target.json");
  const targetReady = resolve(outputDir, "control-target.ready");
  const targetStop = resolve(outputDir, "control-target.stop");
  const targetActivate = resolve(outputDir, "control-target.activate");
  const nativeTimeoutMs = options.timeoutMs + 15_000;
  const targetSource = resolve(scriptDir, "MacosControlTarget.swift");
  const targetBinary = resolve(options.target ?? resolve(outputDir, "MacosControlTarget"));

  const report = {
    schema_version: 1,
    status: "failed",
    platform: process.platform,
    started_at: startedAt.toISOString(),
    finished_at: null,
    output_dir: outputDir,
    observer: { source: observerSource, binary: observerBinary, output: observerOutput, ready: observerReady, stop: observerStop, service_pid: null, exit_code: null, signal: null, stderr: "" },
    target: { source: targetSource, binary: targetBinary, output: targetOutput, ready: targetReady, stop: targetStop, activate: targetActivate, service_pid: null, native_timeout_ms: nativeTimeoutMs, exit_code: null, signal: null, stderr: "" },
    driver: { command: basename(driver[0]), exit_code: null, signal: null, spawn_error: null, stderr: "" },
    cleanup_forced: false,
    events: [],
    target_events: [],
    browser_driver: null,
    parse_errors: { browser: 0, target: 0, observer: 0, browser_missing: false, observer_missing: false, target_missing: false },
    assertions: [],
    blocked_reason: null,
    error: null,
  };

  if (process.platform !== "darwin") {
    report.status = "blocked";
    report.blocked_reason = "macOS-only browser control acceptance requires Darwin";
    report.finished_at = new Date().toISOString();
    writeJson(reportPath, report);
    throw Object.assign(new Error(report.blocked_reason), { exitCode: 2 });
  }

  let preflight;
  try {
    preflight = await inspectLocalTarget({
      expectedDeviceId: process.env.MRD_BROWSER_DEVICE_ID,
      timeoutMs: Math.min(options.timeoutMs, 5_000),
      repoRoot,
    });
  } catch (error) {
    report.status = "blocked";
    report.blocked_reason = `local mrd-service preflight failed: ${error instanceof Error ? error.message : String(error)}`;
    report.finished_at = new Date().toISOString();
    writeJson(reportPath, report);
    throw Object.assign(new Error(report.blocked_reason), { exitCode: 2 });
  }
  report.preflight = {
    ok: preflight.ok,
    endpoint: preflight.endpoint,
    checks: preflight.checks,
    public_server: { api_url: preflight.public_server.api_url, device_registered: preflight.public_server.device_registered, device_id: preflight.public_server.device_id, signaling_state: preflight.public_server.signaling_state },
    process: preflight.process,
    error: preflight.error,
  };
  const configuredServicePid = Number(process.env.MRD_SERVICE_PID ?? 0);
  const servicePid = configuredServicePid > 0 ? configuredServicePid : Number(preflight.process.pid ?? 0);
  if (!preflight.ok || !Number.isSafeInteger(servicePid) || servicePid <= 0 || (configuredServicePid > 0 && configuredServicePid !== preflight.process.pid)) {
    report.status = "blocked";
    report.blocked_reason = !preflight.ok
      ? "local mrd-service preflight did not prove a healthy registered target"
      : configuredServicePid > 0 && configuredServicePid !== preflight.process.pid
        ? "MRD_SERVICE_PID does not match the local mrd-service PID"
        : "local mrd-service PID is unavailable";
    report.finished_at = new Date().toISOString();
    writeJson(reportPath, report);
    throw Object.assign(new Error(report.blocked_reason), { exitCode: 2 });
  }
  report.observer.service_pid = servicePid;
  report.target.service_pid = servicePid;

  // A caller may intentionally reuse an evidence directory.  Do not let an
  // old ready/stop marker make this run skip observer startup or finish early.
  for (const marker of [observerReady, observerStop, observerOutput, targetReady, targetStop, targetActivate, targetOutput, browserOutput]) {
    try { unlinkSync(marker); } catch (error) { if (error?.code !== "ENOENT") throw error; }
  }

  let target;
  let targetStderr = "";
  let targetResultPromise;
  let observer;
  try {
    if (!options.target) compileTarget(targetSource, targetBinary);
    target = spawn(targetBinary, ["--output", targetOutput, "--ready", targetReady, "--stop", targetStop, "--service-pid", String(servicePid), "--activate", targetActivate, "--timeout-ms", String(nativeTimeoutMs)], { stdio: ["ignore", "ignore", "pipe"] });
    target.stderr.setEncoding("utf8");
    target.stderr.on("data", (chunk) => { targetStderr += chunk; });
    targetResultPromise = childResult(target);
  } catch (error) {
    report.error = error instanceof Error ? error.message : String(error);
    report.finished_at = new Date().toISOString();
    writeJson(reportPath, report);
    throw error;
  }
  const targetReadyOk = await waitForFile(targetReady, Math.min(options.timeoutMs, 15_000), target);
  if (!targetReadyOk) {
    killChild(target);
    const targetCleanup = await awaitChildWithGrace(target, targetResultPromise);
    const targetResult = targetCleanup.result;
    report.cleanup_forced = targetCleanup.forced;
    report.status = targetCleanup.forced ? "failed" : targetResult.code === 2 ? "blocked" : "failed";
    report.blocked_reason = targetCleanup.forced || targetResult.code !== 2
      ? null
      : "The AppKit control target could not access an active macOS display";
    report.error = targetCleanup.forced
      ? "macOS AppKit control target required forced cleanup"
      : report.blocked_reason ?? "macOS AppKit control target did not become ready";
    report.target.exit_code = targetResult.code;
    report.target.signal = targetResult.signal;
    report.target.stderr = targetStderr;
    report.finished_at = new Date().toISOString();
    writeJson(reportPath, report);
    throw Object.assign(new Error(report.error), { exitCode: report.status === "blocked" ? 2 : 1 });
  }

  try {
    if (!options.observer) compileObserver(observerSource, observerBinary);
    observer = spawn(observerBinary, ["--output", observerOutput, "--ready", observerReady, "--stop", observerStop, "--service-pid", String(servicePid), "--timeout-ms", String(nativeTimeoutMs)], { stdio: ["ignore", "ignore", "pipe"] });
  } catch (error) {
    if (target) {
      writeFileSync(targetStop, "stop\n", "utf8");
      killChild(target);
      const targetCleanup = await awaitChildWithGrace(target, targetResultPromise);
      report.cleanup_forced = targetCleanup.forced;
    }
    report.error = error instanceof Error ? error.message : String(error);
    report.target.stderr = targetStderr;
    report.finished_at = new Date().toISOString();
    writeJson(reportPath, report);
    throw error;
  }
  let observerStderr = "";
  observer.stderr.setEncoding("utf8");
  observer.stderr.on("data", (chunk) => { observerStderr += chunk; });
  const observerResultPromise = childResult(observer);

  const ready = await waitForFile(observerReady, Math.min(options.timeoutMs, 10_000), observer);
  if (!ready) {
    killChild(observer);
    writeFileSync(targetStop, "stop\n", "utf8");
    killChild(target);
    const observerCleanup = await awaitChildWithGrace(observer, observerResultPromise);
    const targetCleanup = await awaitChildWithGrace(target, targetResultPromise);
    const targetResult = targetCleanup.result;
    report.cleanup_forced = observerCleanup.forced || targetCleanup.forced;
    report.status = report.cleanup_forced ? "failed" : observer.exitCode === 2 ? "blocked" : "failed";
    report.blocked_reason = report.cleanup_forced || observer.exitCode !== 2
      ? null
      : "Input Monitoring permission is unavailable to the observer";
    report.error = report.cleanup_forced
      ? "macOS event observer or target required forced cleanup"
      : report.blocked_reason ?? "macOS event observer did not become ready";
    report.observer.exit_code = observer.exitCode;
    report.observer.signal = observer.signalCode;
    report.observer.stderr = observerStderr;
    report.target.exit_code = targetResult.code;
    report.target.signal = targetResult.signal;
    report.target.stderr = targetStderr;
    report.finished_at = new Date().toISOString();
    writeJson(reportPath, report);
    throw Object.assign(new Error(report.error), { exitCode: report.status === "blocked" ? 2 : 1 });
  }

  const driverEnv = {
    ...process.env,
    MRD_MACOS_OBSERVER_OUTPUT: observerOutput,
    MRD_MACOS_OBSERVER_READY: observerReady,
    MRD_MACOS_BROWSER_CONTROL_REPORT_DIR: outputDir,
    MRD_MACOS_CONTROL_TARGET_READY: targetReady,
    MRD_MACOS_CONTROL_TARGET_OUTPUT: targetOutput,
    MRD_MACOS_CONTROL_TARGET_ACTIVATE: targetActivate,
  };
  const driverProcess = spawn(driver[0], driver.slice(1), { cwd: repoRoot, env: driverEnv, detached: true, stdio: ["inherit", "pipe", "pipe"] });
  let driverStderr = "";
  driverProcess.stderr.setEncoding("utf8");
  driverProcess.stderr.on("data", (chunk) => { driverStderr += chunk; process.stderr.write(chunk); });
  driverProcess.stdout.pipe(process.stdout);
  const driverResult = await new Promise((resolvePromise) => {
    let settled = false;
    let timedOut = false;
    let timeout;
    let forceKill;
    const finish = result => {
      if (settled) return;
      settled = true;
      if (timeout) clearTimeout(timeout);
      if (forceKill) clearTimeout(forceKill);
      resolvePromise(result);
    };
    timeout = setTimeout(() => {
      // Keep the driver alive for its SIGTERM cleanup path. The native
      // observer/target have a separate cleanup allowance and are stopped
      // only after this close event (or the bounded force-kill grace).
      timedOut = true;
      terminateDriverGroup(driverProcess, "SIGTERM");
      forceKill = setTimeout(() => {
        terminateDriverGroup(driverProcess, "SIGKILL");
      }, 5_000);
    }, options.timeoutMs);
    driverProcess.once("close", (code, signal) => {
      finish({ code, signal, timedOut, spawnError: null });
    });
    driverProcess.once("error", error => { finish({ code: null, signal: null, timedOut: false, spawnError: error instanceof Error ? error.message : String(error) }); });
  });
  report.driver.exit_code = driverResult.code;
  report.driver.signal = driverResult.signal;
  report.driver.stderr = driverStderr;
  report.driver.spawn_error = driverResult.spawnError;
  if (driverResult.timedOut || driverResult.code !== 0 || driverResult.spawnError) terminateDriverGroup(driverProcess, "SIGTERM");

  // The observer must remain alive through the driver's releaseInputs/close
  // cleanup. The driver cannot cause a false pass by merely reaching an
  // event count; this explicit marker is the only normal stop.
  try {
    writeFileSync(observerStop, "stop\n", "utf8");
    writeFileSync(targetStop, "stop\n", "utf8");
  } catch (error) {
    report.error = `unable to stop macOS event observer: ${error instanceof Error ? error.message : String(error)}`;
  }

  const observerCleanup = await awaitChildWithGrace(observer, observerResultPromise);
  const targetCleanup = await awaitChildWithGrace(target, targetResultPromise);
  const observerResult = observerCleanup.result;
  const targetResult = targetCleanup.result;
  report.cleanup_forced = observerCleanup.forced || targetCleanup.forced;
  report.observer.exit_code = observerResult.code;
  report.observer.signal = observerResult.signal;
  report.observer.stderr = observerStderr;
  report.target.exit_code = targetResult.code;
  report.target.signal = targetResult.signal;
  report.target.stderr = targetStderr;
  const observerEvidence = parseObserverOutput(observerOutput);
  report.events = observerEvidence.events;
  const browserParseState = parseBrowserOutput(browserOutput);
  report.browser_driver = browserParseState.value;
  const targetParseState = parseTargetOutput(targetOutput);
  const targetEvidence = targetParseState.value;
  report.target_events = Array.isArray(targetEvidence?.records) ? targetEvidence.records : [];
  report.parse_errors = { browser: browserParseState.malformed, target: targetParseState.malformed, observer: observerEvidence.malformed, browser_missing: browserParseState.missing, observer_missing: observerEvidence.missing, target_missing: targetParseState.missing };
  const eventResult = eventAssertions(report.events, servicePid, observerEvidence);
  const targetResultAssertions = targetAssertions(report.target_events, targetEvidence, servicePid, targetParseState);
  const browserResult = browserAssertions(report.browser_driver, browserParseState);
  report.assertions = [...eventResult.assertions, ...targetResultAssertions.assertions, ...browserResult.assertions];

  if (report.cleanup_forced) {
    report.error = "native observer or target required forced cleanup after the 3s grace period";
  } else if (observerResult.code === 2) {
    report.status = "blocked";
    report.blocked_reason = "Input Monitoring permission is unavailable to the observer";
  } else if (driverResult.timedOut) {
    report.error = `browser driver timed out after ${options.timeoutMs}ms`;
  } else if (driverResult.spawnError) {
    report.error = `browser driver could not start: ${driverResult.spawnError}`;
  } else if (driverResult.code === 2) {
    report.status = "blocked";
    report.blocked_reason = report.browser_driver?.blocked_reason ?? "browser driver reported a blocked prerequisite";
  } else if (driverResult.code !== 0) {
    report.error = `browser driver exited with code ${driverResult.code ?? "unknown"}`;
  } else if (observerResult.code !== 0) {
    report.error = `macOS event observer exited with code ${observerResult.code ?? "unknown"}`;
  } else if (targetResult.code !== 0) {
    report.error = `macOS AppKit control target exited with code ${targetResult.code ?? "unknown"}`;
  } else if (!eventResult.passed || !targetResultAssertions.passed || !browserResult.passed) {
    report.error = "browser driver completed but the browser, PID-filtered observer, or foreground receiver assertions failed";
  } else if (report.error) {
    // Preserve an earlier cleanup/stop-marker failure; it must never be
    // overwritten by the success branch just because native children exited.
  } else {
    report.status = "passed";
  }
  report.finished_at = new Date().toISOString();
  writeJson(reportPath, report);
  const markdown = [
    "# macOS browser control acceptance",
    "",
    `- Status: **${report.status}**`,
    `- Driver: \`${report.driver.command}\` (exit ${report.driver.exit_code ?? "unknown"})`,
    `- Tagged events: ${report.events.length}`,
    `- Evidence: \`${reportPath}\``,
    "",
    ...report.assertions.map((assertion) => `- ${assertion.passed ? "PASS" : "FAIL"} ${assertion.name}: ${assertion.detail}`),
    report.error ? `\nError: ${report.error}` : "",
    report.blocked_reason ? `\nBlocked: ${report.blocked_reason}` : "",
    "",
  ].join("\n");
  writeFileSync(markdownPath, markdown, "utf8");
  if (report.status === "blocked") process.exitCode = 2;
  else if (report.status !== "passed") process.exitCode = 1;
}

main().catch((error) => {
  if (error?.exitCode !== undefined) process.exitCode = error.exitCode;
  else process.exitCode = 1;
});
