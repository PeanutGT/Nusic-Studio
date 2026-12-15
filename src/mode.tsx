import { createContext, useCallback, useContext, useState, type ReactNode } from "react";
import { t } from "./i18n";

/**
 * H1 beginner / pro mode. A view setting only: it lives in this browser profile's localStorage
 * (like the editor's waveform/spectrogram choice) and never goes into settings, mixes, edit lists
 * or takes. Hidden controls keep their saved values, and the Rust renderer never sees the mode,
 * so the same project renders and exports the same samples in both modes.
 * `tests/ui_mode.rs` (cargo test) checks that this stays true.
 */
export type UiMode = "beginner" | "pro";

const KEY = "nusic.uiMode";

/** The stored mode, or null before the first run picked one. */
export function storedMode(): UiMode | null {
  const v = localStorage.getItem(KEY);
  return v === "beginner" || v === "pro" ? v : null;
}

/**
 * Default when nothing is stored: pro for an install that already works (engine set up, or the
 * wizard was skipped before), so existing users keep today's screen; beginner for a fresh install,
 * where the wizard also offers the choice.
 */
export function defaultMode(engineReady: boolean, setupSkipped: boolean): UiMode {
  return engineReady || setupSkipped ? "pro" : "beginner";
}

type Ctx = { mode: UiMode; pro: boolean; setMode: (m: UiMode) => void };
const ModeContext = createContext<Ctx>({ mode: "pro", pro: true, setMode: () => {} });

export function ModeProvider({ children }: { children: ReactNode }) {
  const [mode, set] = useState<UiMode>(() => storedMode() ?? "pro");
  const setMode = useCallback((m: UiMode) => {
    localStorage.setItem(KEY, m);
    set(m);
  }, []);
  return <ModeContext.Provider value={{ mode, pro: mode === "pro", setMode }}>{children}</ModeContext.Provider>;
}

export const useMode = () => useContext(ModeContext);

/** Shown only in pro mode: advanced parameters, effect details, plugins. */
export function Pro({ children }: { children: ReactNode }) {
  return useMode().pro ? <>{children}</> : null;
}

/** A one-sentence explanation of a step, shown only in beginner mode. */
export function Explain({ text }: { text: string }) {
  return useMode().pro ? null : <p className="muted small-text hint-line explain">{text}</p>;
}

/** The two modes as radio cards (Settings and the first-run wizard). */
export function ModePicker() {
  const { mode, setMode } = useMode();
  return (
    <div className="modes" role="radiogroup" aria-label={t.uiMode.title}>
      {(["beginner", "pro"] as UiMode[]).map((m) => (
        <label key={m} className={mode === m ? "mode on" : "mode"}>
          <input type="radio" name="ui-mode" checked={mode === m} onChange={() => setMode(m)} />
          <strong>{t.uiMode[m]}</strong>
          <span className="muted small-text">{m === "beginner" ? t.uiMode.beginnerHint : t.uiMode.proHint}</span>
        </label>
      ))}
    </div>
  );
}
