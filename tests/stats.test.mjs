import { test } from "node:test";
import assert from "node:assert/strict";
import { niceCeiling, segments } from "../static/stats.mjs";

test("rounds the top of a graph up to a tidy number", () => {
  assert.deepEqual([0, 0.7, 3, 14, 100, 101].map(niceCeiling), [1, 1, 5, 20, 100, 200]);
});

test("breaks a line where samples are missing", () => {
  const at = minute => ({ at: new Date(Date.UTC(2026, 0, 1, 0, minute)).toISOString() });
  const parts = segments([at(0), at(5), at(30), at(35)], 5 * 60e3);
  assert.deepEqual(parts.map(part => part.length), [2, 2]);
});