import { sha256Hex, type NwsAlert } from "./alerts";

/** Text product and minute-by-minute rain checks, ported from the app's NotificationEventState. */

export const PRODUCT_RATE_LIMIT_MS = 30 * 60_000;
const WET_INTENSITY = 0.01;

export interface PendingEventPush {
  token: string;
  environment: string;
  locationId: string;
  locationName: string;
  kind: string;
  title: string;
  body: string;
  expiresAt: number;
}

export interface ProductState {
  issuance?: string | null;
  hash?: string | null;
  text?: string | null;
  ids?: string[] | null;
  lastNotified?: number | null;
  rank?: number | null;
  threshold?: string | null;
  pending?: PendingEventPush[] | null;
}

export interface MesoscaleDiscussion {
  id: string;
  number: string | null;
  concerning: string | null;
  watchProbability: string | null;
}

export interface OutlookRisk {
  rank: number;
  threshold: string | null;
  label: string;
}

export interface EventPush {
  kind: string;
  title: string;
  body: (locationName: string) => string;
}

export function section(text: string, start: string): string | null {
  let inSection = false;
  const body: string[] = [];
  for (const line of text.split(/\r?\n/)) {
    const stripped = line.trim();
    if (!inSection) {
      if (stripped.toUpperCase().startsWith(start.toUpperCase())) inSection = true;
      continue;
    }
    if (stripped.startsWith(".") || stripped.startsWith("&&")) break;
    if (stripped) body.push(stripped);
  }
  return inSection && body.length > 0 ? body.join(" ") : null;
}

export const normalized = (text: string | null | undefined) =>
  (text ?? "").split(/\s+/).filter(Boolean).join(" ").toLowerCase().replace(/^[ .!]+|[ .!]+$/g, "");

const NO_CHANGE = new Set([
  "no change", "no changes", "no significant change", "no significant changes",
  "no significant changes made to forecast", "no significant changes made to the forecast",
]);
export const isNoChangeSummary = (text: string | null | undefined) => NO_CHANGE.has(normalized(text));
const truncated = (text: string, limit = 300) => (text.length > limit ? text.slice(0, limit) : text);

export function summarizeChange(previous: string | null | undefined, current: string | null | undefined): string | null {
  if (!current) return null;
  const whatChanged = section(current, ".WHAT HAS CHANGED");
  const noChanges = isNoChangeSummary(whatChanged);
  if (whatChanged && !noChanges) return truncated(whatChanged);
  const keyMessages = section(current, ".KEY MESSAGES");
  if (keyMessages) {
    const previousMessages = section(previous ?? "", ".KEY MESSAGES");
    if (previousMessages === null || normalized(previousMessages) !== normalized(keyMessages)) return truncated(keyMessages);
    if (noChanges) return null;
  }
  if (noChanges) return null;
  const lines = (t: string) => t.split(/\r?\n/).map((l) => l.trim()).filter((l) => l && !l.startsWith("$"));
  const previousLines = new Set(lines(previous ?? ""));
  const first = lines(current).find((l) => !previousLines.has(l));
  return first ? truncated(first) : null;
}

export function spsBody(text: string): string {
  const paragraphs = text
    .split("\n\n")
    .map((p) => p.split(/\r?\n/).join(" ").trim())
    .filter((p) => {
      const letters = p.replace(/[^\p{L}]/gu, "");
      return letters.length > 40 && /\p{Ll}/u.test(letters);
    });
  const body = paragraphs[0] ?? "A Special Weather Statement was issued. Open Forecaster Notes to read it.";
  return body.length > 160 ? `${body.slice(0, 157)}...` : body;
}

/** The first sighting of every product only records a baseline. */
export function discussionChange(prev: ProductState | null, issuance: string, text: string): { next: ProductState; event: EventPush | null } {
  if (!prev?.issuance) return { next: { issuance, text }, event: null };
  if (!(Date.parse(issuance) > Date.parse(prev.issuance))) return { next: { ...prev, text }, event: null };
  const summary = summarizeChange(prev.text, text);
  const next = { issuance, text };
  if (summary === null && isNoChangeSummary(section(text, ".WHAT HAS CHANGED"))) return { next, event: null };
  return {
    next,
    event: {
      kind: "discussion_update",
      title: "Forecast Discussion Updated",
      body: (name) =>
        `The Area Forecast Discussion for ${name} was updated by the National Weather Service.${summary ? ` ${summary}` : ""}`,
    },
  };
}

