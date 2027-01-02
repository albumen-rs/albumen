// Organise: the panel in the photo view (caption, tags, albums) and the
// sheet that manages albums. Every change goes to the journal in Rust.

import { useEffect, useState } from "react";
import type { AlbumLine, Applied, ChangeArgs, Photo } from "../lib/bridge";

/** The tags as chips, each with a cross that takes it off. */
function Chips({ items, onRemove }: { items: { key: string; label: string }[]; onRemove: (key: string) => void }) {
  return (
    <>
      {items.map((item) => (
        <span className="chip" key={item.key}>
          {item.label}
          <button type="button" aria-label={`Remove ${item.label}`} onClick={() => onRemove(item.key)}>
            ×
          </button>
        </span>
      ))}
    </>
  );
}

/** The caption, tags and albums of the photograph being viewed. */
export function OrganisePanel({
  photo,
  albums,
  onChange,
}: {
  photo: Photo;
  albums: AlbumLine[];
  onChange: (change: ChangeArgs) => Promise<Applied | null>;
}) {
  const [caption, setCaption] = useState(photo.caption ?? "");
  const [tag, setTag] = useState("");
  const [adding, setAdding] = useState(false);
  const [newAlbum, setNewAlbum] = useState("");
  useEffect(() => setCaption(photo.caption ?? ""), [photo.hash, photo.caption]);

  const inAlbums = albums.filter((album) => photo.albums.includes(album.id));
  const notInAlbums = albums.filter((album) => !photo.albums.includes(album.id));
  const hash = photo.hash;

  async function addTag() {
    if (tag.trim() === "") return;
    if ((await onChange({ kind: "tag", hash, text: tag, set: true })) !== null) setTag("");
  }

  async function newAlbumAndAdd() {
    if (newAlbum.trim() === "") return;
    const made = await onChange({ kind: "albumNew", name: newAlbum });
    if (made === null) return;
    setNewAlbum("");
    if (made.album !== null) await onChange({ kind: "member", album: made.album, hash, set: true });
  }

  return (
    <div className="organise" onClick={(event) => event.stopPropagation()}>
      <label className="organise-row">
        <span className="organise-label">Caption</span>
        <input
          type="text"
          value={caption}
          placeholder="Add a caption"
          maxLength={4096}
          onChange={(event) => setCaption(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") event.currentTarget.blur();
          }}
          onBlur={() => {
            if (caption.trim() !== (photo.caption ?? "")) {
              void onChange({ kind: "caption", hash, text: caption });
            }
          }}
        />
      </label>
      <div className="organise-row">
        <span className="organise-label">Tags</span>
        <div className="chips">
          <Chips
            items={photo.tags.map((text) => ({ key: text, label: text }))}
            onRemove={(text) => void onChange({ kind: "tag", hash, text, set: false })}
          />
          <input
            type="text"
            className="short"
            value={tag}
            placeholder="Add a tag"
            aria-label="Add a tag"
            maxLength={4096}
            onChange={(event) => setTag(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") void addTag();
            }}
          />
        </div>
      </div>
      <div className="organise-row">
        <span className="organise-label">Albums</span>
        <div className="chips">
          <Chips
            items={inAlbums.map((album) => ({ key: String(album.id), label: album.name }))}
            onRemove={(id) => void onChange({ kind: "member", album: Number(id), hash, set: false })}
          />
          {notInAlbums.length > 0 && (
            <select
              value=""
              aria-label="Add to an album"
              onChange={(event) => {
                const id = Number(event.currentTarget.value);
                if (id > 0) void onChange({ kind: "member", album: id, hash, set: true });
              }}
            >
              <option value="">Add to album…</option>
              {notInAlbums.map((album) => (
                <option key={album.id} value={album.id}>
                  {album.name}
                </option>
              ))}
            </select>
          )}
          {!adding ? (
            <button type="button" className="ghost small" onClick={() => setAdding(true)}>
              New album…
            </button>
          ) : (
            <input
              type="text"
              className="short"
              autoFocus
              value={newAlbum}
              placeholder="New album name"
              aria-label="New album name"
              maxLength={4096}
              onChange={(event) => setNewAlbum(event.target.value)}
              onBlur={() => setAdding(false)}
              onKeyDown={(event) => {
                if (event.key === "Enter") void newAlbumAndAdd();
                if (event.key === "Escape") setAdding(false);
              }}
            />
          )}
        </div>
      </div>
    </div>
  );
}

/** The albums of the library: rename, delete, make a new one. */
export function AlbumsSheet({
  albums,
  onClose,
  onChange,
}: {
  albums: AlbumLine[];
  onClose: () => void;
  onChange: (change: ChangeArgs) => Promise<Applied | null>;
}) {
  const [renaming, setRenaming] = useState<number | null>(null);
  const [name, setName] = useState("");
  const [deleting, setDeleting] = useState<number | null>(null);
  const [fresh, setFresh] = useState("");

  useEffect(() => {
    const key = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [onClose]);

  async function run(change: ChangeArgs, then: () => void) {
    if ((await onChange(change)) !== null) then();
  }

  return (
    <section className="sheet" role="dialog" aria-labelledby="albums-title">
      <h1 id="albums-title">Albums</h1>
      <p className="hint">Albums live in the journal, like favorites, tags and captions. Deleting one removes what it holds from it, not the photographs.</p>
      {albums.length === 0 && <p>There is no album yet.</p>}
      <ul className="sheet-list albums">
        {albums.map((album) => (
          <li key={album.id}>
            {renaming === album.id ? (
              <>
                <input
                  type="text"
                  autoFocus
                  value={name}
                  maxLength={4096}
                  aria-label={`New name for ${album.name}`}
                  onChange={(event) => setName(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") {
                      void run({ kind: "albumRename", album: album.id, name }, () => setRenaming(null));
                    }
                    if (event.key === "Escape") setRenaming(null);
                  }}
                />
                <button
                  type="button"
                  className="primary"
                  onClick={() => void run({ kind: "albumRename", album: album.id, name }, () => setRenaming(null))}
                >
                  Save
                </button>
              </>
            ) : (
              <>
                <span className="album-name">{album.name}</span>
                <button
                  type="button"
                  className="ghost"
                  onClick={() => {
                    setRenaming(album.id);
                    setName(album.name);
                    setDeleting(null);
                  }}
                >
                  Rename…
                </button>
                {deleting === album.id ? (
                  <button
                    type="button"
                    className="danger"
                    onClick={() => void run({ kind: "albumDelete", album: album.id }, () => setDeleting(null))}
                  >
                    Delete it
                  </button>
                ) : (
                  <button type="button" className="ghost" onClick={() => setDeleting(album.id)}>
                    Delete…
                  </button>
                )}
              </>
            )}
          </li>
        ))}
      </ul>
      <div className="sheet-row">
        <span className="sheet-label">New album</span>
        <input
          type="text"
          value={fresh}
          placeholder="A name"
          aria-label="New album name"
          maxLength={4096}
          onChange={(event) => setFresh(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              void run({ kind: "albumNew", name: fresh }, () => setFresh(""));
            }
          }}
        />
        <button
          type="button"
          className="primary"
          onClick={() => void run({ kind: "albumNew", name: fresh }, () => setFresh(""))}
        >
          Make
        </button>
      </div>
      <div className="sheet-actions">
        <button type="button" className="primary" onClick={onClose}>
          Done
        </button>
      </div>
    </section>
  );
}
