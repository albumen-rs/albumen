import { Fragment, useEffect, useRef, useState } from "react";
import {
  original,
  thumbnail,
  type AlbumLine,
  type Applied,
  type ChangeArgs,
  type Photo,
} from "../lib/bridge";
import { OrganisePanel } from "./Organise";
import { dateLabel, fileName, mime, sizeLabel, type Section } from "../lib/view";

/** One tile: asks for its thumbnail only once it is near the viewport. */
export function Tile({ photo, onOpen }: { photo: Photo; onOpen: (photo: Photo) => void }) {
  const ref = useRef<HTMLButtonElement | null>(null);
  const [visible, setVisible] = useState(false);
  const [url, setUrl] = useState<string | null>(null);
  const [state, setState] = useState<"loading" | "missing" | "error">("loading");

  useEffect(() => {
    const node = ref.current;
    if (node === null) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) {
          setVisible(true);
          observer.disconnect();
        }
      },
      { rootMargin: "400px" },
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    if (!visible) return;
    let cancelled = false;
    let made: string | null = null;
    thumbnail(photo.pack, photo.hash)
      .then((bytes) => {
        if (cancelled) return;
        if (bytes === null) {
          setState("missing");
          return;
        }
        made = URL.createObjectURL(new Blob([bytes], { type: "image/webp" }));
        setUrl(made);
      })
      .catch(() => {
        if (!cancelled) setState("error");
      });
    return () => {
      cancelled = true;
      if (made !== null) URL.revokeObjectURL(made);
    };
  }, [visible, photo.pack, photo.hash]);

  const name = fileName(photo.name);
  return (
    <button
      ref={ref}
      type="button"
      className={`tile ${url === null ? "tile-blank" : ""}`}
      title={name}
      onClick={() => onOpen(photo)}
    >
      {url !== null && <img src={url} alt={name} draggable={false} />}
      {url === null && (
        <span className={`tile-note ${state === "error" ? "problem" : ""}`}>
          {state === "loading" ? "" : state === "missing" ? "No thumbnail yet" : "Unreadable"}
        </span>
      )}
      {photo.favorite && (
        <span className="star" aria-label="Favorite">
          ★
        </span>
      )}
    </button>
  );
}

/** One grid that flows on; each month's heading spans a row of its own. */
export function Grid({
  sections,
  onOpen,
}: {
  sections: Section[];
  onOpen: (photo: Photo) => void;
}) {
  return (
    <div className="grid">
      {sections.map((section) => (
        <Fragment key={section.title}>
          <h2 className="month">
            {section.title} <span className="count">{section.photos.length}</span>
          </h2>
          {section.photos.map((photo) => (
            <Tile
              key={`${photo.pack}:${photo.frame_offset}`}
              photo={photo}
              onOpen={onOpen}
            />
          ))}
        </Fragment>
      ))}
    </div>
  );
}

/** One photograph, full size. Left and right arrows move, Home and End
 *  jump to the first and last, F marks or unmarks a favorite, Escape
 *  closes. */
export function PhotoView({
  photos,
  at,
  onClose,
  onMove,
  onToggleFavorite,
  albums,
  onChange,
}: {
  photos: Photo[];
  at: number;
  onClose: () => void;
  onMove: (at: number) => void;
  onToggleFavorite: (photo: Photo) => void;
  albums: AlbumLine[];
  onChange: (change: ChangeArgs) => Promise<Applied | null>;
}) {
  const photo = photos[at];
  const [organising, setOrganising] = useState(false);
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [tookMs, setTookMs] = useState<number | null>(null);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
      // Typing in the organise panel is not a command.
      if ((event.target as HTMLElement | null)?.closest("input, select, textarea")) return;
      if (event.key === "ArrowLeft") onMove(Math.max(0, at - 1));
      if (event.key === "ArrowRight") onMove(Math.min(photos.length - 1, at + 1));
      if (event.key === "f" || event.key === "F") onToggleFavorite(photo);
      if (event.key === "o" || event.key === "O") setOrganising(!organising);
      if (event.key === "Home") onMove(0);
      if (event.key === "End") onMove(photos.length - 1);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [at, photos.length, onClose, onMove, onToggleFavorite, photo, organising]);

  useEffect(() => {
    let cancelled = false;
    let made: string | null = null;
    setUrl(null);
    setError(null);
    setTookMs(null);
    const started = performance.now();
    original(photo.pack, photo.frame_offset)
      .then((bytes) => {
        if (cancelled) return;
        made = URL.createObjectURL(new Blob([bytes], { type: mime(photo.name) }));
        setTookMs(performance.now() - started);
        setUrl(made);
      })
      .catch((err: unknown) => {
        if (!cancelled) setError(String(err));
      });
    return () => {
      cancelled = true;
      if (made !== null) URL.revokeObjectURL(made);
    };
  }, [photo]);

  const stop = (event: React.MouseEvent) => event.stopPropagation();
  const move = (event: React.MouseEvent, to: number) => {
    event.stopPropagation();
    onMove(to);
  };

  return (
    <div className="viewer" role="dialog" aria-label={fileName(photo.name)} onClick={onClose}>
      <div className="viewer-image" onClick={stop}>
        {url !== null && <img src={url} alt={fileName(photo.name)} draggable={false} />}
        {url === null && (
          <span className={`viewer-note ${error === null ? "" : "problem"}`}>
            {error === null ? "Restoring the original…" : error}
          </span>
        )}
      </div>
      <div className="viewer-bar" onClick={stop}>
        {organising && <OrganisePanel photo={photo} albums={albums} onChange={onChange} />}
        <div className="viewer-name">
          <strong>{fileName(photo.name)}</strong>
          <button
            type="button"
            className={photo.favorite ? "viewer-star on" : "viewer-star"}
            aria-pressed={photo.favorite}
            title="Favorite (F)"
            onClick={(event) => {
              event.stopPropagation();
              onToggleFavorite(photo);
            }}
          >
            {photo.favorite ? "★" : "☆"}
          </button>
          <button
            type="button"
            className={organising ? "viewer-tool on" : "viewer-tool"}
            aria-pressed={organising}
            title="Caption, tags and albums (O)"
            onClick={(event) => {
              event.stopPropagation();
              setOrganising(!organising);
            }}
          >
            Organise
          </button>
        </div>
        <div className="viewer-meta">
          <span>{dateLabel(photo.taken_at)}</span>
          {photo.width !== null && photo.height !== null && (
            <span>
              {photo.width} × {photo.height}
            </span>
          )}
          <span>{sizeLabel(photo.size)}</span>
          {tookMs !== null && (
            <span className="dim">restored in {(tookMs / 1000).toFixed(2)} s</span>
          )}
          <span className="dim">
            {at + 1} of {photos.length}
          </span>
        </div>
      </div>
      <button
        type="button"
        className="viewer-nav prev"
        aria-label="Previous"
        disabled={at === 0}
        onClick={(event) => move(event, at - 1)}
      >
        ‹
      </button>
      <button
        type="button"
        className="viewer-nav next"
        aria-label="Next"
        disabled={at === photos.length - 1}
        onClick={(event) => move(event, at + 1)}
      >
        ›
      </button>
      <button
        type="button"
        className="viewer-close"
        aria-label="Close"
        onClick={(event) => {
          event.stopPropagation();
          onClose();
        }}
      >
        ×
      </button>
    </div>
  );
}
