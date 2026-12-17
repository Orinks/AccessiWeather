import { afterEach, describe, expect, it, vi } from "vitest";
import { alertKey, alertSoundName, buildPayload, contentHash, decide, isActive, parseAlerts, wants, zonesFromPoint, type NwsAlert } from "../src/alerts";
import { base64url, isDeadToken, pemToDer, signProviderToken } from "../src/apns";
import { alertExpiration, bucket, eventPayload, eventSoundName, resolveBaseline, runCheck, spsCoveredByAlert, type Env } from "../src/index";
import { planNotifications, type LocationRow } from "../src/plan";
import { validateRegistration } from "../src/register";

const feature = (props: Record<string, unknown>) => ({ properties: { id: "urn:a1", event: "Flood Warning", severity: "Severe", urgency: "Expected", headline: "Flood Warning until 6 PM", geocode: { UGC: ["NYZ072"] }, sent: "2026-10-16T10:00:00-04:00", messageType: "Alert", references: [], ...props } });
const alert = (props: Record<string, unknown> = {}): NwsAlert => parseAlerts({ features: [feature(props)] })[0];
const token = "a".repeat(64);
const location = (over: Partial<LocationRow> = {}): LocationRow => ({ token, location_id: "L1", name: "Home", zones: "NYZ072,NYC061", baselined: 1, environment: "production", severities: "extreme,severe", notify_unknown: 0, ...over });

describe("alerts", () => {
  it("parses NWS features and skips malformed ones", () => {
    const alerts = parseAlerts({ features: [feature({}), { properties: { id: 5 } }, {}] });
    expect(alerts).toHaveLength(1);
    expect(alerts[0].ugc).toEqual(["NYZ072"]);
  });

  it("keys updates by the earliest referenced alert", () => {
    const a = alert({ id: "urn:a3", references: [
      { identifier: "urn:a2", sent: "2026-10-16T11:00:00-04:00" },
      { identifier: "urn:a1", sent: "2026-10-16T14:30:00Z" },
    ] });
    expect(alertKey(a)).toBe("urn:a1");
    expect(alertKey(alert())).toBe("urn:a1");
  });

  it("decides new, updated and escalated", () => {
    expect(decide(undefined, "h", 4)).toBe("new");
    expect(decide({ content_hash: "h", severity: 4 }, "h", 4)).toBeNull();
    expect(decide({ content_hash: "h", severity: 4 }, "x", 4)).toBe("updated");
    expect(decide({ content_hash: "h", severity: 3 }, "x", 4)).toBe("escalated");
  });

  it("filters by the device's severities", () => {
    expect(wants("extreme,severe", false, "Severe")).toBe(true);
    expect(wants("extreme,severe", false, "Minor")).toBe(false);
    expect(wants("", true, "Unknown")).toBe(true);
    expect(wants("extreme", false, "Unknown")).toBe(false);
  });

  it("drops cancelled and ended alerts", () => {
    const now = Date.parse("2026-10-16T12:00:00Z");
    expect(isActive(alert({ messageType: "Cancel" }), now)).toBe(false);
    expect(isActive(alert({ ends: "2026-10-16T11:00:00Z", expires: "2026-10-16T10:00:00Z" }), now)).toBe(false);
    expect(isActive(alert({ ends: "2026-10-16T13:00:00Z" }), now)).toBe(true);
  });

  it("hashes content so edits change it", async () => {
    expect(await contentHash(alert())).toBe(await contentHash(alert({ id: "urn:other" })));
    expect(await contentHash(alert())).not.toBe(await contentHash(alert({ headline: "Extended" })));
  });

  it("formats pushes like the app's local notifications", () => {
    const loc = { id: "L1", name: "Home" };
    expect((buildPayload("new", alert(), loc).aps as any).alert).toEqual({ title: "Severe alert: Flood Warning", subtitle: "Home", body: "Flood Warning until 6 PM" });
    expect((buildPayload("updated", alert(), loc).aps as any).alert.title).toBe("Updated alert: Flood Warning");
    expect((buildPayload("escalated", alert(), loc).aps as any).alert.title).toBe("Escalated to Severe: Flood Warning");
    expect(buildPayload("new", alert(), loc)).toMatchObject({ alertID: "urn:a1", locationID: "L1" });
    expect((buildPayload("new", alert(), loc).aps as any)["interruption-level"]).toBe("time-sensitive");
    expect((buildPayload("new", alert({ severity: "Moderate" }), loc).aps as any)["interruption-level"]).toBeUndefined();
  });

  it("reads forecast, county and fire zones from /points", () => {
    expect(zonesFromPoint({ properties: { forecastZone: "https://api.weather.gov/zones/forecast/NYZ072", county: "https://api.weather.gov/zones/county/NYC061", fireWeatherZone: "https://api.weather.gov/zones/fire/NYZ212" } })).toEqual(["NYZ072", "NYC061", "NYZ212"]);
    expect(zonesFromPoint({})).toEqual([]);
  });
});

