import { fxSummary } from "./Effects";
import { t } from "./i18n";
import { eqSummary } from "./eq";
import type { EditOp } from "./types";

/** m:ss.s */
export function fmtTime(s: number): string {
  const d = Math.max(0, Math.round(s * 10));
  return `${Math.floor(d / 600)}:${((d % 600) / 10).toFixed(1).padStart(4, "0")}`;
}

const signed = (db: number) => `${db > 0 ? "+" : ""}${db.toFixed(1)}`;

export function opText(o: EditOp): string {
  const s = t.opText;
  switch (o.op) {
    case "delete":
      return s.delete(fmtTime(o.start), fmtTime(o.end));
    case "silence":
      return s.silence(fmtTime(o.start), fmtTime(o.end));
    case "fade_in":
      return s.fade_in(o.secs);
    case "fade_out":
      return s.fade_out(o.secs);
    case "gain":
      return o.start != null && o.end != null
        ? s.gainRange(signed(o.db), fmtTime(o.start), fmtTime(o.end))
        : s.gainAll(signed(o.db));
    case "eq":
      return s.eq(eqSummary(o));
    case "fx":
      return s.fx(fxSummary(o));
    case "volume":
      return s.volume(o.points.length);
    case "plugins":
      return s.plugins(o.chain.filter((x) => !x.bypass).map((x) => x.name).join("、"));
  }
}
