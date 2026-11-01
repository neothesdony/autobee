# Staff portraits — provenance

The sixteen bees in this directory are the hive's staff. Each character in
`src/staff.ts` has one portrait named after its given name.

Six were carried over from the **beebots** dashboard, which generated them as
its three named bees and their persona variants:

| here | beebots source |
|---|---|
| `vela` | `dashboard/public/bees/bizzy.jpg` |
| `cinder` | `dashboard/public/bees/boozy.jpg` |
| `nettle` | `dashboard/public/bees/breezy.jpg` |
| `glass` | `data/bee-images/bee1.jpg` |
| `plumb` | `data/bee-images/bee2.jpg` |
| `wire` | `data/bee-images/bee3.jpg` |

The other ten — `ash`, `brine`, `flint`, `harrow`, `kestrel`, `marrow`,
`quill`, `rook`, `sable`, `tallow` — were generated on 2026-11-01 with
FLUX.2 [klein] 4B on Cloudflare Workers AI, prompting for the same glossy
3D cartoon bee style as the originals.

Sources live in `dashboard/assets/staff-src/`; this directory holds the
128×128 WebP renders the dashboard actually loads. Regenerate with:

```sh
cd dashboard && ./scripts/staff-avatars.sh
```
