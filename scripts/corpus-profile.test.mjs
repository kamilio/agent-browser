import { test, expect } from "bun:test";
import { complexityScore, documentStatus, selectCorpus } from "./corpus-profile.mjs";

const document = { url: "https://example.test/", title: "Interactive application", textLength: 500,
  nodes: 100, scripts: 5, scriptBytes: 10000, controls: 8, frames: 0, graphics: 3, resources: 20, scrollHeight: 2000 };

test("selection retains complex native failures and excludes reference challenges", () => {
  const records = [
    { rank: 1, status: "profiled", score: 10, document, nativeStatus: "pass" },
    { rank: 2, status: "profiled", score: 100, document: { ...document, url: "https://hard.test/" }, nativeStatus: "failed" },
    { rank: 3, status: "challenge-or-error", score: 1000, document: { ...document, url: "https://challenge.test/" } },
  ];
  expect(selectCorpus(records, 1)[0].rank).toBe(2);
  expect(() => selectCorpus(records, 3)).toThrow("Only 2 eligible");
});

test("redirect aliases cannot pad the unique page count", () => {
  const records = [
    { rank: 1, status: "profiled", score: 20, document },
    { rank: 2, status: "profiled", score: 30, document: { ...document, url: document.url + "#intro" } },
  ];
  expect(selectCorpus(records, 1)[0].rank).toBe(2);
  expect(() => selectCorpus(records, 2)).toThrow("Only 1 eligible");
});

test("a reachable challenge or blank page is not a measured application", () => {
  expect(documentStatus({ ...document, title: "Just a moment..." })).toBe("challenge-or-error");
  expect(documentStatus({ ...document, textLength: 0, controls: 0 })).toBe("empty-or-thin");
  expect(documentStatus({ ...document, title: "Cloudflare developer documentation" })).toBe("profiled");
  expect(documentStatus({ ...document, title: "Home", httpStatus: 503 })).toBe("http-error");
  expect(() => complexityScore({ ...document, nodes: Infinity })).toThrow();
  expect(complexityScore({ ...document, nodes: 10000 })).toBeGreaterThan(complexityScore(document));
});

test("selection rechecks branded challenges from older profile runs", () => {
  const challenge = { ...document, title: "Bloomberg - Are you a robot?" };
  expect(documentStatus(challenge)).toBe("challenge-or-error");
  expect(documentStatus({ ...document, title: "reuters.com", excerpt: "Please enable JS and disable any ad blocker" })).toBe("challenge-or-error");
  expect(() => selectCorpus([{ status: "profiled", score: 200, document: challenge }], 1)).toThrow("Only 0 eligible");
});
