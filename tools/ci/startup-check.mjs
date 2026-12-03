// Cross-platform CI startup-check runner for Oxide (debug and packaged builds).
import { spawn } from "node:child_process";
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const STARTUP_READY_LINE = "OXIDE_STARTUP_READY";
export const DEFAULT_TIMEOUT_MS = 30_000;

const VULKAN_ICD_DIR = "/usr/share/vulkan/icd.d";

/** Finds the Mesa lavapipe software Vulkan ICD JSON on Linux, if installed. */
export function defaultFindLavapipeIcd() {
  try {
    const entries = readdirSync(VULKAN_ICD_DIR).sort();
    const match = entries.find((name) => name.startsWith("lvp_icd") && name.endsWith(".json"));
    return match ? join(VULKAN_ICD_DIR, match) : null;
  } catch {
    return null;
  }
}

function formatCapturedOutput(stdout, stderr) {
  const parts = [];
  if (stderr.trim()) parts.push(`stderr:\n${stderr.trim()}`);
  if (stdout.trim()) parts.push(`stdout:\n${stdout.trim()}`);
  return parts.length > 0 ? `\n${parts.join("\n")}` : "";
}

/**
 * Runs `binary` with `OXIDE_STARTUP_CHECK=1` and a fresh temporary home directory,
 * failing within `timeoutMs` if it hangs, exits non-zero, or omits `OXIDE_STARTUP_READY`.
 */
export function runStartupCheck({
  osLabel,
  binary,
  args = [],
  timeoutMs = DEFAULT_TIMEOUT_MS,
  platform = process.platform,
  useXvfb = platform === "linux",
  env = process.env,
  findLavapipeIcd = defaultFindLavapipeIcd,
  spawnImpl = spawn,
}) {
  if (!osLabel) throw new Error("osLabel is required for startup check");
  if (!binary) throw new Error(`binary is required for startup check on ${osLabel}`);

  const tempHome = mkdtempSync(join(tmpdir(), "oxide-startup-check-"));
  const childEnv = {
    ...env,
    OXIDE_STARTUP_CHECK: "1",
    HOME: tempHome,
    USERPROFILE: tempHome,
  };

  if (platform === "linux") {
    delete childEnv.WAYLAND_DISPLAY;
    const lavapipe = findLavapipeIcd();
    if (lavapipe) {
      childEnv.VK_ICD_FILENAMES ??= lavapipe;
      childEnv.VK_DRIVER_FILES ??= lavapipe;
    }
  }

  const command = useXvfb ? "xvfb-run" : binary;
  const commandArgs = useXvfb ? ["-a", binary, ...args] : args;

  return new Promise((resolvePromise, rejectPromise) => {
    let stdout = "";
    let stderr = "";
    let timedOut = false;
    let settled = false;

    const cleanup = () => {
      try {
        rmSync(tempHome, { recursive: true, force: true });
      } catch {
        // Best-effort cleanup of the temporary home directory.
      }
    };

    const finish = (err) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      cleanup();
      if (err) rejectPromise(err);
      else resolvePromise({ stdout, stderr, tempHome });
    };

    const child = spawnImpl(command, commandArgs, {
      env: childEnv,
      stdio: ["ignore", "pipe", "pipe"],
    });

    child.stdout?.on("data", (chunk) => {
      stdout += chunk.toString();
    });
    child.stderr?.on("data", (chunk) => {
      stderr += chunk.toString();
    });

    const timer = setTimeout(() => {
      timedOut = true;
      try {
        child.kill(platform === "win32" ? undefined : "SIGKILL");
      } catch {
        // Ignore if the process already exited.
      }
    }, timeoutMs);

    child.on("error", (err) => {
      finish(new Error(`Oxide startup check failed to launch on ${osLabel}: ${err.message}`));
    });

    child.on("close", (code, signal) => {
      const output = formatCapturedOutput(stdout, stderr);
      if (timedOut) {
        finish(
          new Error(
            `Oxide startup check timed out after ${timeoutMs}ms on ${osLabel}.${output}`,
          ),
        );
        return;
      }
      if (code !== 0 || signal !== null) {
        const status = code !== null ? `exit ${code}` : `signal ${signal}`;
        finish(new Error(`Oxide startup check failed on ${osLabel} (${status}).${output}`));
        return;
      }
      const hasReadyLine = stdout
        .split(/\r?\n/)
        .some((line) => line.trim() === STARTUP_READY_LINE);
      if (!hasReadyLine) {
        finish(
          new Error(
            `Oxide startup check on ${osLabel} exited 0 without printing ${STARTUP_READY_LINE}.${output}`,
          ),
        );
        return;
      }
      finish(null);
    });
  });
}

function parseCliArgs(argv) {
  let osLabel = "";
  let binary = "";
  let timeoutMs = DEFAULT_TIMEOUT_MS;
  let useXvfb = process.platform === "linux";

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--os") osLabel = argv[++i] ?? "";
    else if (arg === "--binary") binary = argv[++i] ?? "";
    else if (arg === "--timeout-ms") timeoutMs = Number(argv[++i]);
    else if (arg === "--no-xvfb") useXvfb = false;
    else throw new Error(`Unknown argument: ${arg}`);
  }
  return { osLabel, binary, timeoutMs, useXvfb };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const opts = parseCliArgs(process.argv.slice(2));
  runStartupCheck(opts)
    .then(({ stdout }) => {
      if (stdout.trim()) process.stdout.write(stdout);
      console.log(`Oxide startup check passed on ${opts.osLabel}.`);
    })
    .catch((err) => {
      const firstLine = err.message.split("\n", 1)[0];
      console.error(`::error::${firstLine}`);
      console.error(err.message);
      process.exit(1);
    });
}
