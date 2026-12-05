import { t } from "./i18n";
import type { Knob, KnobValue } from "./types";

/** Where a parameter's value comes from, in words. */
export function layerLabel(src: string | null | undefined): string {
  if (!src) return t.layer.builtin;
  if (src === "generation") return t.layer.generation;
  if (src === "engine_overrides") return t.layer.overrides;
  if (src === "request") return t.layer.request;
  if (src.startsWith("preset:")) return t.layer.preset(src.slice(7));
  if (src.startsWith("tier:")) return t.layer.tier(src.slice(5));
  return src;
}

/** Later layers win: generation < tier < preset < engine_overrides < request. */
export function layerRank(src: string | null | undefined): number {
  if (!src) return -1;
  if (src === "generation") return 0;
  if (src.startsWith("tier:") || src.startsWith("hardware.")) return 1;
  if (src.startsWith("preset:") || src.startsWith("quality.")) return 2;
  if (src === "engine_overrides") return 3;
  return 4;
}

export const fmtVal = (v: KnobValue | undefined): string =>
  v == null ? "—" : typeof v === "boolean" ? (v ? t.on : t.off) : String(v);

export function rangeOf(k: Knob): string {
  if (k.type === "bool") return t.onOff;
  if (k.type === "choice") return (k.choices ?? []).map((c) => c ?? t.none).join(" / ");
  if (k.min != null) return `${k.min} – ${k.max}${k.unit ? ` ${k.unit}` : ""}`;
  return t.text;
}

/** Form text -> knob value. "" means "not set". */
export function parseKnob(k: Knob, raw: string): KnobValue | "" {
  if (raw === "") return "";
  if (k.type === "bool") return raw === "true";
  if (k.type === "int" || k.type === "float") return Number(raw);
  if (k.type === "choice") return raw === "null" ? null : raw;
  return raw;
}

/** A field for one knob: a select for bool/choice, a number or text box otherwise.
 *  `empty` adds a first option (or a placeholder) for "not set". */
export function KnobInput({
  knob,
  id,
  value,
  empty,
  onChange,
}: {
  knob: Knob;
  id: string;
  value: KnobValue | "" | undefined;
  empty?: string;
  onChange: (raw: string) => void;
}) {
  const shown = value === undefined || value === "" ? "" : String(value);
  if (knob.type === "bool" || knob.type === "choice") {
    const opts: KnobValue[] = knob.type === "bool" ? [true, false] : (knob.choices ?? []);
    return (
      <select id={id} value={shown} onChange={(e) => onChange(e.target.value)}>
        {empty != null && <option value="">{empty}</option>}
        {opts.map((o) => (
          <option key={String(o)} value={String(o)}>
            {knob.type === "bool" ? fmtVal(o) : (o ?? t.none)}
          </option>
        ))}
      </select>
    );
  }
  return (
    <input
      id={id}
      type={knob.type === "string" ? "text" : "number"}
      min={knob.min}
      max={knob.max}
      step={knob.step ?? (knob.type === "int" ? 1 : "any")}
      value={shown}
      placeholder={empty}
      onChange={(e) => onChange(e.target.value)}
    />
  );
}
