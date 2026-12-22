# Theme and layout

Descriptive specification (not a decision). The rationale is in the ADRs. If something is
changed here, the constants in the code must be updated too. The locations are given alongside.
Check the current look: `cargo xtask screenshot` → `target/screenshots/ui.png`.

## Character

Dark, calm, low contrast in the chrome. The attention belongs to the model.
**One** accent color (mint) for selection, hover, the primary button and focus.
No second accent. Errors are red, warnings amber, both used sparingly.

## Colors – UI (sRGB, `crates/qoob3d-app/src/theme.rs`)

| Token | Value | Usage |
| --- | --- | --- |
| `ACCENT` | `#3DE0B0` | Hover on the ViewCube, orbit pivot, primary button, brand |
| `PANEL_BG` | `#1D1F23` | Toolbar, browser |
| `PANEL_BG_DARK` | `#17191C` | Input fields, text on the primary button |
| `STROKE` | `#2C3036` | Separators, frames |
| `TEXT` | `#D4D7DC` | Text |
| `TEXT_MUTED` | `#8A9099` | Captions, status line, hints |
| `OVERLAY_BG` | `#1D1F23` at 90 % opacity | Navigation bar and empty state in the viewport |
| Warning (amber) | `#F5A623` | Exclusion zones (hatched), single-nozzle zones (tinted) |
| `ERROR` | `#E5534B` | Failed parts, service not reachable |

## Colors – viewport (linear, `crates/qoob3d-render/src/renderer.rs::palette`)

| Token | Value (linear) | Usage |
| --- | --- | --- |
| `BG_TOP` / `BG_BOTTOM` | `0.032, 0.036, 0.042` / `0.010, 0.011, 0.013` | Gradient |
| `BODY` | `0.50, 0.53, 0.57` | Solid bodies |
| `EDGE` | `0.006, 0.007, 0.008` | Edges, 1.3 pt |
| `GRID_MINOR` / `GRID_MAJOR` | gray, α 0.35 / 0.6 | Grid (powers of ten) |
| `PLATE_FILL` / `PLATE_BORDER` | slightly brighter than the background / light gray | Print bed |
| `AXIS_X` / `AXIS_Y` / `AXIS_Z` | red / green / blue | Axes (Z as a line up to ¼ of the bed width) |
| `CUT` | `0.807, 0.227, 0.042` (`#E8833A`) | Material in the cut of a section, flat, unlit (AG-MC-18) |
| `THIN_COLOR` (`project_render.rs`) | `#FF00C8` as a part tint, lit | Walls thinner than the limit of a render (AG-MC-19) |
| `PRINT_COLORS` (`project_render.rs`) | bed `#2F80ED`, stepped `#F2A900`, overhang `#E5484D` as tints, lit; half mixed with `PRINT_CLEAN` on faces a part does not declare as seen | A render with `print_surfaces` (AG-MC-28): where a part lies on the bed, shows terraces, needs support. Blue, amber and red stay apart for the common colour blindnesses |
| A part's `color` with an opacity (`#RRGGBBAA`) | the part's tint, lit, blended over what is opaque behind it with that opacity | Translucent parts (AG-RD-02): one layer of glass; opaque in pictures that mark faces and in edges-only pictures |
| `PRINT_CLEAN` (`project_render.rs`) | `#C8CCD0` as a part tint, lit | Every other face of that render, instead of the part's own colour, which could be one of the three |
| `EDGE_COLOR` (`mcp/render.rs`) | `#FFE600`, flat, unlit | The visible edges of a render with `style: "edges"`, unless `edge_color` names another (AG-MC-22): yellow stands out over photos of grey ships and water |

Lighting: key light from the top left as seen by the viewer, fill light from the bottom right,
sky/ground ambient. This makes faces with different orientations distinguishable in every
view.

## App icon (`crates/qoob3d-app/assets/`, WA-OP-06)

A cube with one corner cut out, in `ACCENT`, seen from the iso view and drawn by our own
renderer, on a dark plate (gradient `#2A2E34` to `PANEL_BG_DARK`, hairline `#3A4048`). The
plate is 824 px in a 1024 px picture with a corner radius of 186 px, the grid of macOS
icons; the cube is 600 px wide. How the two files are made: `crates/qoob3d-app/assets/README.md`.

## Layout

```text
┌──────────────────────────────────────────────────────────────────────┐
│ QOOB3D DESIGN │ 📂 Open (PROJECT)                         ⚙ Settings │
├────────────┬─────────────────────────────────────────────────────────┤
│ BROWSER    │ Status (parts · up to date · errors)         🏠 ViewCube │
│ ▾ Parts    │                3D-Viewport                               │
│   👁 ◼ A · up to date   (empty state without a project:             │
│   👁 ◼ B · error         "No project open" + "Open project folder…") │
│            │ [⛶ Fit | Perspective Orthographic | Grid Build volume | Printer ▾] │
└────────────┴─────────────────────────────────────────────────────────┘
```

- ViewCube: 118 pt, top right. The labels FRONT/BACK/… (or VORNE/HINTEN/… in German) lie
  sheared in the cube face. Edges and corners are each **one** selection across all
  involved faces and light up mint together on hover.

## Language

The base language is **English**, German is a language pack, selectable under ⚙ Settings
(ADR-0020). Texts are short and without exclamation marks, workspace captions in capitals
(DESIGN, PROJECT …). Units are always shown (`20 mm`). The decimal separator follows
the language (`15.70` / `15,70 cm³`).
