# Making a theme

A theme is one JSON file. It says which panels are on screen, where they stand, which pieces are in
them, and their colours and sizes. No code: RustRadar draws the pieces on every system.

1. In **Settings**, pick the theme nearest to what you want and choose **Save a copy…**.
2. Change the file in any text editor.
3. Choose **Add theme…** and pick the file. It is put on at once. Add it again after each change:
   the same `id` takes the old one's place. **Remove this theme** takes it away.

A file that has something wrong is refused, and RustRadar says what; your theme stays as it was.
Phones choose among the built-in themes only. Those are in [`themes/`](../themes): a new file there,
named in `BUILT_IN` in `crates/core/src/theme.rs`, is built in.

## The file

```json
{
  "schema": 1,
  "id": "my-theme",
  "name": "My theme",
  "look": { "accent": "#e0662f", "panel": "#1d2430e6", "radius": 12 },
  "wide": {
    "map": { "left": 320 },
    "panels": [
      { "id": "credits", "at": { "right": 16, "bottom": 12 }, "bare": true, "pieces": ["credits"] },
      { "id": "map", "at": { "right": 14, "top": 14 }, "pieces": ["mapButtons:tall"] },
      { "id": "list", "at": { "left": 14, "top": 48, "bottom": 14, "width": 300 }, "padding": [12, 12],
        "selected": { "hide": true, "browsing": { "hide": false } },
        "pieces": [[{ "piece": "search", "grow": true }, "filters"], "modes", "heading", { "piece": "list", "grow": true }] },
      { "id": "card", "at": { "left": 14, "top": 48, "bottom": 14, "width": 300 }, "padding": [14, 14],
        "none": { "hide": true }, "browsing": { "hide": true },
        "pieces": [[{ "piece": "title", "grow": true }, "close"], "route", "numbers:tiles", "actions", "sections"] }
    ]
  },
  "phone": {
    "map": { "bottom": 380 },
    "panels": [
      { "id": "credits", "at": { "left": 18, "top": 56 }, "bare": true, "pieces": ["credits"] },
      { "id": "map", "at": { "right": 14, "top": 52 }, "pieces": ["mapButtons:tall"] },
      { "id": "list", "at": { "left": 8, "right": 8, "bottom": 8, "height": 400 }, "peek": 92, "padding": [22, 14],
        "selected": { "hide": true, "browsing": { "hide": false } },
        "pieces": [[{ "piece": "search", "grow": true }, "filters"], "modes", { "piece": "list", "grow": true }] },
      { "id": "card", "at": { "left": 8, "right": 8, "bottom": 8, "height": 400 }, "peek": 170, "padding": [22, 18],
        "none": { "hide": true }, "browsing": { "hide": true },
        "pieces": [[{ "piece": "title", "grow": true }, "close"], "route", "numbers:tiles", "actions", "sections"] }
    ]
  }
}
```

`id` holds small letters, digits and dashes. `wide` is for computers and tablets, `phone` for windows
under 744 px wide or 500 px high (on a phone on its side it stands in a column at the left). All
sizes are in px, colours are `#rrggbb` or `#rrggbbaa`.

## Changes for a moment

Any `{ }` may hold changes under these keys. A later one in this list wins, and one may stand in
another:

| Key | While |
|---|---|
| `windows` | on Windows |
| `none` / `selected` | nothing / something is picked on the map |
| `details` | all details of it are open |
| `folded` | the panel was put away with `fold` |
| `mapOnly` | the map alone was asked for |
| `browsing` | the search is in use |

`"hide": true` leaves a panel or piece out; `null` takes a value away. `minWidth` and `minHeight`
leave it out of smaller windows. `look` may also hold `phone`.

## `look`

| | |
|---|---|
| `accent`, `onAccent` | what is chosen and the main button, and the words on it |
| `panel`, `border`, `fill`, `chip` | panels, their edge, the fields and buttons in them, chips |
| `text`, `muted`, `good`, `warn`, `bad` | words |
| `page`, `space` | around a map with a `window`; around the globe |
| `radius`, `control`, `tile` | corners of panels, of buttons and fields, of tiles and photos |
| `textSize`, `small`, `button`, `field` | text sizes; heights of buttons and fields |
| `blur` | the map is blurred behind panels (Mac and iPhone; elsewhere panels are solid) |
| `filled` | the chosen row is filled with `accent`; `false` marks it with a bar |

## `wide` and `phone`

- `map`: how much the panels cover at the `left`, `right`, `top` and `bottom`. The globe is centred
  in the rest.
- `window`: the map shows only in this place (written like `at`), with `page` around it.
- `lights`: where the Mac's three window buttons stand, `[from the left, from the top]`.
- `bar`: a panel in the title bar, on Windows. The others are placed under it.
- `panels`: from the back to the front.

## A panel

| | |
|---|---|
| `id` | its name, once per layout |
| `at` | `left`, `right`, `top`, `bottom`: how far from the edges; `width`, `height`; `"centre": true`. Without a height it is as tall as its pieces |
| `at.beside` | `"right"` or `"above"`: held to what is picked on the map |
| `pieces` | from top to bottom; a list in the list is a row |
| `padding`, `gap` | `[top and bottom, left and right]`; the room between pieces |
| `radius`, `fill` | its own corners and colour |
| `bare` | no background |
| `edge` | `"left"`, `"right"`, `"top"` or `"bottom"`: part of the window, with a line on that side |
| `peek` | a sheet that can be pulled down to this height |

## The pieces

Write `"modes"`, with a style `"modes:tabs"`, or `{ "piece": "modes", "style": "tabs", … }`. Every
piece takes `width`, `height`, `size` (its largest text), `gap`, `most` (how many), `grow` (takes the
room that is left), `bare` and `bleed` (to the panel's edges). One with nothing to show leaves no gap.

| Piece | Shows | Styles |
|---|---|---|
| `row`, `column` | its `items` | |
| `space`, `line` | room, a line | |
| `search` | the search field | `everything` (says it finds all), `tabs` (a button) |
| `modes` | flights, trains, ships | `links`, `tabs` |
| `filters`, `quickFilters` | the filters' button; the main ones in sight | |
| `heading`, `list` | the list and its title | list: `chips`, `table`; heading: `text` |
| `settings`, `fold` | a line to the settings; puts a panel away | |
| `title`, `close`, `back` | what is picked; closing it | title and back: `text` |
| `photo`, `hero` | its photo; the photo with the title on it | |
| `route`, `timeline` | from, to and how far; the same as steps | |
| `numbers` | altitude, speed, heading, climb | `tiles`, `text`, `dials`, `rows` |
| `chart`, `earlier` | altitude over time; the flights before | |
| `follow`, `details`, `actions` | buttons: follow, all details, all of them | follow: `text` |
| `sections` | everything else there is to know | |
| `mapButtons` | map style and settings, tilt, north, zoom | `tall` |
| `openMap` | the map alone | |
| `credits` | whose data it is | |

## What must be there

So that nothing is lost, in `wide` and in `phone`: `credits` always (the map's licences ask for
them); `search`, `modes`, `filters` and `mapButtons` with nothing picked; `list` while searching;
`title`, `close` or `back` with something picked; `sections` with the details open.

A file is at most 64 KB and is only data: it cannot hold links or code.