describe("planNotifications", () => {
  const byZone = (a: NwsAlert) => new Map(a.ugc.map((z) => [z, [a]]));

  it("baselines a new location without pushing", () => {
    const a = alert();
    const plan = planNotifications([location({ baselined: 0 })], byZone(a), new Map(), new Map([[a.id, "h"]]), new Set());
    expect(plan.sends).toHaveLength(0);
    expect(plan.baselineRecords).toEqual([{ token, key: "urn:a1", hash: "h", severity: 4 }]);
    expect(plan.baselined).toEqual([{ token, location_id: "L1" }]);
  });

  it("pushes Extreme and Severe alerts already active where a current location arrived", () => {
    const severe = alert();
    const moderate = alert({ id: "urn:a2", severity: "Moderate" });
    const zones = new Map([["NYZ072", [severe, moderate]]]);
    const plan = planNotifications([location({ baselined: 2, severities: "extreme,severe,moderate" })], zones, new Map(), new Map([[severe.id, "h"], [moderate.id, "m"]]), new Set());
    expect(plan.sends.map((s) => [s.kind, s.key])).toEqual([["new", "urn:a1"]]);
    expect(plan.baselineRecords.map((r) => r.key)).toEqual(["urn:a2"]);
    expect(plan.baselined).toEqual([{ token, location_id: "L1" }]);
  });

  it("does not baseline when the location's zones failed to load", () => {
    const plan = planNotifications([location({ baselined: 0 })], new Map(), new Map(), new Map(), new Set(["NYC061"]));
    expect(plan.baselined).toHaveLength(0);
  });

  it("sends each alert once per device, under its first matching location", () => {
    const a = alert();
    const plan = planNotifications([location(), location({ location_id: "L2", name: "Work" })], byZone(a), new Map(), new Map([[a.id, "h"]]), new Set());
    expect(plan.sends.map((s) => [s.kind, s.location.name])).toEqual([["new", "Home"]]);
  });

  it("skips alerts already sent with the same content and unwanted severities", () => {
    const a = alert();
    const sent = new Map([[`${token}|urn:a1`, { token, alert_key: "urn:a1", content_hash: "h", severity: 4 }]]);
    expect(planNotifications([location()], byZone(a), sent, new Map([[a.id, "h"]]), new Set()).sends).toHaveLength(0);
    const minor = alert({ severity: "Minor" });
    expect(planNotifications([location()], byZone(minor), new Map(), new Map([[minor.id, "h"]]), new Set()).sends).toHaveLength(0);
  });
});

describe("registration", () => {
  const body = { token, environment: "production", enabled: true, severities: ["Severe", "bogus"], notifyUnknown: false, locations: [{ id: "L1", name: "Home", latitude: 40.7, longitude: -74 }] };

  it("accepts a valid body and normalizes severities", () => {
    expect(validateRegistration(body)).toMatchObject({ token, severities: ["severe"], enabled: true });
  });

  it("rejects bad tokens, environments and too many locations", () => {
    expect(validateRegistration({ ...body, token: "xyz" })).toBe("invalid device token");
    expect(validateRegistration({ ...body, environment: "dev" })).toBe("invalid environment");
    expect(validateRegistration({ ...body, locations: Array(21).fill(body.locations[0]) })).toBe("invalid locations");
    expect(validateRegistration(null)).toBe("body must be a JSON object");
  });
});

