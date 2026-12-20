# Agent OS Design System

This document is the source of truth for the Agent OS interface. New screens and
components must follow it unless a clear product need says otherwise.

## Design philosophy

- **Simple by default, powerful when needed, nothing removed.** Common actions
  are visible. Technical controls live in expandable sections or the raw
  `Details` blocks that already exist on each record.
- **Calm, dense, legible.** The interface is a developer tool. It uses dark
  neutral surfaces, one restrained teal signal color, and whitespace to group
  related controls. Information density is compact but readable.
- **Every element earns its place.** No decorative gradients, no glow, no
  glass panels, no nested cards, no oversized headings. Status is shown with a
  labeled badge so color is never the only signal.
- **The running product is the truth.** All views read live data from the local
  control plane. There are no mock rows and no placeholder data.

## Color palette

Defined as CSS custom properties in `apps/web/public/styles.css` under `:root`.

| Token | Value | Use |
| --- | --- | --- |
| `--bg` | `#0a0e14` | Page background |
| `--bg-elevated` | `#0d1219` | Inputs, inset blocks, code |
| `--surface` | `#11161e` | Panels, cards, rows |
| `--surface-2` | `#161d27` | Secondary buttons, hover fills |
| `--surface-3` | `#1c2532` | Elevated hover fills |
| `--line` | `rgba(255,255,255,.075)` | Default borders and separators |
| `--line-strong` | `rgba(255,255,255,.14)` | Control borders |
| `--text` | `#e8edf3` | Primary text |
| `--text-soft` | `#b9c4d1` | Secondary text |
| `--muted` | `#8a97a8` | Metadata and supporting copy |
| `--faint` | `#7f8c9e` | Labels, hints, disabled metadata (passes AA on panels) |
| `--accent` | `#5fd6b8` | Primary actions, active nav, links |
| `--accent-soft` | `rgba(95,214,184,.1)` | Active backgrounds, notices |
| `--accent-line` | `rgba(95,214,184,.3)` | Active borders |
| `--amber` | `#e8b36b` | Warnings, paused, risky flags |
| `--ok` | `#58d19a` | Success and active states |
| `--bad` | `#ef7d7d` | Errors and destructive actions |
| `--info` | `#79b8ff` | Running, queued, unread states |

Use status colors only through the `.badge.is-ok`, `.is-warn`, `.is-bad`,
`.is-info`, `.is-muted` modifiers. Do not introduce new accent colors.

## Typography

- Sans stack: system UI sans (`--font-sans`). Mono stack: system monospace
  (`--font-mono`) for IDs, timestamps, JSON, values, and eyebrows.
- Base body size: `14px`, line-height `1.5`.
- Page title: `clamp(1.35rem, 2.2vw, 1.7rem)`, weight 650, tracking `-0.024em`.
- Page lede: `0.84rem`, muted, max width `68ch`.
- Panel title: `0.92rem`, weight 620.
- Field labels: `0.78rem`, muted. Hints: `0.78rem`, faint.
- Row title: `0.84rem`, weight 600. Row metadata: `0.78rem`, muted.
- Eyebrow: mono, `0.7rem`, uppercase, tracking `0.1em`, accent color.
- Numbers (counts, metrics, sliders): `font-variant-numeric: tabular-nums`.
- Minimum sizes: `11px` (`0.7rem`) for functional labels and badges, `12px`
  (`0.76rem`) for supporting body text, code, and metadata. Base body is 14px.
- Do not use type larger than `1.85rem`; Home is the only screen with a
  display heading and that is its ceiling.

## Spacing scale

Use multiples of 4px: `4, 8, 12, 16, 20, 24, 32`.

- Page section gap: `18px`.
- Panel padding: `16px 18px` (compact to `13px 14px` under 640px).
- Panel internal gap: `12px`.
- Form grid gap: `12px`; action row gap: `7px`.
- List row padding: `10px 0`, separated by a 1px `--line` border. Rows are not
  cards.
- Content padding: `22px clamp(16px, 2.8vw, 36px) 32px`.
- Max content width: `1240px`.

## Radius, borders, elevation

- Panels and cards: `12px` (`--radius-lg`).
- Buttons, inputs, empty states: `9px` or `7px` (`--radius-md`, `--radius-sm`).
- Badges and status dots: fully rounded or `5px` for small chips.
- Borders are 1px and subtle. Elevation is used only for floating layers
  (sidebar drawer, modal, auth card) through `--shadow-pop`.
- Do not nest a bordered card inside another bordered card. Use separators,
  spacing, or plain inset areas instead.

## Component conventions

- **Buttons:** `.primary-button` for the single main action in a view;
  `.ghost-button` / `.refresh-button` for secondary actions; `.danger-button`
  combined with either for destructive actions. Height `34px`, small actions
  inside rows `26–30px`. Never make every button primary.
