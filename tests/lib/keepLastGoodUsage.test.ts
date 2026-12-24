import { describe, it, expect } from "vitest";
import {
  resolveDisplayUsage,
  isTransientUsageError,
  KEEP_LAST_GOOD_MS,
  type LastGoodUsage,
} from "@/lib/query/queries";
import type { UsageResult } from "@/types";

// The pure decision logic of keep-last-good: only "transient/network" failures
// keep showing the last success within the KEEP_LAST_GOOD_MS window;
// deterministic failures (auth/empty key/unknown provider, etc.) must be
// surfaced immediately.

const ok = (remaining: number): UsageResult => ({
  success: true,
  data: [{ remaining, unit: "USD" }],
});
// Use a network error (transient) by default; pass it explicitly when a
// deterministic failure is needed.
const fail = (error = "Network error: connection reset"): UsageResult => ({
  success: false,
  error,
});

const T0 = 1_000_000_000_000; // An arbitrary reference time (ms)

describe("isTransientUsageError", () => {
  it("网络类失败 → 瞬时（true）", () => {
    expect(isTransientUsageError(fail("Network error: timed out"))).toBe(true);
    expect(isTransientUsageError(fail("Request failed: timed out"))).toBe(true);
    expect(isTransientUsageError(fail("请求失败: 连接超时"))).toBe(true);
    expect(isTransientUsageError(fail("Failed to read response: eof"))).toBe(
      true,
    );
    expect(isTransientUsageError(fail("读取响应失败: eof"))).toBe(true);
  });

  it("确定性失败 → 非瞬时（false），必须立即透出", () => {
    expect(
      isTransientUsageError(fail("Authentication failed (HTTP 401)")),
    ).toBe(false);
    expect(isTransientUsageError(fail("API key is empty"))).toBe(false);
    expect(isTransientUsageError(fail("Unknown balance provider"))).toBe(false);
    expect(isTransientUsageError(fail("Unknown coding plan provider"))).toBe(
      false,
    );
    expect(isTransientUsageError(fail("API error (HTTP 400): bad"))).toBe(
      false,
    );
    expect(isTransientUsageError(fail("Failed to parse response: x"))).toBe(
      false,
    );
  });

  it("HTTP 5xx / 429（限流）→ 瞬时（true）；其余 4xx → 非瞬时（false）", () => {
    expect(isTransientUsageError(fail("API error (HTTP 500): oops"))).toBe(
      true,
    );
    expect(
      isTransientUsageError(fail("HTTP 503 Service Unavailable : x")),
    ).toBe(true);
    expect(
      isTransientUsageError(fail("API error (HTTP 502): bad gateway")),
    ).toBe(true);
    // 429 is rate limiting: retrying later recovers, so it is transient, and
    // the keep-last-good snapshot shouldn't be cleared
    expect(
      isTransientUsageError(fail("API error (HTTP 429): rate limited")),
    ).toBe(true);
    expect(
      isTransientUsageError(fail("HTTP 429 Too Many Requests : x")),
    ).toBe(true);
    expect(
      isTransientUsageError(fail("Authentication failed (HTTP 403)")),
    ).toBe(false);
    expect(
      isTransientUsageError(fail("Authentication failed (HTTP 401)")),
    ).toBe(false);
  });

  it("成功 / 无错误信息 → false", () => {
    expect(isTransientUsageError(ok(1))).toBe(false);
    expect(isTransientUsageError({ success: false })).toBe(false);
  });
});