describe("apns", () => {
  it("signs an ES256 provider token that verifies, even from a .p8 pasted with spaces", async () => {
    const pair = await crypto.subtle.generateKey({ name: "ECDSA", namedCurve: "P-256" }, true, ["sign", "verify"]);
    const der = await crypto.subtle.exportKey("pkcs8", pair.privateKey);
    const b64 = btoa(String.fromCharCode(...new Uint8Array(der)));
    const pem = `-----BEGIN PRIVATE KEY----- ${b64.match(/.{1,64}/g)!.join(" ")} -----END PRIVATE KEY-----`;
    expect(new Uint8Array(pemToDer(pem))).toEqual(new Uint8Array(der));
    const jwt = await signProviderToken({ APNS_KEY_P8: pem, APNS_KEY_ID: "ABC123DEFG", APNS_TEAM_ID: "GANLL6R3Q9", APNS_TOPIC: "t" }, 1_700_000_000);
    const [h, c, s] = jwt.split(".");
    expect(JSON.parse(atob(h.replace(/-/g, "+").replace(/_/g, "/")))).toEqual({ alg: "ES256", kid: "ABC123DEFG" });
    expect(JSON.parse(atob(c))).toEqual({ iss: "GANLL6R3Q9", iat: 1_700_000_000 });
    const sig = Uint8Array.from(atob(s.replace(/-/g, "+").replace(/_/g, "/") + "==".slice(0, (4 - (s.length % 4)) % 4)), (ch) => ch.charCodeAt(0));
    expect(await crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, pair.publicKey, sig, new TextEncoder().encode(`${h}.${c}`))).toBe(true);
    expect(base64url("hi?")).toBe("aGk_");
  });

  it("treats unregistered and bad tokens as dead", () => {
    expect(isDeadToken({ status: 410, reason: "Unregistered" })).toBe(true);
    expect(isDeadToken({ status: 400, reason: "BadDeviceToken" })).toBe(true);
    expect(isDeadToken({ status: 429, reason: "TooManyRequests" })).toBe(false);
  });
});

describe("baseline and expiration", () => {
  it("keeps baselined state when current location moves within the same NWS zones", () => {
    expect(resolveBaseline({ zones: "NJZ019,NJC005", baselined: 1 }, "NJC005,NJZ019", true)).toBe(1);
    expect(resolveBaseline({ zones: "NJZ019,NJC005", baselined: 1 }, "PAZ071,PAC101", true)).toBe(2);
    expect(resolveBaseline(undefined, "NJZ019,NJC005", true)).toBe(2);
    expect(resolveBaseline(undefined, "NJZ019,NJC005", false)).toBe(0);
  });

  it("picks the latest future ends or expires timestamp for APNs expiration", () => {
    const now = Date.parse("2026-12-06T12:00:00Z");
    const a = alert({ ends: "2026-12-06T11:00:00Z", expires: "2026-12-06T18:00:00Z" });
    expect(alertExpiration(a, now)).toBe(Math.floor(Date.parse("2026-12-06T18:00:00Z") / 1000));
    const b = alert({ ends: "2026-12-06T11:00:00Z", expires: "2026-12-06T11:30:00Z" });
    expect(alertExpiration(b, now)).toBe(Math.floor((now + 6 * 3_600_000) / 1000));
  });

  it("only treats an SPS as covered by an alert when the device wants that alert's severity", () => {
    const sps = alert({ event: "Special Weather Statement", severity: "Moderate", geocode: { UGC: ["NYZ072"] } });
    const byZone = new Map([["NYZ072", [sps]]]);
    expect(spsCoveredByAlert(location({ severities: "" }), byZone)).toBe(false);
    expect(spsCoveredByAlert(location({ severities: "extreme,severe" }), byZone)).toBe(false);
    expect(spsCoveredByAlert(location({ severities: "extreme,severe,moderate" }), byZone)).toBe(true);
  });
});