- **Fields:** always wrap an input in `<label class="field">` with a visible
  `<span>`. Use `.form-grid` for grouped fields. Inputs are `34px` high.
- **Panels:** `.panel` with `.panel-head` and `.panel-title`. One panel equals
  one job. Keep headers action-light.
- **Lists:** `.list` and `.list-row`. Row content is a title plus a
  `.form-actions` metadata line containing badges. Actions sit in a
  `.form-actions` block; direct buttons align to the start.
- **Badges:** status is always a text label, never a bare color dot. Use
  `status_badge()` in `views.rs` for task/agent/job states.
- **Empty states:** use `empty_state(title, detail)` inside panels. Tell the
  user what will appear and where to start.
- **Errors and notices:** `.form-error` and `.form-notice` with `role`.
- **Expandable details:** `<details>` for raw JSON, chat history, customize,
  settings groups, and other advanced content. Summaries show the section
  label and open with a chevron.
- **Network:** nodes are icons only, positioned by CSSOM, with names shown on
  hover/main node. Lines are dashed teal arrows. The legend explains main
  agent, specialist, and active delegation. Line settings live in the side
  panel.
- **Chat:** owner bubble right-aligned; agent reply left with avatar; a sticky
  composer; previous chats collapsed into a `<details>` block by default.

## Navigation conventions

- Grouped sidebar: Overview, Workspace, Intelligence, Operations, System.
- Every group has a header button that collapses its list. Every item has a
  line icon and a short label. The active item uses the accent-soft fill and
  accent icon; `aria-current="page"` is set.
- The top bar holds the mobile menu button, a breadcrumb (group / page), global
  search, install (when available), and sign out. It does not repeat the page
  title.
- Each page owns its own title, eyebrow, and lede in `.page-head`.
- Under `980px`, the sidebar becomes an off-canvas drawer with a scrim. The
  menu button opens it; selecting a page closes it.

## Interaction conventions

- Transitions are `150ms ease` and limited to background, border, color, and
  small transforms.
- Hover gives feedback; `:focus-visible` always shows a 2px accent outline.
- Destructive actions confirm through `window.confirm` (existing behavior) and
  are tucked into `.danger-button` styles or collapsed details where possible.
- Forms validate locally when it prevents an obviously bad request, and show
  server errors in `.form-error`.
- Long-running views poll without growing memory; timers are cleared with
  `on_cleanup`.
- All motion respects `prefers-reduced-motion: reduce`.

## Responsive behavior

- Desktop (`> 1100px`): 236px sidebar, 6-column metric grid, network map beside
  its settings panel, two-column panels.
- Tablet (`<= 1100px`): 4-column metrics; narrower map settings.
- `<= 980px`: off-canvas navigation, single-column two-col layouts, 2-column
  agent grid.
- `<= 760px`: network settings move below the map; 3-column metrics.
- `<= 640px`: 2-column metrics and agent grid, compact top bar (brand/group
  hidden in breadcrumb, search expands, Search button hidden but Enter still
  runs search), stacked customize layout, smaller paddings.
- `<= 420px`: agent grid becomes one column.
- Tables and lists must never cause horizontal page scroll; wrap long IDs and
  paths with `overflow-wrap: anywhere`.

## Accessibility requirements

- Keyboard access for all controls, including native `<details>` and `<summary>`.
- Every input has an associated label; icon-only controls have `aria-label`.
- Focus ring must remain visible on dark surfaces (`:focus-visible` accent).
- Status uses text plus color. Color contrast follows the palette above; do not
  place faint text on accent fills.
- Dialogs/modals are labeled (`role="dialog"`, `aria-label`) and close with a
  visible button. The sidebar drawer exposes `aria-expanded` and
  `aria-controls`.
- Respect reduced motion and keep animation restrained.

## Rules for future screens and components

1. Reuse tokens and existing classes first; add a new class only when the new
   need is real and document it here.
2. Start with `.page` and `.page-head`, then `.panel` sections. Keep one
   primary action per screen.
3. Use `.list` rows for records and `.status-grid` metrics for counts; do not
   turn single values into decorative cards.
4. Show advanced or raw data in `<details>` (`raw_details()` for JSON) instead
   of dumping it inline.
5. Never use inline `style="..."` attributes in markup; CSP blocks them. Use
   classes or CSSOM bindings such as `style:left` only where dynamic geometry
   is required.
6. Any new interactive element needs hover, focus-visible, disabled, and
   accessible-name states.
7. Test at 1440px, 1024px, 760px, and 390px, and check the console for errors.
8. Keep all existing features reachable. Reorganize or collapse; do not
   remove.
