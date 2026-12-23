import assert from "node:assert/strict";
import test from "node:test";
import { joinWatch } from "../src/lib/joinWatch.ts";

test("a lagged socket recovers a missed launch without polling on every gap", async () => {
  let now = 0, reads = 0;
  const received: string[][] = [];
  const pending = Promise.withResolvers<string[]>();
  const watch = joinWatch(() => {
    reads++;
    return pending.promise;
  }, rows => received.push(rows), () => false, () => now);
  watch.pushed();
  for (now of [1000, 2000, 3000]) {
    watch.gap();
    await watch.check();
  }
  assert.equal(reads, 0);
  now = 4000;
  const refresh = watch.check();
  watch.gap();
  pending.resolve(["joined"]);
  await refresh;
  now = 12000;
  await watch.check();
  assert.deepEqual(received, [["joined"]]);
  assert.equal(reads, 1);
});

test("a buffered full list cancels gap recovery even if the tab was hidden", async () => {
  let now = 0, visible = false;
  const watch = joinWatch(async () => assert.fail("unexpected read"), () => {},
    () => false, () => now, () => visible);
  watch.gap();
  now = 60000;
  await watch.check();
  watch.pushed();
  visible = true;
  now += 5000;
  await watch.check();
});

test("a reconnect recovers a missed final push and invalidates the old socket read", async () => {
  let now = 0, reads = 0;
  const stale = Promise.withResolvers<string[]>();
  const received: string[][] = [];
  const watch = joinWatch(async () => ++reads === 1 ? stale.promise : ["ready"],
    rows => received.push(rows), () => false, () => now);
  watch.reconnected();
  const first = watch.check();
  watch.reconnected();
  stale.resolve(["replicating"]);
  await first;
  assert.equal(watch.revision(), 0, "a reconnect alone is not a newer snapshot");
  await watch.check();
  assert.equal(watch.revision(), 1, "a recovered list supersedes a pending startup snapshot");
  now += 8000;
  await watch.check();
  assert.equal(reads, 2);
  assert.deepEqual(received, [["ready"]]);
});

test("a hidden reconnect waits for visibility and a newer push cancels recovery", async () => {
  let visible = false, now = 0;
  const watch = joinWatch(async () => assert.fail("unexpected read"),
    () => assert.fail("unexpected snapshot"), () => false, () => now, () => visible);
  watch.reconnected();
  await watch.check();
  watch.pushed();
  visible = true;
  now += 8000;
  await watch.check();
});

test("returning after a background launch recovers a missed first update", async () => {
  let now = 0, visible = false, reads = 0;
  const received: string[][] = [];
  const watch = joinWatch(async () => {
    if (++reads === 1) throw new Error("resuming network");
    return ["ready"];
  }, rows => received.push(rows), () => false, () => now, () => visible);
  watch.launched();
  now = 90000;
  await watch.check();
  assert.equal(reads, 0);
  visible = true;
  await watch.check();
  now += 4000;
  await watch.check();
  assert.deepEqual(received, [["ready"]]);
  now += 4000;
  await watch.check();
  assert.equal(reads, 2);
});

test("background recovery stops on a push or after two failed attempts", async () => {
  for (const pushed of [false, true]) {
    let now = 0, reads = 0;
    const watch = joinWatch(async () => {
      reads++;
      return null;
    }, () => assert.fail("unexpected snapshot"), () => false, () => now);
    watch.launched();
    if (pushed) watch.pushed();
    for (now of [60000, 64000, 68000, 72000]) await watch.check();
    assert.equal(reads, pushed ? 0 : 2);
  }
});

test("a snapshot started before the launch deadline can finish after it", async () => {
  let now = 0;
  const pending = Promise.withResolvers<string[]>();
  const received: string[][] = [];
  const watch = joinWatch(() => pending.promise, rows => received.push(rows), () => false, () => now);
  watch.launched();
  now = 29000;
  const result = watch.check();
  now = 31000;
  pending.resolve(["joined"]);
  await result;
  assert.deepEqual(received, [["joined"]]);
});

test("a launch with no initial event recovers, never polls hidden tabs and expires", async () => {
  let now = 0, visible = false;
  const received: string[][] = [];
  const watch = joinWatch(async () => ["first"], rows => received.push(rows),
    () => false, () => now, () => visible);
  watch.launched();
  now = 5000;
  await watch.check();
  assert.deepEqual(received, []);
  visible = true;
  await watch.check();
  assert.deepEqual(received, [["first"]]);
  now = 30000;
  await watch.check();
  assert.equal(received.length, 1);
});

test("a new launch invalidates an older read but is not itself a worker snapshot", async () => {
  let now = 0;
  const pending = Promise.withResolvers<string[]>();
  const received: string[][] = [];
  const watch = joinWatch(() => pending.promise, rows => received.push(rows), () => true, () => now);
  now = 5000;
  const first = watch.check();
  const revision = watch.revision();
  watch.launched();
  pending.resolve([]);
  await first;
  assert.equal(watch.revision(), revision);
  assert.deepEqual(received, []);
});

test("a later worker event wins over a slow startup snapshot, including an empty list", () => {
  const watch = joinWatch(async () => [], () => {}, () => true);
  const before = watch.revision();
  watch.pushed();
  assert.notEqual(before, watch.revision());
});

test("quiet joins recover without polling healthy, hidden or completed sessions", async () => {
  let now = 0, reads = 0, waiting = false;
  const received: string[][] = [];
  const watch = joinWatch(async () => {
    reads++;
    return ["ready"];
  }, rows => received.push(rows), () => waiting, () => now);
  now = 8000;
  await watch.check();
  waiting = true;
  watch.pushed();
  now += 3999;
  await watch.check();
  assert.equal(reads, 0);
  now++;
  await watch.check();
  assert.deepEqual(received, [["ready"]]);
  waiting = false;
  now += 8000;
  await watch.check();
  assert.equal(reads, 1);
});

test("only one read can run and no stale response can undo a push", async () => {
  let now = 0, reads = 0;
  const pending = Promise.withResolvers<string[]>();
  const received: string[][] = [];
  const watch = joinWatch(() => {
    reads++;
    return pending.promise;
  }, rows => received.push(rows), () => true, () => now);
  now = 5000;
  const first = watch.check();
  now += 5000;
  await watch.check();
  watch.pushed();
  pending.resolve(["replicating"]);
  await first;
  assert.equal(reads, 1);
  assert.deepEqual(received, []);
});

test("failed and expired reads preserve the last list and back off before retrying", async () => {
  let now = 0, reads = 0;
  const received: string[][] = [];
  const watch = joinWatch<string>(async () => {
    if (++reads === 1) throw new Error("offline");
    return reads === 2 ? null : [];
  }, rows => received.push(rows), () => true, () => now);
  for (now of [4000, 6000, 8000, 10000, 12000]) await watch.check();
  assert.equal(reads, 3);
  assert.deepEqual(received, [[]]);
});