describe("sound pack push payloads", () => {
  it("maps alert kinds and severities to canonical iOS sound pack filenames", () => {
    expect(alertSoundName("new", "Extreme")).toBe("aw-extreme.caf");
    expect(alertSoundName("new", "Severe")).toBe("aw-severe.caf");
    expect(alertSoundName("escalated", "Moderate")).toBe("aw-moderate.caf");
    expect(alertSoundName("new", "Minor")).toBe("aw-minor.caf");
    expect(alertSoundName("new", "Unknown")).toBe("aw-unknown.caf");
    expect(alertSoundName("updated", "Severe")).toBe("aw-alert-updated.caf");

    const payload = buildPayload("new", alert({ severity: "Severe" }), { id: "L1", name: "Home" }) as { aps: { sound: string } };
    expect(payload.aps.sound).toBe("aw-severe.caf");
    const updatedPayload = buildPayload("updated", alert({ severity: "Severe" }), { id: "L1", name: "Home" }) as { aps: { sound: string } };
    expect(updatedPayload.aps.sound).toBe("aw-alert-updated.caf");
  });

  it("maps event push kinds to canonical iOS sound pack filenames", () => {
    expect(eventSoundName("discussion_update")).toBe("aw-discussion.caf");
    expect(eventSoundName("spc_mcd")).toBe("aw-discussion.caf");
    expect(eventSoundName("wpc_mpd")).toBe("aw-discussion.caf");
    expect(eventSoundName("hwo_update")).toBe("aw-severe-risk.caf");
    expect(eventSoundName("spc_outlook_upgrade")).toBe("aw-severe-risk.caf");
    expect(eventSoundName("wpc_ero_upgrade")).toBe("aw-severe-risk.caf");
    expect(eventSoundName("sps_issued")).toBe("aw-alert.caf");
    expect(eventSoundName("minutely_precipitation_start")).toBe("aw-notify.caf");
    expect(eventSoundName("minutely_precipitation_stop")).toBe("aw-notify.caf");

    const afd = eventPayload(
      { kind: "discussion_update", title: "Forecast Discussion Updated", body: () => "Updated" },
      { id: "L1", name: "Home" },
    ) as { aps: { sound: string }; eventKind: string };
    expect(afd.aps.sound).toBe("aw-discussion.caf");
    expect(afd.eventKind).toBe("discussion_update");
  });
});

function fakeDb(initialRows: any[], initialOffices: Array<{ office: string; product: string; state: string; updated_at: number }> = []) {
  const offices = new Map(initialOffices.map((r) => [`${r.office}|${r.product}`, { ...r }]));
  const prepare = (sql: string) => {
    const stmt = {
      sql,
      params: [] as any[],
      bind(...params: any[]) {
        stmt.params = params;
        return stmt;
      },
      async all() {
        if (sql.includes("FROM locations l JOIN devices d")) return { results: initialRows };
        if (sql.includes("FROM sent")) return { results: [] };
        if (sql.includes("FROM offices")) return { results: [...offices.values()] };
        return { results: [] };
      },
      async first() {
        if (sql.includes("FROM meta WHERE key = 'apns_jwt'")) {
          return { value: "jwt-token", updated_at: Date.parse("2026-05-10T18:00:00Z") };
        }
        return null;
      },
      async run() {
        return {};
      },
    };
    return stmt;
  };
  return {
    offices,
    db: {
      prepare,
      async batch(stmts: any[]) {
        for (const s of stmts) {
          if (s.sql.includes("INSERT INTO offices")) {
            const [office, product, state, updated_at] = s.params;
            offices.set(`${office}|${product}`, { office, product, state, updated_at });
          }
        }
        return [];
      },
    } as unknown as D1Database,
  };
}

