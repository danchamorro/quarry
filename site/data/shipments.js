// Deterministic 200-row synthetic shipments dataset for Quarry Site V2 interactive demos.
// Includes exact-decimal JSON numbers (e.g. "amount": 1.00) and a duplicate key to demonstrate
// Quarry's raw-token Pretty JSON Cell Inspector faithfully.

export const SHIPMENTS_COLUMNS = [
  { key: "id", label: "id", type: "number", width: 74 },
  { key: "shipped_at", label: "shipped_at", type: "timestamp", width: 174 },
  { key: "region", label: "region", type: "text", width: 120 },
  { key: "carrier", label: "carrier", type: "text", width: 132 },
  { key: "total_usd", label: "total_usd", type: "number", width: 108 },
  { key: "paid", label: "paid", type: "boolean", width: 74 },
  { key: "status", label: "status", type: "status", width: 104 },
  { key: "payload", label: "payload", type: "json", width: 260 },
];

export const EVENTS_COLUMNS = [
  { key: "seq", label: "seq", type: "number", width: 74 },
  { key: "recorded_at", label: "recorded_at", type: "timestamp", width: 174 },
  { key: "service", label: "service", type: "text", width: 120 },
  { key: "level", label: "level", type: "text", width: 88 },
  { key: "latency_ms", label: "latency_ms", type: "number", width: 108 },
  { key: "retryable", label: "retryable", type: "boolean", width: 92 },
  { key: "trace_id", label: "trace_id", type: "text", width: 118 },
  { key: "meta", label: "meta", type: "json", width: 260 },
];

const REGIONS = ["Europe", "North America", "APAC", "LATAM"];
const CARRIERS = ["Nordic Freight", "Pacific Air", "Atlas Rail", "Harbor Line", "Vanguard Cargo"];
const STATUSES = ["Delivered", "Delayed", "Scheduled", "Delivered", "Delivered", "NULL"];
const PRIORITIES = ["standard", "express", "cold-chain", "hazmat-clear"];
const HUBS = ["RTM-04", "FRA-11", "SFO-02", "SIN-08", "GRU-01", "AMS-07"];

