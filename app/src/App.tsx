import { useCallback, useEffect, useMemo, useState } from "react";
import {
  addSource,
  backupJournal,
  cancelRunning,
  importPhotographs,
  overview,
  photos as fetchPhotos,
  pickFolder,
  pickPackOrFolder,
  journalChange,
  refresh,
  setFavorite,
  type AlbumLine,
  type Applied,
  type ChangeArgs,
  type Imported,
  type Overview,
  type Photo,
  type Step,
} from "./lib/bridge";
import {
  backupLabel,
  byMonth,
  byName,
  favoritesOnly,
  fileName,
  groupLabel,
  inGroup,
  refreshLabel,
  search,
  stateLabel,
  stepText,
  summary,
  type Group,
} from "./lib/view";
import { Grid, PhotoView } from "./components/Gallery";
import { AlbumsSheet } from "./components/Organise";
import { ImportSheet } from "./components/ImportSheet";
import "./App.css";

interface Job {
  step: Step | null;
}

/** The sheet over the window: an import being set up, or one that ended. */
type Sheet = { kind: "choose" } | { kind: "result"; done: Imported } | { kind: "albums" };

export default function App() {
  const [view, setView] = useState<Overview | null>(null);
  const [all, setAll] = useState<Photo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [job, setJob] = useState<Job | null>(null);
  const [sheet, setSheet] = useState<Sheet | null>(null);
  const [query, setQuery] = useState("");
  const [openAt, setOpenAt] = useState<number | null>(null);
  const [details, setDetails] = useState(false);
  const [journalWarning, setJournalWarning] = useState<string | null>(null);
  const [favorites, setFavorites] = useState(false);
  const [group, setGroup] = useState<Group>({ type: "all" });
  const [albums, setAlbums] = useState<AlbumLine[]>([]);
  const [tags, setTags] = useState<string[]>([]);

  const load = useCallback(async () => {
    setError(null);
    try {
      const [held, gallery] = await Promise.all([overview(null), fetchPhotos()]);
      setView(held);
      setAll(gallery.photos);
      setJournalWarning(gallery.warning);
    } catch (err) {
      setView(null);
      setError(String(err));
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  async function add() {
    const picked = await pickPackOrFolder();
    if (picked === null) return;
    try {
      setView(await addSource(picked, null));
      setNotice("Pack added. Build the index and thumbnails to see its photographs.");
    } catch (err) {
      setError(String(err));
    }
  }

  async function update() {
    setJob({ step: null });
    setNotice(null);
    try {
      const done = await refresh((step) => setJob({ step }));
      setNotice(refreshLabel(done));
      await load();
    } catch (err) {
      setError(String(err));
    } finally {
      setJob(null);
    }
  }

  async function startImport(photographs: string, destination: string) {
    setJob({ step: null });
    setSheet(null);
    setNotice(null);
    try {
      const done = await importPhotographs(photographs, destination, (step) => setJob({ step }));
      setSheet({ kind: "result", done });
      const [held, gallery] = await Promise.all([overview(null), fetchPhotos()]);
      setView(held);
      setAll(gallery.photos);
      setJournalWarning(gallery.warning);
    } catch (err) {
      setError(String(err));
    } finally {
      setJob(null);
    }
  }

  /** One change to the journal; the grid is read again afterwards, so it
   *  always shows what the journal holds. Null when it was refused. */
  async function apply(change: ChangeArgs): Promise<Applied | null> {
    setError(null);
    try {
      const done = await journalChange(change);
      const warnings = done.warnings.join(" ");
      setJournalWarning(warnings === "" ? null : warnings);
      const gallery = await fetchPhotos();
      setAll(gallery.photos);
      setAlbums(gallery.albums);
      setTags(gallery.tags);
      setJournalWarning(gallery.warning);
      // The first change makes the journal, which the footer says.
      setView(await overview(null));
      return done;
    } catch (err) {
      setError(String(err));
      return null;
    }
  }

  async function toggleFavorite(photo: Photo) {
    const set = !photo.favorite;
    // The star answers at once; a failure puts it back.
    const mark = (value: boolean) => (held: Photo[] | null) =>
      held === null ? held : held.map((p) => (p.hash === photo.hash ? { ...p, favorite: value } : p));
    setAll(mark(set));
    try {
      const done = await setFavorite(photo.hash, set);
      const warnings = done.warnings.join(" ");
      setJournalWarning(warnings === "" ? null : warnings);
      // The first change makes the journal, which the footer says.
      setView(await overview(null));
    } catch (err) {
      setAll(mark(!set));
      setError(String(err));
    }
  }

  async function backup() {
    setError(null);
    try {
      const picked = await pickFolder("Choose where to save a copy of the journal");
      if (picked === null) return;
      setNotice(backupLabel(await backupJournal(picked)));
    } catch (err) {
      setError(String(err));
    }
  }

  const found = useMemo(() => (all === null ? [] : search(all, query)), [all, query]);
  const grouped = useMemo(() => inGroup(found, group), [found, group]);
  const shown = useMemo(() => (favorites ? favoritesOnly(grouped) : grouped), [grouped, favorites]);
  // The names of what narrows the grid, for the count above it.
  const narrowing = [groupLabel(group, albums), favorites ? "favorites only" : null]
    .filter((text) => text !== null)
    .map((text) => `, ${text}`)
    .join("");
  // A photograph that stops matching (a search typed, a favorite taken off
  // in the favorites view) must not leave the viewer past the end.
  useEffect(() => {
    if (openAt !== null && openAt >= shown.length) {
      setOpenAt(shown.length === 0 ? null : shown.length - 1);
    }
  }, [openAt, shown.length]);

  const sections = useMemo(() => byMonth(shown), [shown]);

  const close = useCallback(() => setOpenAt(null), []);
  const closeSheet = useCallback(() => setSheet(null), []);
  const open = useCallback((photo: Photo) => {
    setOpenAt(shown.findIndex((p) => p === photo));
  }, [shown]);

  if (view === null) {
    return (
      <main className="app">
        {error === null ? <p className="loading">Reading the library…</p> : <p className="error">{error}</p>}
      </main>
    );
  }

  const running = job !== null;
  const needsBuild =
    view.packs.length > 0 && (view.not_current > 0 || all === null || all.length === 0);

  return (
    <div className="app">
      <header className="toolbar">
        <div className="brand">Albumen</div>
        {all !== null && all.length > 0 && (
          <input
            className="search"
            type="search"
            value={query}
            placeholder="Search by file name"
            onChange={(event) => setQuery(event.target.value)}
            aria-label="Search by file name"
          />
        )}
        {tags.length > 0 && (
          <select
            className="pick"
            aria-label="Tag"
            value={group.type === "tag" ? group.tag : ""}
            onChange={(event) =>
              setGroup(event.target.value === "" ? { type: "all" } : { type: "tag", tag: event.target.value })
            }
          >
            <option value="">All tags</option>
            {tags.map((tag) => (
              <option key={tag} value={tag}>
                {tag}
              </option>
            ))}
          </select>
        )}
        {albums.length > 0 && (
          <select
            className="pick"
            aria-label="Album"
            value={group.type === "album" ? group.id : ""}
            onChange={(event) =>
              setGroup(
                event.target.value === "" ? { type: "all" } : { type: "album", id: Number(event.target.value) },
              )
            }
          >
            <option value="">All albums</option>
            {albums.map((album) => (
              <option key={album.id} value={album.id}>
                {album.name}
              </option>
            ))}
          </select>
        )}
        <button type="button" className="ghost" onClick={() => setSheet({ kind: "albums" })} disabled={running}>
          Albums…
        </button>
        {all !== null && all.some((photo) => photo.favorite) && (
          <button
            type="button"
            className={favorites ? "" : "ghost"}
            aria-pressed={favorites}
            onClick={() => setFavorites(!favorites)}
          >
            Favorites
          </button>
        )}
        <div className="spacer" />
        <button type="button" className="primary" onClick={() => setSheet({ kind: "choose" })} disabled={running}>
          Import…
        </button>
        <button type="button" className="ghost" onClick={() => void add()} disabled={running}>
          Add packs…
        </button>
        {view.packs.length > 0 && (
          <button
            type="button"
            className={needsBuild ? "primary" : "ghost"}
            onClick={() => void update()}
            disabled={running}
            title="Brings the index, thumbnails and photo details up to date"
          >
            {needsBuild ? "Build index and thumbnails" : "Update"}
          </button>
        )}
        <button
          type="button"
          className={details ? "" : "ghost"}
          onClick={() => setDetails(!details)}
          aria-expanded={details}
        >
          Library
        </button>
      </header>

      {running && (
        <div className="progress" role="status">
          <span>{job.step === null ? "Starting…" : stepText(job.step)}</span>
          <button type="button" className="ghost" onClick={() => void cancelRunning()}>
            Cancel
          </button>
        </div>
      )}
      {error !== null && <p className="error">{error}</p>}
      {journalWarning !== null && (
        <p className="error">
          The journal: {journalWarning}
        </p>
      )}
      {notice !== null && !running && <p className="notice">{notice}</p>}

      {details && (
        <section className="details">
          <h2>Summary</h2>
          <p>{summary(view)}</p>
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
          <p className="hint">
            The app shows the packs in <code>{fileName(view.sources_file)}</code>, one path per
            line. You can edit it by hand.
          </p>
          <ul className="sources">
            {view.sources.map((source) => (
              <li key={source.path} className={source.problem === null ? "" : "problem"}>
                <span title={source.path}>{source.path}</span>
                {source.problem !== null && <em>{source.problem}</em>}
              </li>
            ))}
          </ul>
        </section>
      )}

      <main className="content">
        {view.sources.length === 0 && (
          <div className="empty">
            <h1>Your photographs, kept exactly as they are</h1>
            <p>
              Albumen keeps photographs in <code>.mva</code> packs and shows them here. This
              library shows no pack yet.
            </p>
            <button
              type="button"
              className="primary"
              onClick={() => setSheet({ kind: "choose" })}
              disabled={running}
            >
              Import photographs…
            </button>
            <p className="hint">
              Or show packs you already have, made with the command line or another computer.
            </p>
          </div>
        )}

        {view.sources.length > 0 && all !== null && all.length === 0 && !running && (
          <div className="empty">
            <h1>No photographs to show yet</h1>
            <p>{summary(view)}</p>
            <button type="button" className="primary" onClick={() => void update()}>
              Build index and thumbnails
            </button>
          </div>
        )}

        {all !== null && all.length > 0 && shown.length === 0 && (
          <div className="empty">
            {favorites || group.type !== "all" ? (
              <>
                <h1>Nothing to show here</h1>
                <p>Nothing in this selection has a file name holding that text.</p>
              </>
            ) : (
              <>
                <h1>Nothing matches “{query}”</h1>
                <p>No file name holds that text.</p>
              </>
            )}
          </div>
        )}

        {shown.length > 0 && (
          <>
            <div className="content-head">
              <span>
                {shown.length === all?.length
                  ? `${shown.length} photographs`
                  : `${shown.length} of ${all?.length} photographs${narrowing}`}
              </span>
              {needsBuild && !running && (
                <span className="warn">Some packs changed since the last index. </span>
              )}
            </div>
            <Grid sections={sections} onOpen={open} />
          </>
        )}
      </main>

      <footer className="status">
        <div>
          <strong>Library</strong> {view.library} <span className="dim">({view.origin})</span>
        </div>
        <div>
          <strong>Journal</strong> {view.journal}
          <span className="warn">
            {" "}
            holds your albums, favorites, tags and captions; it cannot be rebuilt{" "}
            <button
              type="button"
              className="ghost small"
              disabled={!view.journal_exists || running}
              title={
                view.journal_exists
                  ? "Saves a copy of the journal in a folder you choose"
                  : "There is no journal until your first favorite, tag, caption or album"
              }
              onClick={() => void backup()}
            >
              Back up…
            </button>
          </span>
        </div>
      </footer>

      {openAt !== null && openAt >= 0 && (
        <PhotoView
          photos={shown}
          at={openAt}
          onClose={close}
          onMove={setOpenAt}
          onToggleFavorite={(photo) => void toggleFavorite(photo)}
          albums={albums}
          onChange={apply}
        />
      )}

      {sheet?.kind === "albums" && !running && (
        <div className="sheet-back">
          <AlbumsSheet
            albums={albums}
            onClose={() => setSheet(null)}
            onChange={async (change) => {
              const done = await apply(change);
              if (done !== null && change.kind === "albumDelete" && group.type === "album") {
                setGroup({ type: "all" });
              }
              return done;
            }}
          />
        </div>
      )}

      {sheet !== null && sheet.kind !== "albums" && !running && (
        <ImportSheet
          state={sheet}
          onClose={closeSheet}
          onStart={(photographs, destination) => void startImport(photographs, destination)}
        />
      )}
    </div>
  );
}