export async function hwoChange(
  prev: ProductState | null,
  issuance: string | null,
  text: string,
  office: string,
  now: number,
): Promise<{ next: ProductState; event: EventPush | null }> {
  const hash = await sha256Hex(text.trim());
  if (!prev?.issuance && !prev?.hash) return { next: { issuance, hash, text }, event: null };
  if (prev.issuance === issuance && prev.hash === hash) return { next: prev, event: null };
  const next: ProductState = { issuance, hash, text, lastNotified: prev.lastNotified ?? null };
  if (prev.lastNotified && now - prev.lastNotified < PRODUCT_RATE_LIMIT_MS) return { next, event: null };
  next.lastNotified = now;
  const summary = summarizeChange(prev.text, text)?.trim();
  const body = summary && summary.length > 20 ? summary : `Hazardous Weather Outlook updated for ${office}. Open Forecaster Notes to read it.`;
  return { next, event: { kind: "hwo_update", title: "Hazardous Weather Outlook Updated", body: () => body } };
}

/** Returns the newest unseen SPS product ID to announce; `productIDs` are newest first. */
export function spsChange(prev: ProductState | null, productIDs: string[], now: number): { next: ProductState; newest: string | null } {
  if (!prev?.ids) return { next: { ids: productIDs }, newest: null };
  const current = new Set(productIDs);
  const kept = prev.ids.filter((id) => current.has(id));
  const fresh = productIDs.filter((id) => !kept.includes(id));
  const next: ProductState = { ids: [...kept, ...fresh], lastNotified: prev.lastNotified ?? null };
  if (fresh.length === 0 || (prev.lastNotified && now - prev.lastNotified < PRODUCT_RATE_LIMIT_MS)) return { next, newest: null };
  next.lastNotified = now;
  return { next, newest: fresh[0] };
}

export const spsEvent = (text: string): EventPush => ({
  kind: "sps_issued",
  title: "Special Weather Statement",
  body: () => spsBody(text),
});

function parseIsoMs(value: unknown): number | null {
  if (typeof value !== "string" || !value.trim()) return null;
  const ms = Date.parse(value.trim());
  return Number.isNaN(ms) ? null : ms;
}

function firstString(obj: Record<string, any>, keys: string[]): string | null {
  for (const key of keys) {
    const v = obj[key];
    if (typeof v === "string" && v.trim()) return v.trim();
    if (typeof v === "number" && Number.isFinite(v)) return String(v);
  }
  return null;
}

function rawItems(json: unknown, keys: string[]): Record<string, any>[] {
  if (!json || typeof json !== "object") return [];
  const obj = json as Record<string, unknown>;
  for (const key of keys) {
    const val = obj[key];
    if (Array.isArray(val)) {
      return val
        .filter((item): item is Record<string, any> => Boolean(item && typeof item === "object"))
        .map((item) => (item.properties && typeof item.properties === "object" ? (item.properties as Record<string, any>) : item));
    }
    if (val && typeof val === "object") {
      const record = val as Record<string, any>;
      if (Object.keys(record).length > 0) {
        return [record.properties && typeof record.properties === "object" ? (record.properties as Record<string, any>) : record];
      }
    }
  }
  return [];
}

function isItemActive(item: Record<string, any>, now: number, startKeys: string[], endKeys: string[]): boolean {
  for (const key of startKeys) {
    const ms = parseIsoMs(item[key]);
    if (ms !== null) {
      if (now < ms) return false;
      break;
    }
  }
  for (const key of endKeys) {
    const ms = parseIsoMs(item[key]);
    if (ms !== null) {
      if (now >= ms) return false;
      break;
    }
  }
  return true;
}

