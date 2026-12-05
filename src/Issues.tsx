import { t } from "./i18n";
import type { Issue } from "./types";

function issueText(i: Issue): string {
  const label = t.issue[i.code]?.(i) ?? i.code;
  return i.at > 0 ? `${label} @ ${t.atTime(i.at)}` : label;
}

/** Automatic-check findings as chips (or a muted "ok" / "not run" line). */
export default function Issues({ issues }: { issues: Issue[] | null }) {
  if (issues === null) return <span className="muted">{t.checkNone}</span>;
  if (issues.length === 0) return <span className="muted">{t.checkOk}</span>;
  return (
    <span className="issues">
      {issues.map((i, n) => (
        <span key={n} className="chip warn">
          {issueText(i)}
        </span>
      ))}
    </span>
  );
}
