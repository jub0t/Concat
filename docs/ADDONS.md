# Add-ons: the library's effect packs

Settings › **Add-ons** lists the packs of effects, filters and transitions
kept on this computer. A pack comes from Concat's library and carries its
packages whole - a manifest and a shader are small text, so there is nothing
to fetch per effect. Once a pack is here it works offline; a pack a person
removes can be fetched again.

This page is what the library produces for that to work, and what the app
does with it. The code is `src/crates/concat-host/src/packs.rs`.

## Where a pack is kept

```text
<app data>/packs/
  effects.json          # what is kept, by pack
  effects/<id>/         # one folder per package: effect.toml, effect.wgsl, …
  trials                # the packages whose shaders passed the window's trial
  staging/              # a package being written; gone when it is done
```

`effects.json` is the note beside the folder: each pack's slug, the name and
version its document gave it, the build that took it, and the packages that
are its own. `effects/<id>/` is the same layout the catalogue reads for a
package dropped in by hand, so a library package is no more trusted than one
someone wrote.

## The Hub's list

The app asks the Hub for the packs it offers:

```text
GET https://concatapp.com/api/app/v1/library?kind=effect
```

```json
{
  "items": [
    {
      "slug": "concat-library",
      "version": "1",
      "manifest": "https://concatapp.com/library/concat-library/1/pack.json"
    }
  ]
}
```

| Field | What it is |
|---|---|
| `slug` | The pack's name for good, `[a-z0-9-]`, at most 60 characters. A removal and a replacement go by it. |
| `version` | Changes when the pack's contents do. A pack whose version is already kept - and whose packages are all still in place - is not fetched again; a new build of the app takes it once more, since it may read a package the last one could not. |
| `manifest` | Where the pack's document is. It must be `https://` (or `http://` when the Hub itself is plain, for a copy on this machine). |

A pack no longer listed keeps its packages: only a newer version of a pack
takes any away, so an empty answer from a Hub that is unwell removes
nothing. Set `CONCAT_HUB` to point the app at a copy of the Hub while
building one.

## The pack document

`manifest` is one JSON document with every package of the pack inside it:

```json
{
  "format": 1,
  "slug": "concat-library",
  "name": "Concat Library",
  "version": "1",
  "packages": [
    {
      "id": "concat.mono",
      "files": [
        { "path": "effect.toml", "sha256": "…", "text": "format = 2\n…" },
        { "path": "effect.wgsl", "sha256": "…", "text": "@fragment\n…" }
      ]
    }
  ]
}
```

| Field | Required | What it is |
|---|---|---|
| `format` | yes | The document format: `1`. A pack of a later one is passed over. |
| `slug` | yes | As the Hub lists it. A document picked by hand without one is refused. |
| `name` | no | What the Add-ons page calls the pack. Empty, the page title-cases the slug. |
| `version` | yes | Which version this document is. A document without one is refused. |
| `packages[].id` | yes | The package's id, `author.name`: at least two dot-joined parts, each `[a-z0-9-]`, at most 80 characters. It names the folder. |
| `packages[].files[].path` | yes | A bare file name in the package's folder: `[a-z0-9._-]`, at most 64 characters, ending `.toml`, `.wgsl` or `.cube`. No folders, no `..`. |
| `packages[].files[].sha256` | yes | The SHA-256 of `text`'s bytes, lowercase hex, 64 characters. A package with a file that does not match its digest is left out whole. |
| `packages[].files[].text` | yes | The file's contents, as text. |

Every package must hold an `effect.toml`, and that manifest's `effect.id`
must be the package's `id`; a package that says another id, or a manifest
this build cannot read, is left out rather than written as a folder that
would fail at every start. A package that appears twice is kept once, the
first.

### Limits

Held to here as well as by the Hub, so an answer that is not the Hub's
cannot fill the disk:

| Limit | Value |
|---|---|
| The list | 4 MB |
| One pack's document | 32 MB |
| Packages in a pack | 2000 |
| Files in a package | 8 |
| One file | 2 MB |
| One package, all its files | 4 MB |

## How a pack arrives

- **Check for new add-ons** asks the Hub for its list and takes every pack
  whose version is not the one kept, checking each file against its digest
  and writing the packages into `effects/`. A pack that will not arrive, or
  will not read, is logged and waits for the next check with the version
  kept still in place.
- **Import add-on…** takes a pack document picked by hand - the file the Hub
  serves for a pack - and writes it exactly as a check would. A pack of the
  same slug already here is replaced: what its newer version leaves out goes,
  and what it adds arrives.

Both write a package into `staging/` first and move it into place whole, so
the catalogue never reads half of one. After either, the window reads the
shelves again, and a package's shader is tried before it is offered.

## Removing a pack

The bin on a row takes that pack off this computer: the packages only it
holds leave `effects/`, and it leaves `effects.json`. A package another kept
pack also lists stays, as it would after a check that dropped the pack. A
package that will not go keeps its pack listed with what is left of it, so
the page shows a pack still there to try again rather than one gone with its
files behind.

**Open add-ons folder** shows `effects/` in the file manager.

## The guide

**Docs** opens this file as a PDF. `scripts/make-addons-pdf.py` draws it
from this same markdown, and the window carries the result
(`src/crates/concat/docs/addons-guide.pdf`) inside itself: the button
writes a copy under `<app data>/guides/`, since a viewer is handed a file
rather than a slice of a program, and hands it to the platform's opener.
Edit this markdown, run the script, and the button shows the change.
