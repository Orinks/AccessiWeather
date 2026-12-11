import { describe, expect, it } from "vitest";
import { decryptText, encryptText } from "../src/crypto";
import {
  discussionChange,
  hwoChange,
  mcdChange,
  minutelyChange,
  mpdChange,
  parseActiveMcds,
  parseActiveMpds,
  parsePirate,
  parseSpcOutlookRisk,
  parseWpcEroRisk,
  spcOutlookChange,
  spsBody,
  spsChange,
  wpcEroChange,
} from "../src/events";
import { validateRegistration } from "../src/register";

const AFD = (changed: string) => `AREA FORECAST DISCUSSION\n\n.WHAT HAS CHANGED...\n${changed}\n\n&&\n`;

describe("product events", () => {
  it("baselines, then summarizes forecast discussion changes", () => {
    const first = discussionChange(null, "2026-10-16T10:00:00Z", AFD("Colder Friday."));
    expect(first.event).toBeNull();
    const second = discussionChange(first.next, "2026-10-16T16:00:00Z", AFD("Rain arrives earlier."));
    expect(second.event?.body("Home")).toBe("The Area Forecast Discussion for Home was updated by the National Weather Service. Rain arrives earlier.");
    expect(discussionChange(second.next, "2026-10-16T22:00:00Z", AFD("No significant changes.")).event).toBeNull();
  });

  it("rate-limits Hazardous Weather Outlook updates", async () => {
    const now = Date.parse("2026-10-16T12:00:00Z");
    const a = await hwoChange(null, "t1", "Outlook one", "OKX", now);
    const b = await hwoChange(a.next, "t2", "Outlook two with a new line about storms", "OKX", now);
    expect(b.event?.title).toBe("Hazardous Weather Outlook Updated");
    expect((await hwoChange(b.next, "t3", "Outlook three", "OKX", now + 60_000)).event).toBeNull();
  });

  it("announces only new Special Weather Statements", () => {
    const now = Date.now();
    const a = spsChange(null, ["s1"], now);
    expect(a.newest).toBeNull();
    expect(spsChange(a.next, ["s2", "s1"], now).newest).toBe("s2");
    expect(spsChange(a.next, ["s1"], now).newest).toBeNull();
    expect(spsBody("HEADER\n\nShort.\n\nA strong thunderstorm will impact portions of the county through 5 PM.")).toBe(
      "A strong thunderstorm will impact portions of the county through 5 PM.",
    );
  });
});

describe("rain and Pirate Weather", () => {
  const now = Date.parse("2026-10-16T12:00:00Z") ;
  const points = (wetFrom: number) =>
    Array.from({ length: 60 }, (_, i) => ({ time: now / 1000 + i * 60, intensity: i >= wetFrom ? 0.5 : 0, probability: null, type: "rain" }));

  it("notifies when rain starts within the lead time, once", () => {
    const base = minutelyChange(null, points(40), now, 15, { start: true, stop: true });
    expect(base.event).toBeNull();
    const dry = minutelyChange("stopping:rain", points(8), now, 15, { start: true, stop: true });
    expect(dry.event?.title).toBe("Rain starting in 8 minutes");
    expect(dry.event?.body("Home")).toBe("Rain starting in 8 minutes for Home.");
    expect(minutelyChange(dry.signature, points(7), now, 15, { start: true, stop: true }).event).toBeNull();
  });

  it("notifies for the first rain start when the first check saw it beyond the lead time", () => {
    const early = minutelyChange(null, points(40), now, 15, { start: true, stop: true });
    expect(early).toEqual({ signature: "none", event: null });
    expect(minutelyChange(early.signature, points(8), now, 15, { start: true, stop: true }).event?.title).toBe("Rain starting in 8 minutes");
  });

  it("parses alerts with the app's IDs", () => {
    const { alerts, minutely } = parsePirate({
      alerts: [{ title: "Yellow Warning", severity: "moderate", time: 1700000000, expires: 1700003600, regions: ["London"] }, { title: "X", uri: "https://u" }],
      minutely: { data: [{ time: 1, precipIntensity: 0.2, precipType: "rain" }] },
    });
    expect(alerts.map((a) => a.id)).toEqual(["pirate-Yellow Warning-1700000000-0", "https://u"]);
    expect(alerts[0]).toMatchObject({ severity: "Moderate", areaDesc: "London" });
    expect(minutely[0]).toEqual({ time: 1, intensity: 0.2, probability: null, type: "rain" });
  });
});

describe("keys", () => {
  it("round-trips Pirate Weather keys through AES-GCM", async () => {
    const secret = btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(32))));
    const sealed = await encryptText(secret, "pw-key_123");
    expect(sealed).not.toContain("pw-key");
    expect(await decryptText(secret, sealed)).toBe("pw-key_123");
  });

  it("accepts event switches and rejects odd keys", () => {
    const body = {
      token: "a".repeat(64),
      environment: "sandbox",
      enabled: true,
      locations: [],
      events: { hwo: true, sps: false, spc_mcd: true, wpc_mpd: true, spc_outlook: true, wpc_ero: false, precip_start: true },
      pirateWeatherKey: "abc",
    };
    expect(validateRegistration(body)).toMatchObject({
      events: ["hwo", "spc_mcd", "wpc_mpd", "spc_outlook", "precip_start"],
      pirateWeatherKey: "abc",
    });
    expect(validateRegistration({ ...body, pirateWeatherKey: "a/b" })).toBe("invalid Pirate Weather key");
  });
});