describe("resolveDisplayUsage (keep-last-good)", () => {
  it("成功结果：原样展示并记录为 lastGood，lastQueriedAt=获取时刻", () => {
    const success = ok(42);
    const r = resolveDisplayUsage(success, T0, null, T0);
    expect(r.data).toBe(success);
    expect(r.lastQueriedAt).toBe(T0);
    expect(r.lastGood).toEqual({ data: success, at: T0 });
  });

  it("瞬时失败 + 窗口内有上次成功：继续展示成功值，lastQueriedAt 指向成功时刻", () => {
    const prev: LastGoodUsage = { data: ok(42), at: T0 };
    const now = T0 + KEEP_LAST_GOOD_MS - 1; // Just still within the window
    const r = resolveDisplayUsage(fail(), now, prev, now);
    expect(r.data).toBe(prev.data); // What is shown is the last success
    expect(r.lastQueriedAt).toBe(T0); // The timestamp reflects the age of the success
    expect(r.lastGood).toBe(prev); // A failure doesn't update lastGood
  });

  it("瞬时失败 + 上次成功已过期（>= 窗口）：展示失败本身", () => {
    const prev: LastGoodUsage = { data: ok(42), at: T0 };
    const now = T0 + KEEP_LAST_GOOD_MS; // Boundary: expires at exactly 10 minutes
    const failure = fail();
    const r = resolveDisplayUsage(failure, now, prev, now);
    expect(r.data).toBe(failure);
    expect(r.lastQueriedAt).toBe(now);
    expect(r.lastGood).toBe(prev);
  });

  it("确定性失败（鉴权/空 key/未知供应商）：即使窗口内有上次成功也立即透出，并清空 lastGood", () => {
    const prev: LastGoodUsage = { data: ok(42), at: T0 };
    const now = T0 + 1000; // Far within the window
    for (const failure of [
      fail("Authentication failed (HTTP 401)"),
      fail("API key is empty"),
      fail("Unknown coding plan provider"),
    ]) {
      const r = resolveDisplayUsage(failure, now, prev, now);
      expect(r.data).toBe(failure); // Don't mask → surface the deterministic failure
      expect(r.lastQueriedAt).toBe(now);
      expect(r.lastGood).toBeNull(); // The old snapshot is no longer trustworthy → clear it, to prevent it being revived later
    }
  });

  it("确定性失败清空 lastGood：随后的网络抖动不会复活旧成功", () => {
    // Success → record lastGood
    const afterSuccess = resolveDisplayUsage(ok(42), T0, null, T0);
    expect(afterSuccess.lastGood).not.toBeNull();
    // 401 auth failure → surface the failure and clear lastGood
    const afterAuthFail = resolveDisplayUsage(
      fail("Authentication failed (HTTP 401)"),
      T0 + 1000,
      afterSuccess.lastGood,
      T0 + 1000,
    );
    expect(afterAuthFail.lastGood).toBeNull();
    // A following network blip (transient) → lastGood already empty → don't
    // revive the old success, surface the failure as usual
    const netFail = fail();
    const afterBlip = resolveDisplayUsage(
      netFail,
      T0 + 2000,
      afterAuthFail.lastGood,
      T0 + 2000,
    );
    expect(afterBlip.data).toBe(netFail);
    expect(afterBlip.lastGood).toBeNull();
  });

  it("瞬时失败 + 从无成功记录：展示失败本身", () => {
    const failure = fail();
    const now = T0 + 5000;
    const r = resolveDisplayUsage(failure, now, null, now);
    expect(r.data).toBe(failure);
    expect(r.lastQueriedAt).toBe(now);
    expect(r.lastGood).toBeNull();
  });

  it("新的成功覆盖旧的 lastGood", () => {
    const prev: LastGoodUsage = { data: ok(42), at: T0 };
    const fresh = ok(7);
    const now = T0 + 60_000;
    const r = resolveDisplayUsage(fresh, now, prev, now);
    expect(r.data).toBe(fresh);
    expect(r.lastGood).toEqual({ data: fresh, at: now });
  });

  it("加载中（raw=undefined）：data 为 undefined，lastGood 不变", () => {
    const prev: LastGoodUsage = { data: ok(42), at: T0 };
    const r = resolveDisplayUsage(undefined, 0, prev, T0 + 1000);
    expect(r.data).toBeUndefined();
    expect(r.lastQueriedAt).toBeNull();
    expect(r.lastGood).toBe(prev);
  });

  it("dataUpdatedAt 为 0 的成功：用注入的 now 作为获取时刻", () => {
    const success = ok(1);
    const now = T0 + 123;
    const r = resolveDisplayUsage(success, 0, null, now);
    expect(r.lastGood).toEqual({ data: success, at: now });
  });

  it("429 限流：窗口内继续展示上次成功，且不清空 lastGood", () => {
    const prev: LastGoodUsage = { data: ok(42), at: T0 };
    const now = T0 + 1000;
    const r = resolveDisplayUsage(
      fail("API error (HTTP 429): rate limited"),
      now,
      prev,
      now,
    );
    expect(r.data).toBe(prev.data); // Mask: keep showing the last success
    expect(r.lastGood).toBe(prev); // The snapshot is kept and can continue as a backstop after the blip passes
  });
});