describe("IEM scheduling and push-cap delivery", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("rotates busy IEM polling buckets by oldest updated_at so no subscription starves", async () => {
    // Pick 4 coordinates that all hash to bucket 0 for SPC_MCD.
    const coords: Array<{ lat: number; lon: number; key: string }> = [];
    for (let i = 0; coords.length < 4 && i < 200; i++) {
      const lat = 35 + i * 0.1;
      const lon = -97;
      const key = `pt:${lat.toFixed(4)},${lon.toFixed(4)}|SPC_MCD`;
      if (bucket(key, 10) === 0) coords.push({ lat, lon, key });
    }
    expect(coords).toHaveLength(4);
    const rows = coords.map((c, idx) => ({
      token: `${idx}`.repeat(64).slice(0, 64),
      location_id: `L${idx}`,
      name: `Loc ${idx}`,
      zones: "OKZ025",
      office: "OUN",
      latitude: c.lat,
      longitude: c.lon,
      baselined: 1,
      pw_baselined: 1,
      minutely_signature: null,
      environment: "production",
      severities: "",
      notify_unknown: 0,
      events: "spc_mcd",
      pw_key: null,
    }));
    const { db } = fakeDb(rows);
    const polledCoords = new Set<string>();
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      if (url.includes("/alerts/active")) return new Response(JSON.stringify({ features: [] }), { status: 200 });
      if (url.includes("/json/spcmcd.py")) {
        const u = new URL(url);
        polledCoords.add(`${u.searchParams.get("lat")},${u.searchParams.get("lon")}`);
        return new Response(JSON.stringify({ mcds: [] }), { status: 200 });
      }
      return new Response("{}", { status: 200 });
    });

    const env = { DB: db, NWS_USER_AGENT: "test", KEY_ENCRYPTION_KEY: "", APNS_KEY_ID: "K", APNS_TEAM_ID: "T", APNS_BUNDLE_ID: "B", APNS_PRIVATE_KEY: "" } as Env;
    const t0 = 10 * 60_000 * 1000; // minute % 10 === 0
    await runCheck(env, t0);
    expect(polledCoords.size).toBe(3); // capped at MAX_IEM_REQUESTS = 3 on tick 1
    await runCheck(env, t0 + 10 * 60_000); // next bucket-0 cycle
    expect(polledCoords.size).toBe(4); // 4th pair polled instead of starving
  });

  it("drains overflow IEM recipients across runs instead of dropping them at the 20-push cap", async () => {
    const lat = 35.2226;
    const lon = -97.4395;
    const pointKey = `pt:${lat.toFixed(4)},${lon.toFixed(4)}`;
    const targetBucket = bucket(`${pointKey}|SPC_MCD`, 10);
    const rows = Array.from({ length: 21 }, (_, idx) => ({
      token: idx.toString(16).padStart(64, "0"),
      location_id: "L1",
      name: "Norman",
      zones: "OKZ025",
      office: "OUN",
      latitude: lat,
      longitude: lon,
      baselined: 1,
      pw_baselined: 1,
      minutely_signature: null,
      environment: "production",
      severities: "",
      notify_unknown: 0,
      events: "spc_mcd",
      pw_key: null,
    }));
    const { db, offices } = fakeDb(rows, [
      { office: pointKey, product: "SPC_MCD", state: JSON.stringify({ ids: [] }), updated_at: 1 },
    ]);
    const sentTokens = new Set<string>();
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = String(input);
      if (url.includes("/alerts/active")) return new Response(JSON.stringify({ features: [] }), { status: 200 });
      if (url.includes("/json/spcmcd.py")) {
        return new Response(
          JSON.stringify({
            mcds: [{ product_num: 123, product_id: "MCD-123", utc_issue: "2026-05-10T17:00:00Z", utc_expire: "2026-05-10T20:00:00Z", concerning: "Severe potential" }],
          }),
          { status: 200 },
        );
      }
      if (url.includes("api.push.apple.com/3/device/")) {
        sentTokens.add(url.split("/").pop()!);
        return new Response("", { status: 200 });
      }
      return new Response("{}", { status: 200 });
    });

    const baseMinute = Math.floor(Date.parse("2026-05-10T18:00:00Z") / 60_000);
    const tick1Minute = baseMinute + ((targetBucket - (baseMinute % 10) + 10) % 10);
    const env = { DB: db, NWS_USER_AGENT: "test", KEY_ENCRYPTION_KEY: "", APNS_KEY_ID: "K", APNS_TEAM_ID: "T", APNS_BUNDLE_ID: "B", APNS_PRIVATE_KEY: "" } as Env;
    await runCheck(env, tick1Minute * 60_000);
    expect(sentTokens.size).toBe(20);
    expect(JSON.parse(offices.get(`${pointKey}|SPC_MCD`)!.state).pending).toHaveLength(1);

    // Next minute (outside the 10-minute IEM poll bucket) drains the 21st recipient!
    await runCheck(env, (tick1Minute + 1) * 60_000);
    expect(sentTokens.size).toBe(21);
    expect(JSON.parse(offices.get(`${pointKey}|SPC_MCD`)!.state).pending).toBeUndefined();
  });
});
