"use strict";

const { existsSync } = require("node:fs");
const { join } = require("node:path");

const PLATFORMS = {
  "darwin:arm64": "darwin-arm64/spock",
  "darwin:x64": "darwin-x64/spock",
  "linux:x64": "linux-x64/spock",
  "linux:arm64": "linux-arm64/spock",
  "win32:x64": "win32-x64/spock.exe",
};

module.exports = function bundledBinary() {
  const key = `${process.platform}:${process.arch}`;
  const rel = PLATFORMS[key];
  if (!rel) {
    throw new Error(
      `spock-cli: no prebuilt binary for ${process.platform}/${process.arch}.\n` +
        "Install with npm (npm install -g spock-cli), or from source with: cargo install spock-cli"
    );
  }

  const bin = join(__dirname, "..", "vendor", rel);
  if (!existsSync(bin)) {
    throw new Error(
      `spock-cli: bundled binary missing at ${bin}.\n` +
        "Reinstall with npm (npm install -g spock-cli), or build from source with: cargo install spock-cli"
    );
  }
  return bin;
};
