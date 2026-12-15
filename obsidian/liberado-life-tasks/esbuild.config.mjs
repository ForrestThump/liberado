import esbuild from "esbuild";
import { rm } from "node:fs/promises";

if (process.argv.includes("--tests")) {
  const outdir = "node_modules/.cache/liberado-life-tasks-tests";
  await rm(outdir, { recursive: true, force: true });
  await esbuild.build({
    entryPoints: ["render-check.ts", "view-model.test.ts"],
    bundle: true,
    platform: "node",
    format: "cjs",
    target: "node18",
    outdir,
    logLevel: "info",
  });
} else {
  await esbuild.build({
    entryPoints: ["main.ts"],
    bundle: true,
    external: ["obsidian"],
    format: "cjs",
    target: "es2020",
    outfile: "main.js",
    treeShaking: true,
    logLevel: "info",
  });
}
