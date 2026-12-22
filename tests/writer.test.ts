import assert from "node:assert/strict";
import { test } from "node:test";
import { MonitorWriter } from "../src/writer.ts";

const tick = () => new Promise<void>((resolve) => setImmediate(resolve));

/** Befehle, die erst enden, wenn der Test sie freigibt. */
function harness() {
  const writer = new MonitorWriter();
  const started: string[] = [];
  const settled: string[] = [];
  const release: Array<(error?: Error) => void> = [];
  const send = (key: string, value: number) =>
    writer.submit(
      key,
      () =>
        new Promise<void>((resolve, reject) => {
          started.push(`${key}=${value}`);
          release.push((error) => (error ? reject(error) : resolve()));
        }),
      () => settled.push(key),
    );
  return { writer, started, settled, release, send };
}

test("sends one write at a time and only the newest waiting value", async () => {
  const h = harness();
  for (const value of [1, 2, 3, 4]) h.send("brightness", value);
  assert.deepEqual(h.started, ["brightness=1"]);
  h.release[0]();
  await tick();
  assert.deepEqual(h.started, ["brightness=1", "brightness=4"]);
  assert.equal(h.writer.busy("brightness"), true);
  h.release[1]();
  await tick();
  assert.equal(h.writer.busy("brightness"), false);
  assert.equal(h.started.length, 2);
});

test("controls of one monitor share the queue without dropping each other", async () => {
  const h = harness();
  h.send("brightness", 1);
  h.send("contrast", 5);
  h.send("brightness", 2);
  assert.deepEqual(h.started, ["brightness=1"]);
  h.release[0]();
  await tick();
  h.release[1]();
  await tick();
  assert.deepEqual([...h.started].sort(), [
    "brightness=1",
    "brightness=2",
    "contrast=5",
  ]);
});

test("a failed write does not block the next one", async () => {
  const h = harness();
  h.send("brightness", 1);
  h.send("brightness", 2);
  const original = console.error;
  console.error = () => {};
  h.release[0](new Error("failed"));
  await tick();
  console.error = original;
  assert.deepEqual(h.started, ["brightness=1", "brightness=2"]);
  assert.deepEqual(h.settled, ["brightness"]);
});