describe("IEM mesoscale discussions and outlook upgrades", () => {
  const now = Date.parse("2026-05-10T20:00:00Z");

  it("baselines and announces new active SPC MCDs and WPC MPDs", () => {
    const mcdJson = {
      mcds: [
        { product_num: 412, product_id: "mcd-412", utc_issue: "2026-05-10T19:00:00Z", utc_expire: "2026-05-10T22:00:00Z", concerning: "Severe potential...Watch likely", watch_confidence: "80%" },
        { product_num: 400, product_id: "mcd-400", utc_issue: "2026-05-10T14:00:00Z", utc_expire: "2026-05-10T18:00:00Z", concerning: "Expired" },
      ],
    };
    const active = parseActiveMcds(mcdJson, now);
    expect(active.map((m) => m.id)).toEqual(["mcd-412"]);

    const base = mcdChange(null, []);
    expect(base.event).toBeNull();
    const issued = mcdChange(base.next, active);
    expect(issued.event?.kind).toBe("spc_mcd");
    expect(issued.event?.title).toBe("SPC Mesoscale Discussion #412");
    expect(issued.event?.body("Norman")).toBe("Concerning: Severe potential...Watch likely. Watch probability: 80% for Norman.");
    expect(mcdChange(issued.next, active).event).toBeNull();

    const mpdJson = {
      mpds: [
        { product_num: 199, product_id: "mpd-199", utc_issue: "2026-05-10T19:30:00Z", utc_expire: "2026-05-11T00:30:00Z", concerning: "Heavy rainfall...Flash flooding possible" },
      ],
    };
    const activeMpd = parseActiveMpds(mpdJson, now);
    const mpdBase = mpdChange(null, []);
    expect(mpdBase.event).toBeNull();
    const mpdIssued = mpdChange(mpdBase.next, activeMpd);
    expect(mpdIssued.event?.kind).toBe("wpc_mpd");
    expect(mpdIssued.event?.title).toBe("WPC Mesoscale Precipitation Discussion #199");
    expect(mpdIssued.event?.body("Austin")).toBe("Concerning: Heavy rainfall...Flash flooding possible for Austin.");
  });

  it("notifies only on SPC Convective Outlook and WPC ERO upgrades", () => {
    const tstm = parseSpcOutlookRisk({ outlooks: [{ category: "CATEGORICAL", threshold: "TSTM", utc_expire: "2026-05-11T12:00:00Z" }] }, now);
    const slgt = parseSpcOutlookRisk({ outlooks: [{ category: "CATEGORICAL", threshold: "SLGT", utc_expire: "2026-05-11T12:00:00Z" }] }, now);
    const none = parseSpcOutlookRisk({ outlooks: [] }, now);

    const base = spcOutlookChange(null, none);
    expect(base.event).toBeNull();
    // Upgrading to General Thunderstorms (TSTM) does not notify.
    const toTstm = spcOutlookChange(base.next, tstm);
    expect(toTstm.event).toBeNull();
    // Upgrading from TSTM to SLGT notifies.
    const toSlgt = spcOutlookChange(toTstm.next, slgt);
    expect(toSlgt.event?.kind).toBe("spc_outlook_upgrade");
    expect(toSlgt.event?.title).toBe("SPC Outlook Upgraded to Slight Risk");
    expect(toSlgt.event?.body("Norman")).toBe("Day 1 Convective Outlook for Norman upgraded from General Thunderstorms to Slight Risk (level 2 of 5).");
    // Same level or downgrade does not notify.
    expect(spcOutlookChange(toSlgt.next, slgt).event).toBeNull();
    expect(spcOutlookChange(toSlgt.next, tstm).event).toBeNull();

    const mrglEro = parseWpcEroRisk({ outlooks: [{ threshold: "MRGL", utc_issue: "2026-05-10T12:00:00Z", utc_expire: "2026-05-11T12:00:00Z" }] }, now);
    const mdtEro = parseWpcEroRisk({ outlooks: [{ threshold: "MDT", utc_issue: "2026-05-10T12:00:00Z", utc_expire: "2026-05-11T12:00:00Z" }] }, now);
    const eroBase = wpcEroChange(null, mrglEro);
    expect(eroBase.event).toBeNull();
    const eroUp = wpcEroChange(eroBase.next, mdtEro);
    expect(eroUp.event?.kind).toBe("wpc_ero_upgrade");
    expect(eroUp.event?.title).toBe("Excessive Rainfall Outlook Upgraded to Moderate Risk");
    expect(eroUp.event?.body("Austin")).toBe("WPC Day 1 Excessive Rainfall Outlook for Austin upgraded from Marginal Risk to Moderate Risk (level 3 of 4).");
  });

  it("parses single-object outlook payloads returned by IEM SPC and WPC endpoints", () => {
    const spcSingle = parseSpcOutlookRisk(
      { outlook: { category: "CATEGORICAL", threshold: "ENH", utc_expire: "2026-05-11T12:00:00Z" } },
      now,
    );
    expect(spcSingle).toEqual({ rank: 4, threshold: "ENH", label: "Enhanced Risk" });

    const wpcSingle = parseWpcEroRisk(
      { outlook: { threshold: "SLGT", utc_issue: "2026-05-10T12:00:00Z", utc_expire: "2026-05-11T12:00:00Z" } },
      now,
    );
    expect(wpcSingle).toEqual({ rank: 2, threshold: "SLGT", label: "Slight Risk" });

    const emptyObj = parseWpcEroRisk({ outlook: {} }, now);
    expect(emptyObj).toEqual({ rank: 0, threshold: null, label: "None" });
  });
});
