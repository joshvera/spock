"use strict";

module.exports = {
  testEnvironment: "node",
  setupFilesAfterEnv: ["<rootDir>/dist/cjs/setup.js"],
  testMatch: ["<rootDir>/tests/**/*.test.cjs"],
};