export function parseActiveMcds(json: unknown, now: number): MesoscaleDiscussion[] {
  const startKeys = ["utc_issue", "product_issue", "issue", "valid"];
  const endKeys = ["utc_expire", "product_expire", "expire", "expires"];
  return rawItems(json, ["mcds", "features"])
    .filter((item) => isItemActive(item, now, startKeys, endKeys))
    .map((item) => {
      const number = firstString(item, ["product_num", "mdnum", "number"]);
      const id = firstString(item, ["product_id", "product_num", "mdnum", "utc_issue", "issue"]);
      if (!id) return null;
      return {
        id,
        number,
        concerning: firstString(item, ["concerning"]),
        watchProbability: firstString(item, ["watch_prob", "watch_confidence"]),
      };
    })
    .filter((item): item is MesoscaleDiscussion => item !== null);
}

export function parseActiveMpds(json: unknown, now: number): MesoscaleDiscussion[] {
  const startKeys = ["utc_issue", "issue", "product_issue"];
  const endKeys = ["utc_expire", "expire", "product_expire", "expires"];
  return rawItems(json, ["mpds", "features"])
    .filter((item) => isItemActive(item, now, startKeys, endKeys))
    .map((item): MesoscaleDiscussion | null => {
      const number = firstString(item, ["product_num", "number"]);
      const id = firstString(item, ["product_id", "product_num", "utc_issue", "issue"]);
      if (!id) return null;
      return {
        id,
        number,
        concerning: firstString(item, ["concerning"]),
        watchProbability: null,
      };
    })
    .filter((item): item is MesoscaleDiscussion => item !== null);
}

const SPC_RANKS: Record<string, { rank: number; label: string }> = {
  TSTM: { rank: 1, label: "General Thunderstorms" },
  MRGL: { rank: 2, label: "Marginal Risk" },
  SLGT: { rank: 3, label: "Slight Risk" },
  ENH: { rank: 4, label: "Enhanced Risk" },
  MDT: { rank: 5, label: "Moderate Risk" },
  HIGH: { rank: 6, label: "High Risk" },
};

const WPC_ERO_RANKS: Record<string, { rank: number; label: string }> = {
  MRGL: { rank: 1, label: "Marginal Risk" },
  SLGT: { rank: 2, label: "Slight Risk" },
  MDT: { rank: 3, label: "Moderate Risk" },
  HIGH: { rank: 4, label: "High Risk" },
};

export function parseSpcOutlookRisk(json: unknown, now: number): OutlookRisk {
  const endKeys = ["utc_expire", "expire", "expires", "valid_end"];
  let best: OutlookRisk = { rank: 0, threshold: null, label: "None" };
  for (const item of rawItems(json, ["outlooks", "outlook", "features"])) {
    if (!isItemActive(item, now, [], endKeys)) continue;
    const category = firstString(item, ["category"])?.toUpperCase();
    if (category && category !== "CATEGORICAL") continue;
    const threshold = firstString(item, ["threshold"])?.toUpperCase();
    if (!threshold) continue;
    const info = SPC_RANKS[threshold];
    if (info && info.rank > best.rank) {
      best = { rank: info.rank, threshold, label: info.label };
    }
  }
  return best;
}

export function parseWpcEroRisk(json: unknown, now: number): OutlookRisk {
  const startKeys = ["utc_issue", "issue", "valid", "valid_begin"];
  const endKeys = ["utc_expire", "expire", "expires", "valid_end"];
  let best: OutlookRisk = { rank: 0, threshold: null, label: "None" };
  for (const item of rawItems(json, ["outlooks", "outlook", "features"])) {
    if (!isItemActive(item, now, startKeys, endKeys)) continue;
    const threshold = firstString(item, ["threshold"])?.toUpperCase();
    if (!threshold) continue;
    const info = WPC_ERO_RANKS[threshold];
    if (info && info.rank > best.rank) {
      best = { rank: info.rank, threshold, label: info.label };
    }
  }
  return best;
}

