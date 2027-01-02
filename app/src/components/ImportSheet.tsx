// The import sheet: two folders, then what the import did (ADR 0011,
// decisions 7, 8 and 9).

import { useEffect, useState } from "react";
import { pickFolder, type Imported } from "../lib/bridge";
import { cachesLine, canImport, fileName, importSummary, importTitle, packLines } from "../lib/view";

/** A heading over a list, only when the list is not empty. */
function Listed({ title, className, children }: { title: string; className: string; children: React.ReactNode }) {
  return (
    <>
      <h2>{title}</h2>
      <ul className={`sheet-list ${className}`}>{children}</ul>
    </>
  );
}

export function ImportChoose({
  onClose,
  onStart,
}: {
  onClose: () => void;
  onStart: (photographs: string, destination: string) => void;
}) {
  const [photographs, setPhotographs] = useState<string | null>(null);
  const [destination, setDestination] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);

  async function choose(which: "photographs" | "destination") {
    try {
      const picked = await pickFolder(
        which === "photographs" ? "Choose the folder of photographs" : "Choose where the packs go",
      );
      if (picked === null) return;
      setProblem(null);
      if (which === "photographs") setPhotographs(picked);
      else setDestination(picked);
    } catch (err) {
      setProblem(String(err));
    }
  }

  const same =
    photographs !== null && destination !== null && photographs.toLowerCase() === destination.toLowerCase();
  const ready = canImport(photographs, destination);

  return (
    <section className="sheet" role="dialog" aria-labelledby="import-title">
      <h1 id="import-title">Import photographs</h1>
      <p>
        Albumen copies the files into new packs. The originals are not moved or changed, so keep or delete them as
        you like afterwards.
      </p>
      <div className="sheet-row">
        <span className="sheet-label">Photographs</span>
        <span className="sheet-value" title={photographs ?? undefined}>
          {photographs === null ? "Not chosen" : photographs}
        </span>
        <button type="button" onClick={() => void choose("photographs")}>
          Choose…
        </button>
      </div>
      <div className="sheet-row">
        <span className="sheet-label">Packs go to</span>
        <span className="sheet-value" title={destination ?? undefined}>
          {destination === null ? "Not chosen" : destination}
        </span>
        <button type="button" onClick={() => void choose("destination")}>
          Choose…
        </button>
      </div>
      {same && <p className="error">The two folders are the same. Choose another folder for the packs.</p>}
      {problem !== null && <p className="error">{problem}</p>}
      <p className="hint">
        The packs are named <code>albumen-&lt;date and time&gt;.mva</code>. The pack folder must not be inside the
        photographs' folder.
      </p>
      <div className="sheet-actions">
        <button type="button" className="ghost" onClick={onClose}>
          Cancel
        </button>
        <button type="button" className="primary" disabled={!ready} onClick={() => onStart(photographs ?? "", destination ?? "")}>
          Import
        </button>
      </div>
    </section>
  );
}

export function ImportResult({ done, onClose }: { done: Imported; onClose: () => void }) {
  const lines = packLines(done);
  const caches = cachesLine(done);
  const deduplicated = done.packs.reduce((sum, pack) => sum + pack.deduplicated, 0);

  return (
    <section className="sheet" role="dialog" aria-labelledby="import-title">
      <h1 id="import-title">{importTitle(done)}</h1>
      <p>{importSummary(done)}</p>
      {lines.length > 0 && <ul className="sheet-list packs">{lines.map((line) => <li key={line}>{line}</li>)}</ul>}
      {deduplicated > 0 && <p className="hint">A file already in the same pack is listed again and not stored twice.</p>}
      {done.warnings.length > 0 && (
        <Listed title="Warnings" className="">
          {done.warnings.map((line) => (
            <li key={line}>{line}</li>
          ))}
        </Listed>
      )}
      {caches !== null && <p className={done.refresh_problem === null ? "hint" : "error"}>{caches}</p>}
      {done.already_held.length > 0 && (
        <Listed title="Already in the library, not stored again" className="long">
          {done.already_held.map(([name, pack]) => (
            <li key={name}>
              <span title={name}>{name}</span>
              <em title={pack}>{fileName(pack)}</em>
            </li>
          ))}
        </Listed>
      )}
      {done.problems.length > 0 && (
        <Listed title="Could not be read" className="long">
          {done.problems.map((line) => (
            <li key={line}>{line}</li>
          ))}
        </Listed>
      )}
      {done.skipped.length > 0 && (
        <Listed title="Not stored" className="long">
          {done.skipped.map(([name, reason]) => (
            <li key={name}>
              <span title={name}>{fileName(name)}</span>
              <em>{reason}</em>
            </li>
          ))}
        </Listed>
      )}
      <div className="sheet-actions">
        <button type="button" className="primary" onClick={onClose}>
          Show the library
        </button>
      </div>
    </section>
  );
}

/** The sheet over the window. Escape closes it. */
export function ImportSheet({
  state,
  onClose,
  onStart,
}: {
  state: { kind: "choose" } | { kind: "result"; done: Imported };
  onClose: () => void;
  onStart: (photographs: string, destination: string) => void;
}) {
  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [onClose]);

  return (
    <div className="sheet-back">
      {state.kind === "choose" ? (
        <ImportChoose onClose={onClose} onStart={onStart} />
      ) : (
        <ImportResult done={state.done} onClose={onClose} />
      )}
    </div>
  );
}