function mulberry32(seed) {
  let a = seed >>> 0;
  return function next() {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function pad2(n) {
  return String(n).padStart(2, "0");
}

function buildShipments() {
  const rand = mulberry32(20261205);
  const rows = [];

  // Hand-crafted top 6 rows so initial hero & inspector views are rich, varied, and readable immediately.
  const featured = [
    {
      id: "1001",
      shipped_at: "2026-11-18T08:42:10Z",
      region: "Europe",
      carrier: "Nordic Freight",
      total_usd: "18420.50",
      paid: "true",
      status: "Delivered",
      payload:
        '{"manifest":"EU-8841","amount":1.00,"currency":"USD","hub":"RTM-04","tag":"priority","tag":"customs-cleared","verified":true}',
    },
    {
      id: "1002",
      shipped_at: "2026-11-18T09:15:44Z",
      region: "Europe",
      carrier: "Atlas Rail",
      total_usd: "12750.00",
      paid: "false",
      status: "Delayed",
      payload:
        '{"manifest":"EU-8842","amount":1.00,"currency":"EUR","hub":"FRA-11","tag":"hold","tag":"weather-delay","verified":false}',
    },
    {
      id: "1003",
      shipped_at: "2026-11-18T10:03:22Z",
      region: "North America",
      carrier: "Pacific Air",
      total_usd: "6410.25",
      paid: "true",
      status: "Scheduled",
      payload:
        '{"manifest":"NA-4029","amount":250.00,"currency":"USD","hub":"SFO-02","tag":"air","tag":"cold-chain","verified":true}',
    },
    {
      id: "1004",
      shipped_at: "2026-11-18T11:27:05Z",
      region: "APAC",
      carrier: "Harbor Line",
      total_usd: "29800.00",
      paid: "true",
      status: "NULL",
      payload:
        '{"manifest":"AP-7110","amount":1.00,"currency":"USD","hub":"SIN-08","tag":"sea","tag":"pending-scan","verified":true}',
    },
    {
      id: "1005",
      shipped_at: "2026-11-18T12:49:18Z",
      region: "Europe",
      carrier: "Vanguard Cargo",
      total_usd: "15390.75",
      paid: "true",
      status: "Scheduled",
      payload:
        '{"manifest":"EU-8845","amount":14.50,"currency":"EUR","hub":"AMS-07","tag":"express","tag":"bonded","verified":true}',
    },
    {
      id: "1006",
      shipped_at: "2026-11-18T14:06:51Z",
      region: "LATAM",
      carrier: "Harbor Line",
      total_usd: "8920.00",
      paid: "false",
      status: "Delayed",
      payload:
        '{"manifest":"LA-3190","amount":1.00,"currency":"USD","hub":"GRU-01","tag":"port","tag":"tariff-review","verified":false}',
    },
  ];

  rows.push(...featured);

  for (let i = 7; i <= 200; i += 1) {
    const id = String(1000 + i);
    const day = 1 + ((i * 3) % 28);
    const hour = Math.floor(rand() * 24);
    const min = Math.floor(rand() * 60);
    const sec = Math.floor(rand() * 60);
    const shipped_at = `2026-11-${pad2(day)}T${pad2(hour)}:${pad2(min)}:${pad2(sec)}Z`;
    const region = REGIONS[Math.floor(rand() * REGIONS.length)];
    const carrier = CARRIERS[Math.floor(rand() * CARRIERS.length)];
    const rawUsd = 450 + rand() * 34000;
    const total_usd = rawUsd.toFixed(2);
    const paid = rand() > 0.24 ? "true" : "false";
    const status = STATUSES[Math.floor(rand() * STATUSES.length)];
    const hub = HUBS[Math.floor(rand() * HUBS.length)];
    const tier = PRIORITIES[Math.floor(rand() * PRIORITIES.length)];
    const exactUnit = i % 3 === 0 ? "1.00" : (1 + (i % 9) * 0.5).toFixed(2);
    const prefix = region === "Europe" ? "EU" : region === "North America" ? "NA" : region === "APAC" ? "AP" : "LA";
    const payload = `{"manifest":"${prefix}-${8000 + i}","amount":${exactUnit},"hub":"${hub}","tag":"${tier}","tag":"batch-${pad2(i % 19)}","verified":${paid}}`;

    rows.push({ id, shipped_at, region, carrier, total_usd, paid, status, payload });
  }

  return rows;
}

function buildEvents() {
  const services = ["indexer-simd", "query-eval", "splice-save", "watch-kqueue", "sidecar-lru"];
  const levels = ["INFO", "INFO", "INFO", "WARN", "INFO"];
  const rows = [];
  for (let i = 1; i <= 40; i += 1) {
    const svc = services[i % services.length];
    const lvl = levels[i % levels.length];
    const ms = (0.18 + ((i * 37) % 190) / 10).toFixed(2);
    const retry = lvl === "WARN" ? "true" : "false";
    rows.push({
      seq: String(i),
      recorded_at: `2026-12-05T14:${pad2(10 + (i % 45))}:${pad2((i * 7) % 60)}Z`,
      service: svc,
      level: lvl,
      latency_ms: ms,
      retryable: retry,
      trace_id: `qr-${(0x9a10 + i * 29).toString(16)}`,
      meta: `{"worker":${i % 8},"amount":1.00,"cache":"warm","tag":"v0.2","tag":"verified"}`,
    });
  }
  return rows;
}

export const SHIPMENTS_ROWS = buildShipments();
export const EVENTS_ROWS = buildEvents();

export function classifyCell(value, colType) {
  if (value === "NULL") return "null";
  if (colType === "number") return "num";
  if (colType === "boolean") return "bool";
  if (colType === "timestamp") return "time";
  return "text";
}