export function mcdChange(
  prev: ProductState | null,
  items: MesoscaleDiscussion[],
): { next: ProductState; event: EventPush | null } {
  const ids = items.map((m) => m.id);
  if (!prev?.ids) return { next: { ids }, event: null };
  const current = new Set(ids);
  const kept = prev.ids.filter((id) => current.has(id));
  const fresh = items.filter((m) => !kept.includes(m.id));
  const next: ProductState = { ids: [...kept, ...fresh.map((m) => m.id)] };
  const newest = fresh[0];
  if (!newest) return { next, event: null };
  const title = newest.number ? `SPC Mesoscale Discussion #${newest.number}` : "SPC Mesoscale Discussion";
  const detailParts: string[] = [];
  if (newest.concerning) detailParts.push(`Concerning: ${newest.concerning}`);
  if (newest.watchProbability) detailParts.push(`Watch probability: ${newest.watchProbability}`);
  const detail = detailParts.join(". ");
  return {
    next,
    event: {
      kind: "spc_mcd",
      title,
      body: (name) =>
        detail
          ? `${detail} for ${name}.`
          : `A new SPC Mesoscale Discussion was issued for ${name}. Open Forecaster Notes to read it.`,
    },
  };
}

export function mpdChange(
  prev: ProductState | null,
  items: MesoscaleDiscussion[],
): { next: ProductState; event: EventPush | null } {
  const ids = items.map((m) => m.id);
  if (!prev?.ids) return { next: { ids }, event: null };
  const current = new Set(ids);
  const kept = prev.ids.filter((id) => current.has(id));
  const fresh = items.filter((m) => !kept.includes(m.id));
  const next: ProductState = { ids: [...kept, ...fresh.map((m) => m.id)] };
  const newest = fresh[0];
  if (!newest) return { next, event: null };
  const title = newest.number ? `WPC Mesoscale Precipitation Discussion #${newest.number}` : "WPC Mesoscale Precipitation Discussion";
  return {
    next,
    event: {
      kind: "wpc_mpd",
      title,
      body: (name) =>
        newest.concerning
          ? `Concerning: ${newest.concerning} for ${name}.`
          : `A new WPC Mesoscale Precipitation Discussion was issued for ${name}. Open Forecaster Notes to read it.`,
    },
  };
}

export function spcOutlookChange(
  prev: ProductState | null,
  risk: OutlookRisk,
): { next: ProductState; event: EventPush | null } {
  const next: ProductState = { rank: risk.rank, threshold: risk.threshold };
  if (prev?.rank === undefined || prev.rank === null) return { next, event: null };
  if (risk.rank <= prev.rank || risk.rank < 2) return { next, event: null };
  const level = risk.rank - 1;
  const prevLabel = prev.threshold ? SPC_RANKS[prev.threshold]?.label : null;
  return {
    next,
    event: {
      kind: "spc_outlook_upgrade",
      title: `SPC Outlook Upgraded to ${risk.label}`,
      body: (name) =>
        prevLabel
          ? `Day 1 Convective Outlook for ${name} upgraded from ${prevLabel} to ${risk.label} (level ${level} of 5).`
          : `Day 1 Convective Outlook for ${name} upgraded to ${risk.label} (level ${level} of 5).`,
    },
  };
}

export function wpcEroChange(
  prev: ProductState | null,
  risk: OutlookRisk,
): { next: ProductState; event: EventPush | null } {
  const next: ProductState = { rank: risk.rank, threshold: risk.threshold };
  if (prev?.rank === undefined || prev.rank === null) return { next, event: null };
  if (risk.rank <= prev.rank || risk.rank < 1) return { next, event: null };
  const prevLabel = prev.threshold ? WPC_ERO_RANKS[prev.threshold]?.label : null;
  return {
    next,
    event: {
      kind: "wpc_ero_upgrade",
      title: `Excessive Rainfall Outlook Upgraded to ${risk.label}`,
      body: (name) =>
        prevLabel
          ? `WPC Day 1 Excessive Rainfall Outlook for ${name} upgraded from ${prevLabel} to ${risk.label} (level ${risk.rank} of 4).`
          : `WPC Day 1 Excessive Rainfall Outlook for ${name} upgraded to ${risk.label} (level ${risk.rank} of 4).`,
    },
  };
}

