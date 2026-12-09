"use strict";

const os = require("node:os");
const path = require("node:path");

module.exports = {
  testEnvironment: "node",
  testMatch: ["<rootDir>/tests/**/*.test.js"],
  cacheDirectory: process.env.JEST_CACHE_DIR || path.join(os.tmpdir(), "spock-jest-cache"),
  slowTestThreshold: 15,
};
