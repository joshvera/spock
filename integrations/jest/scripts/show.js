"use strict";

const { spawnSync } = require("node:child_process");
const path = require("node:path");

const root = path.join(__dirname, "..");
const jestBin = path.join(root, "node_modules", ".bin", "jest");

function run(args) {
  const child = spawnSync(jestBin, ["--runInBand", ...args], {
    cwd: root,
    encoding: "utf8",
    shell: false,
    env: process.env,
  });
  process.stdout.write(child.stdout || "");
  process.stderr.write(child.stderr || "");
  return child;
}

const green = run(["tests/conformance.test.js"]);
if (green.status !== 0) {
  process.stderr.write("conformance suite failed\n");
  process.exit(green.status === null ? 1 : green.status);
}

const red = run(["tests/intentional-divergence.test.js"]);
const output = `${red.stdout || ""}\n${red.stderr || ""}`;
const showedDivergence = output.includes("diverges") && output.includes("exit 14");
if (red.status !== 1 || !showedDivergence) {
  process.stderr.write(
    "intentional divergence did not fail as a spock trace diverges exit 14\n",
  );
  process.exit(1);
}

process.stdout.write("green conformance passed; intentional divergence failed (Jest exit 1, spock exit 14)\n");
