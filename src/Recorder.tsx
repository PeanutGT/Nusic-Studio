import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { fmtTime } from "./editText";
import { t } from "./i18n";
import { Pro } from "./mode";
import { errorText, type RecChannels, type RecDevice, type Recorded, type RecStatus } from "./types";

const METER_FLOOR = -60;
const stored = (k: string, d: string) => localStorage.getItem(`rec.${k}`) ?? d;
const store = (k: string, v: string) => localStorage.setItem(`rec.${k}`, v);

/**
 * Recording controls for the mixer (E6e). Rust records (cpal) and, for an overdub, plays the
 * mix preview itself so both streams share one clock; the answer says where the take goes.
 */
export default function Recorder({
  preview,
  from,
  bpm,
  title,
  target,
  onStart,
  onProgress,
  onDone,
}: {
  /** The mix preview to play while recording (an overdub), if there is one. */
  preview: string | null;
  /** Playhead, in seconds: the overdub plays from here, a plain recording is placed here. */
  from: number;
  bpm: number | null;
  title: string;
  /** Where the take will go, shown before recording (null = no audio track to put it on). */
  target: string | null;
  onStart: () => void;
  onProgress: (seconds: number) => void;
  onDone: (r: Recorded) => void;
}) {
  const [devices, setDevices] = useState<RecDevice[] | null>(null);
  const [device, setDevice] = useState(stored("device", ""));
  const [channels, setChannels] = useState<RecChannels>(stored("channels", "stereo") as RecChannels);
  const [overdub, setOverdub] = useState(stored("overdub", "1") === "1");
  const [latency, setLatency] = useState(Number(stored("latency", "0")) || 0);
  const [st, setSt] = useState<RecStatus | null>(null);
  const [level, setLevel] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const stopping = useRef(false);

  const loadDevices = () =>
    invoke<RecDevice[]>("record_devices").then(
      (d) => {
        setDevices(d);
        if (device && !d.some((x) => x.id === device)) setDevice("");
      },
      (e) => {
        setDevices([]);
        setErr(errorText(e));
      },
    );
  useEffect(() => {
    loadDevices();
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  const recording = !!st?.recording;
  useEffect(() => {
    if (!recording) return;
    let alive = true;
    let timer = 0;
    const poll = async () => {
      const s = await invoke<RecStatus>("record_status").catch(() => null);
      if (!alive || !s || stopping.current) return;
      setSt(s);
      // meter: peaks since the last poll, falling 1.5 dB per poll so short peaks stay visible
      setLevel((old) => {
        const now = s.peak_db ?? -Infinity;
        const fall = (old ?? METER_FLOOR) - 1.5;
        return Math.max(now, fall, METER_FLOOR);
      });
      onProgress(s.seconds);
      if (s.recording) timer = window.setTimeout(poll, 80);
      else stop(true); // the device stopped (unplugged, error): keep what was captured
    };
    poll();
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [recording]); // eslint-disable-line react-hooks/exhaustive-deps

  const start = async () => {
    setErr("");
    setBusy(true);
    onStart();
    try {
      const play = overdub && preview ? preview : null;
      const s = await invoke<RecStatus>("record_start", { input: { device: device || null, channels, from, play } });
      setSt(s);
      setLevel(null);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const stop = async (keep: boolean) => {
    if (stopping.current) return;
    stopping.current = true;
    setBusy(true);
    try {
      const r = await invoke<Recorded | null>("record_stop", { input: { keep, title, latency_ms: latency, bpm } });
      if (r) onDone(r);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setSt(null);
      setLevel(null);
      setBusy(false);
      stopping.current = false;
    }
  };

  const meterPct = level == null ? 0 : ((level - METER_FLOOR) / -METER_FLOOR) * 100;
  return (
    <div className="rec small-text">
      <div className="row rec-row">
        {recording ? (
          <>
            <button className="primary rec-stop" disabled={busy} onClick={() => stop(true)}>
              {t.rec.stop}
            </button>
            <button className="link" disabled={busy} onClick={() => stop(false)}>
              {t.rec.discard}
            </button>
          </>
        ) : (
          <button className="rec-go" disabled={busy || devices?.length === 0 || !target} onClick={start} title={target ? t.rec.into(target) : t.rec.noTrack}>
            <span className="rec-dot" aria-hidden="true" /> {t.rec.record}
          </button>
        )}
        <span className="mono">{fmtTime(recording ? st!.seconds : 0)}</span>
        <span
          className={`rec-meter${level != null && level > -1 ? " hot" : ""}`}
          role="meter"
          aria-label={t.rec.meter}
          aria-valuemin={METER_FLOOR}
          aria-valuemax={0}
          aria-valuenow={level == null ? METER_FLOOR : Math.round(level)}
        >
          <span style={{ width: `${meterPct}%` }} />
        </span>
        <span className="mono muted rec-db">{level == null || level <= METER_FLOOR ? "—" : `${level.toFixed(1)} dBFS`}</span>
        <span className="field">
          <label htmlFor="rec-dev">{t.rec.device}</label>
          <select
            id="rec-dev"
            value={device}
            disabled={recording}
            onChange={(e) => {
              setDevice(e.target.value);
              store("device", e.target.value);
            }}
          >
            <option value="">{t.rec.defaultDevice}</option>
            {(devices ?? []).map((d) => (
              <option key={d.id} value={d.id}>
                {d.name}
                {d.default ? t.rec.isDefault : ""}
              </option>
            ))}
          </select>
          <button className="link" disabled={recording} onClick={loadDevices}>
            {t.rec.rescan}
          </button>
        </span>
        <span className="field">
          <label htmlFor="rec-ch">{t.rec.channels}</label>
          <select
            id="rec-ch"
            value={channels}
            disabled={recording}
            onChange={(e) => {
              setChannels(e.target.value as RecChannels);
              store("channels", e.target.value);
            }}
          >
            {(["stereo", "first", "second"] as const).map((c) => (
              <option key={c} value={c}>
                {t.rec.channelName[c]}
              </option>
            ))}
          </select>
        </span>
        <label className="check" title={t.rec.overdubHint}>
          <input
            type="checkbox"
            checked={overdub}
            disabled={recording || !preview}
            onChange={(e) => {
              setOverdub(e.target.checked);
              store("overdub", e.target.checked ? "1" : "0");
            }}
          />
          {t.rec.overdub}
        </label>
        {/* H1: hidden in beginner mode; the stored value is a device calibration and still applies. */}
        <Pro>
        <span className="field" title={t.rec.latencyHint}>
          <label htmlFor="rec-lat">{t.rec.latency}</label>
          <input
            id="rec-lat"
            type="number"
            min={0}
            max={1000}
            step={1}
            value={latency}
            onChange={(e) => {
              const v = Math.min(1000, Math.max(0, Number(e.target.value) || 0));
              setLatency(v);
              store("latency", String(v));
            }}
          />
          ms
        </span>
        </Pro>
      </div>
      <div className="muted">
        {recording
          ? st!.full
            ? t.rec.full
            : t.rec.status(st!.device, st!.sample_rate, st!.overdub)
          : target
            ? t.rec.into(target)
            : t.rec.noTrack}
      </div>
      {(err || st?.error) && <div className="error">{err || st?.error}</div>}
    </div>
  );
}
