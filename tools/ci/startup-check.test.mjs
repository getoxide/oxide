import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { runStartupCheck, STARTUP_READY_LINE } from "./startup-check.mjs";

const REPO_ROOT = fileURLToPath(new URL("../..", import.meta.url));

test("runStartupCheck passes when binary prints ready line, uses a fresh temp home, and exits 0", async () => {
  let capturedHome = "";
  const result = await runStartupCheck({
    osLabel: "linux",
    binary: process.execPath,
    args: [
      "-e",
      [
        "const fs = require('node:fs');",
        "const path = require('node:path');",
        "if (process.env.OXIDE_STARTUP_CHECK !== '1') process.exit(2);",
        "if (!process.env.HOME || process.env.HOME !== process.env.USERPROFILE) process.exit(3);",
        "fs.writeFileSync(path.join(process.env.HOME, 'marker'), 'ok');",
        `console.log(${JSON.stringify(STARTUP_READY_LINE)});`,
        "console.log('HOME=' + process.env.HOME);",
      ].join(" "),
    ],
    useXvfb: false,
    platform: "linux",
    findLavapipeIcd: () => "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
  });

  const homeLine = result.stdout
    .split(/\r?\n/)
    .find((line) => line.startsWith("HOME="));
  assert.ok(homeLine, "expected child to print HOME");
  capturedHome = homeLine.slice("HOME=".length);
  assert.ok(capturedHome.includes("oxide-startup-check-"), "expected fresh temp home");
  assert.equal(existsSync(capturedHome), false, "temp home should be cleaned up after exit");
  assert.equal(result.tempHome, capturedHome);
});

test("runStartupCheck fails with OS name and error when binary exits non-zero", async () => {
  await assert.rejects(
    () =>
      runStartupCheck({
        osLabel: "windows-x64",
        binary: process.execPath,
        args: ["-e", "console.error('panicked at startup'); process.exit(101);"],
        useXvfb: false,
        platform: "win32",
      }),
    (err) => {
      assert.match(err.message, /windows-x64/);
      assert.match(err.message, /exit 101/);
      assert.match(err.message, /panicked at startup/);
      return true;
    },
  );
});

test("runStartupCheck fails with OS name when binary exits 0 without ready line", async () => {
  await assert.rejects(
    () =>
      runStartupCheck({
        osLabel: "macos-aarch64",
        binary: process.execPath,
        args: ["-e", "console.log('something else');"],
        useXvfb: false,
        platform: "darwin",
      }),
    (err) => {
      assert.match(err.message, /macos-aarch64/);
      assert.match(err.message, new RegExp(STARTUP_READY_LINE));
      return true;
    },
  );
});

test("runStartupCheck cuts off a hang within a bounded timeout and names the OS", async () => {
  await assert.rejects(
    () =>
      runStartupCheck({
        osLabel: "linux-x64",
        binary: process.execPath,
        args: ["-e", "setInterval(() => {}, 1000);"],
        timeoutMs: 150,
        useXvfb: false,
        platform: "linux",
      }),
    (err) => {
      assert.match(err.message, /linux-x64/);
      assert.match(err.message, /timed out/i);
      assert.match(err.message, /150ms/);
      return true;
    },
  );
});

test("runStartupCheck wraps with xvfb-run and sets software Vulkan ICD on Linux", async () => {
  let seenCmd = "";
  let seenArgs = [];
  let seenEnv = {};

  const fakeSpawn = (cmd, args, opts) => {
    seenCmd = cmd;
    seenArgs = args;
    seenEnv = opts.env;
    return {
      stdout: {
        on(event, cb) {
          if (event === "data") cb(Buffer.from(`${STARTUP_READY_LINE}\n`));
        },
      },
      stderr: { on() {} },
      on(event, cb) {
        if (event === "close") setImmediate(() => cb(0, null));
      },
      kill() {},
    };
  };

  await runStartupCheck({
    osLabel: "linux",
    binary: join(REPO_ROOT, "target/debug/oxide-app"),
    platform: "linux",
    useXvfb: true,
    env: { PATH: "/usr/bin", WAYLAND_DISPLAY: "wayland-0" },
    findLavapipeIcd: () => "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
    spawnImpl: fakeSpawn,
  });

  assert.equal(seenCmd, "xvfb-run");
  assert.equal(seenArgs[0], "-a");
  assert.equal(seenArgs[1], join(REPO_ROOT, "target/debug/oxide-app"));
  assert.equal(seenEnv.OXIDE_STARTUP_CHECK, "1");
  assert.equal(seenEnv.WAYLAND_DISPLAY, undefined);
  assert.equal(seenEnv.VK_ICD_FILENAMES, "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json");
  assert.equal(seenEnv.VK_DRIVER_FILES, "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json");
});
