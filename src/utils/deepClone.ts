export function deepClone<T>(value: T): T {
  if (typeof globalThis.structuredClone === "function") {
    return globalThis.structuredClone(value);
  }

  return deepCloneFallback(value);
}

function deepCloneFallback<T>(value: T): T {
  if (value === null || typeof value !== "object") return value;
  if (value instanceof Date) return new Date(value.getTime()) as T;
  if (Array.isArray(value)) {
    return value.map((item) => deepCloneFallback(item)) as T;
  }

  const cloned = {} as T;
  Object.keys(value).forEach((key) => {
    // `cloned["__proto__"] = …` goes through the setter and replaces cloned's
    // own prototype instead of adding an own property. This doesn't pollute the
    // global `Object.prototype` (verified), but it lets the clone read those
    // keys of the source object out of nowhere, a ghost property that is hard
    // to track down. `structuredClone` keeps `__proto__` as is as an ordinary
    // data key, so the two paths behave inconsistently: skip it to make the
    // fallback match the main path.
    if (key === "__proto__") return;
    cloned[key as keyof T] = deepCloneFallback(value[key as keyof T]);
  });
  return cloned;
}
