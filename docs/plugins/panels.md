# Panels

A plugin has no window of its own. It describes what to show, and the desktop app and the web interface
draw it in their style, in light, dark and red night mode, on a monitor or a phone. That is why a panel
is a list of items and not HTML.

```toml
[[extensions.panels]]
id = "main"
title = "Star counter"
placement = "toolsPage"
items = [
  { type = "value", label = "Stars", source = { route = "/stars", pointer = "/count" } },
  { type = "button", label = "Count again", route = "/count" },
]
```

The program must register the panel with `.panel("main")`. A plugin has up to 8 panels with up to 50
items each.

| `placement` | Where |
| --- | --- |
| `toolsPage` | a page of its own. The navigation has an entry with the name of the plugin while it runs |
| `rigTab` | beside the devices |
| `imagingSide` | beside the picture, for things that are used while imaging. Keep it short |

## Where values come from

An item reads either a route of the plugin or one of its events:

```toml
source = { route = "/stars", pointer = "/count", everyS = 5 }
source = { event = "speed", pointer = "/fps" }
```

- `route` is asked again every `everyS` seconds (1 to 3600, 5 without it) while the panel is visible.
- `event` is the name in `host.event("speed", ...)`. It arrives at once and costs nothing while nothing happens. A
  panel that has just been opened knows only events that come from then on, so give a value that rarely
  changes a route.
- `pointer` is a [JSON pointer](https://www.rfc-editor.org/rfc/rfc6901) into the answer: `/count` for
  `{"count": 12}`, `/items/0/name` for the first name of a list. Empty means the whole answer.

## Items

| `type` | Fields | Shows |
| --- | --- | --- |
| `text` | `text` (up to 2000 bytes) | a paragraph |
| `value` | `label`, `source`, `unit?`, `decimals?` (0 to 6) | a reading |
| `chart` | `title`, `series` (1 to 8 of `{label, source}`), `unit?`, `points?` (2 to 2000, 120 without it) | lines. A number is added to the line; a list of numbers or of `[x, y]` pairs replaces it |
| `table` | `source` (a list), `columns` (1 to 8 of `{title, pointer}`), `title?` | one row for each entry |
| `image` | `label`, `route`, `everyS?` | a JPEG or PNG of a route, read once without `everyS`. `label` is read aloud by screen readers, so say what the picture shows |
| `button` | `label`, `route`, `method?`, `body?`, `confirm?` | a button. `confirm` is a question the user has to answer first |
| `form` | `schema`, `route`, `submit`, `method?`, `title?` | the fields of an object [schema](manifest.md#schemas), sent as one JSON object. `submit` is the text of the button |

**Chart data** is made of numbers only: one number (`21.5`), a list of numbers (`[21.5, 21.7]`) or a list of
`[x, y]` pairs (`[[0, 21.5], [10, 21.7]]`). Objects such as `{"x": 0, "y": 21.5}` are not drawn.

**Empty fields of a form.** A field with a `default` in the schema is sent with it. An optional field without a
value is left out, and so is one that the user empties in the web interface. The desktop app sends `""` for a text
field that the user switched on and left empty, or emptied. So treat a missing member and `""` the same, and use
your own default for both.

`method` is `POST` (without it), `PUT` or `DELETE`. Labels and titles have 1 to 80 characters. A route
begins with `/` and reaches only the plugin's own routes.

## Answers to buttons and forms

Answer quickly and do the work afterwards: a route has 30 seconds, and the user waits.

```rust,no_run
use ferrosky_plugin::{Plugin, Response};

fn plugin() -> Plugin {
    Plugin::new(env!("CARGO_PKG_VERSION")).route("/measure", |request| async move {
        if request.method != "POST" {
            return Response::problem(405, "Use POST.");
        }
        let host = request.host.clone();
        tokio::spawn(async move {
            // The long work. Its results are events, which the panel shows.
            host.event("result", &serde_json::json!({ "value": 42 }));
        });
        Response::empty()
    })
}
```

`Response::problem(409, "The measurement is already running.")` shows the text to the user. Write what is
wrong and what to do, in one or two sentences.

## Hints for good panels

- The most important value first, buttons next to what they change.
- Name the button after what it does: "Start recording", not "OK".
- Ask with `confirm` before something that moves equipment unexpectedly or cannot be undone.
- People read it at night on a small screen. Leave out what they do not need.
- Texts appear as you write them; there is no translation of plugin texts yet. English reaches most users.