export interface MinutelyPoint {
  time: number;
  intensity: number | null;
  probability: number | null;
  type: string | null;
}

const isWet = (p: MinutelyPoint) => (p.intensity !== null ? p.intensity >= WET_INTENSITY : (p.probability ?? 0) >= 0.5);

function precipitationLabel(type: string | null): string {
  switch (type?.toLowerCase()) {
    case "rain": return "Rain";
    case "snow": return "Snow";
    case "sleet": return "Sleet";
    case "hail": return "Hail";
    default: return "Precipitation";
  }
}

/** `leadMinutes` is how far ahead a change may be; the server uses its polling interval. */
export function minutelyChange(
  signature: string | null,
  points: MinutelyPoint[],
  now: number,
  leadMinutes: number,
  wants: { start: boolean; stop: boolean },
): { signature: string | null; event: EventPush | null } {
  const upcoming = points.filter((p) => p.time * 1000 + 60_000 > now);
  const first = upcoming[0];
  if (!first) return { signature, event: null };
  const wetNow = isWet(first);
  const change = upcoming.find((p) => isWet(p) !== wetNow);
  if (!change) return { signature: "none", event: null };
  const starting = !wetNow;
  const type = starting ? "starting" : "stopping";
  const precipType = (starting ? change : first).type;
  const next = `${type}:${precipType ?? ""}`;
  const minutes = Math.max(1, Math.round((change.time * 1000 - now) / 60_000));
  if (minutes > leadMinutes) return { signature: signature ?? "none", event: null };
  if (signature === null) return { signature: next, event: null };
  if (signature === next) return { signature, event: null };
  if (!(starting ? wants.start : wants.stop)) return { signature: next, event: null };
  const title = `${precipitationLabel(precipType)} ${type} in ${minutes} ${minutes === 1 ? "minute" : "minutes"}`;
  return {
    signature: next,
    event: { kind: starting ? "minutely_precipitation_start" : "minutely_precipitation_stop", title, body: (name) => `${title} for ${name}.` },
  };
}

const iso = (seconds: unknown) => (typeof seconds === "number" ? new Date(seconds * 1000).toISOString() : null);
const capitalized = (s: string) => s.toLowerCase().replace(/\b\p{L}/gu, (c) => c.toUpperCase());

/** Pirate Weather alerts in the app's shape (same IDs as PirateWeatherClient, so taps open them). */
export function parsePirate(json: unknown): { alerts: NwsAlert[]; minutely: MinutelyPoint[] } {
  const body = (json ?? {}) as { alerts?: unknown; minutely?: { data?: unknown } };
  const raw = Array.isArray(body.alerts) ? body.alerts : [];
  const alerts = raw.map((a: any, index: number): NwsAlert => {
    const title = typeof a?.title === "string" ? a.title : null;
    return {
      id: typeof a?.uri === "string" ? a.uri : `pirate-${title ?? "alert"}-${Math.trunc(a?.time ?? 0)}-${index}`,
      event: title ?? "Weather Alert",
      severity: typeof a?.severity === "string" ? capitalized(a.severity) : "Unknown",
      urgency: "Unknown",
      headline: title,
      description: typeof a?.description === "string" ? a.description : null,
      instruction: null,
      areaDesc: Array.isArray(a?.regions) ? a.regions.join(", ") : null,
      ugc: [],
      sent: iso(a?.time),
      expires: iso(a?.expires),
      ends: null,
      messageType: "Alert",
      references: [],
    };
  });
  const data = Array.isArray(body.minutely?.data) ? (body.minutely!.data as any[]) : [];
  const minutely = data
    .filter((p) => typeof p?.time === "number")
    .map((p) => ({
      time: p.time,
      intensity: typeof p.precipIntensity === "number" ? p.precipIntensity : null,
      probability: typeof p.precipProbability === "number" ? p.precipProbability : null,
      type: typeof p.precipType === "string" ? p.precipType : null,
    }));
  return { alerts, minutely };
}
