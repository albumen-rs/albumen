import { useEffect, useState } from "react";
import { addSource, overview, pickPackOrFolder, type Overview } from "./lib/bridge";
import { byName, fileName, stateLabel, summary } from "./lib/view";
import "./App.css";

export default function App() {
  const [view, setView] = useState<Overview | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function load() {
    setError(null);
    try {
      setView(await overview(null));
    } catch (err) {
      setView(null);
      setError(String(err));
    }
  }

  useEffect(() => {
    void load();
  }, []);

  async function add() {
    const picked = await pickPackOrFolder();
    if (picked === null) return;
    setBusy(true);
    setError(null);
    try {
      setView(await addSource(picked, null));
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <main className="app">
      <header className="top">
        <h1>Albumen</h1>
        <button type="button" onClick={() => void add()} disabled={busy}>
          {busy ? "Adding…" : "Add a pack or folder…"}
        </button>
      </header>

      {error !== null && <p className="error">{error}</p>}
      {view === null && error === null && <p>Reading the library…</p>}

      {view !== null && (
        <>
          <section className="body">
            <p className="summary">{summary(view)}</p>
            <h2>Packs</h2>
            <table>
              <thead>
                <tr>
                  <th>Pack</th>
                  <th>Index</th>
                </tr>
              </thead>
              <tbody>
                {byName(view.packs).map((pack) => (
                  <tr key={pack.path} className={`pack ${pack.state.replace(" ", "-")}`}>
                    <td title={pack.path}>{fileName(pack.path)}</td>
                    <td>{stateLabel(pack)}</td>
                  </tr>
                ))}
              </tbody>
            </table>

            <h2>Sources</h2>
            {view.sources.length === 0 && (
              <p className="hint">
                The app shows the packs in <code>{fileName(view.sources_file)}</code>. Add one with
                the button above; it is a plain text file you can also edit by hand.
              </p>
            )}
            <ul className="sources">
              {view.sources.map((source) => (
                <li key={source.path} className={source.problem === null ? "" : "problem"}>
                  <span title={source.path}>{source.path}</span>
                  {source.problem !== null && <em>{source.problem}</em>}
                </li>
              ))}
            </ul>
          </section>

          <footer className="status">
            <div>
              <strong>Library</strong> {view.library} <span className="dim">({view.origin})</span>
            </div>
            <div>
              <strong>Journal</strong> {view.journal}
              <span className="warn"> holds your albums, favorites, tags and captions; it cannot be rebuilt: back it up</span>
            </div>
            <div>
              <strong>Index</strong> {view.index} <span className="dim">(a cache of the packs; delete it and rebuild)</span>
            </div>
          </footer>
        </>
      )}
    </main>
  );
}