// Subscription hooks (useSubscriptionQuota / useCodexOauthQuota) reuse the same
// decision function; here the SubscriptionQuota shape locks the generic
// behavior.
describe("resolveDisplayUsage（SubscriptionQuota 形状）", () => {
  interface QuotaLike {
    success: boolean;
    error?: string | null;
    credentialStatus: string;
    queriedAt: number | null;
  }
  const quotaOk = (queriedAt: number): QuotaLike => ({
    success: true,
    error: null,
    credentialStatus: "valid",
    queriedAt,
  });
  const quotaFail = (error: string): QuotaLike => ({
    success: false,
    error,
    credentialStatus: "valid",
    queriedAt: null,
  });

  it("瞬时 5xx：窗口内继续展示上次成功的 quota（含其 queriedAt）", () => {
    const prev = { data: quotaOk(T0), at: T0 };
    const now = T0 + 1000;
    const r = resolveDisplayUsage(
      quotaFail("API error (HTTP 502): bad gateway"),
      now,
      prev,
      now,
    );
    expect(r.data).toBe(prev.data);
    expect(r.data?.queriedAt).toBe(T0); // The displayed relative time points to the old success
  });

  it("确定性失败（token 过期）：立即透出并清空 lastGood", () => {
    const prev = { data: quotaOk(T0), at: T0 };
    const now = T0 + 1000;
    const failure = quotaFail("OAuth token has expired");
    const r = resolveDisplayUsage(failure, now, prev, now);
    expect(r.data).toBe(failure);
    expect(r.lastGood).toBeNull();
  });
});

// On an invoke reject (backend Err: network/timeout/body read interrupted),
// react-query keeps the last successful data, and the `rejected` flag makes
// this "stale success" go through the same keep-last-good window (anchored at
// the last success time dataUpdatedAt) rather than being shown indefinitely as
// a fresh success. Otherwise a "total network outage" would be masked longer
// than a "single 5xx".
describe("resolveDisplayUsage（rejected：reject 保留的旧成功按窗口过期）", () => {
  it("窗口内：继续展示旧成功；prevLastGood=null（组件重挂丢 ref）也从 dataUpdatedAt 补种", () => {
    const stale = ok(42); // The old success kept by react-query, dataUpdatedAt = the time of that success
    const now = T0 + KEEP_LAST_GOOD_MS - 1;
    const r = resolveDisplayUsage(stale, T0, null, now, { rejected: true });
    expect(r.data).toBe(stale);
    expect(r.lastQueriedAt).toBe(T0); // The relative time points to the last real success
    expect(r.lastGood).toEqual({ data: stale, at: T0 });
  });

  it("超窗（>= keepMs）：不再展示旧成功（data 置空由调用方合成失败占位），快照保留不清空", () => {
    const stale = ok(42);
    const now = T0 + KEEP_LAST_GOOD_MS;
    const r = resolveDisplayUsage(stale, T0, null, now, { rejected: true });
    expect(r.data).toBeUndefined();
    expect(r.lastQueriedAt).toBe(T0);
    expect(r.lastGood).toEqual({ data: stale, at: T0 }); // A reject is transient and doesn't clear the snapshot
  });

  it("reject 且从无成功（raw=undefined，首次查询即失败）：data 为 undefined，lastGood 不变", () => {
    const r = resolveDisplayUsage(undefined, 0, null, T0, { rejected: true });
    expect(r.data).toBeUndefined();
    expect(r.lastQueriedAt).toBeNull();
    expect(r.lastGood).toBeNull();
  });

  it("reject 但保留的是确定性失败结果：照旧立即透出并清空 lastGood（rejected 只作用于成功值）", () => {
    const prev: LastGoodUsage = { data: ok(42), at: T0 };
    const failure = fail("Authentication failed (HTTP 401)");
    const r = resolveDisplayUsage(failure, T0 + 1000, prev, T0 + 1000, {
      rejected: true,
    });
    expect(r.data).toBe(failure);
    expect(r.lastGood).toBeNull();
  });

  it("rejected 未传（默认 false）：成功照常作为新鲜结果，既有语义不变", () => {
    const success = ok(7);
    const now = T0 + KEEP_LAST_GOOD_MS * 3; // Being far from T0 doesn't matter: a success that isn't a reject is fresh
    const r = resolveDisplayUsage(success, now, null, now);
    expect(r.data).toBe(success);
    expect(r.lastGood).toEqual({ data: success, at: now });
  });
});
