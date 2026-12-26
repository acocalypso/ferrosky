# `plugin.toml`

The manifest describes the plugin. Ferrosky reads it at installation, checks every field and refuses
the package with the name of the field that is wrong. [`examples/plugin-hello/plugin.toml`](../../examples/plugin-hello/plugin.toml)
is a complete one.

## General

| Field | Required | Rule |
| --- | --- | --- |
| `id` | yes | 3 to 40 characters `a-z`, `0-9` and `-`, no `-` at the start or end. It never changes. `catalog`, `install` and names that begin with `ferrosky-` are reserved |
| `name` | yes | 1 to 80 characters, for people |
| `version` | yes | [semantic version](https://semver.org), the same as in the program |
| `license` | yes | [SPDX expression](https://spdx.org/licenses/), for example `MPL-2.0` or `MIT OR Apache-2.0` |
| `authors` | yes | at least one |
| `repository` | yes | an `https` address |
| `ferrosky` | yes | the versions of Ferrosky it works with, for example `">=0.2.5"` or `">=0.3, <2"` |
| `protocol` | yes | `1` |
| `scope` | yes | `read` or `control`. `admin` is for official plugins |

`read` may look at everything the permissions allow. `control` may also move equipment, take
pictures and start jobs. Neither may change the settings of Ferrosky or of a profile.

## `[entry]`

The program for each system, by Rust target. The path is relative to the package, with `/`.

```toml
[entry]
x86_64-pc-windows-msvc = "my-plugin.exe"
x86_64-unknown-linux-gnu = "my-plugin"
aarch64-unknown-linux-gnu = "my-plugin"
```

`aarch64-unknown-linux-gnu` is the Raspberry Pi. Name only systems you build for: Ferrosky offers the plugin
on no other.

## `[permissions]`

The user sees this list before the installation and can refuse. Ask for what you need and no more.

| Field | Meaning |
| --- | --- |
| `devices` | kinds of devices the plugin may use, reading included: `camera`, `mount`, `focuser`, `filterWheel`, `rotator`, `guider`, `dome`, `switch`, `weather`, `flatPanel`, `safety` |
| `frameStream` | `true` to run a camera at full speed, see [frames](frames.md) |
| `network` | `true` when the plugin talks to the internet. This informs the user; it is not enforced |
| `routes` | the scope that callers need for the plugin's **own** routes |

```toml
[permissions]
devices = ["camera", "focuser"]
frameStream = true
network = false
routes = [
  { path = "/state", scope = "read" },
  { path = "/start", scope = "control" },
]
```

The longest matching entry of `routes` decides. Without one, `GET` needs `read` and every other method
`control`. No scope may be higher than that of the plugin.

Some calls need more than one device: autofocus needs `camera` and `focuser`, centring and everything
that changes the sequencer need `camera` and `mount`. [API.md section 22](../API.md#22-plugins) has
the complete list.

## Steps and triggers

`[[extensions.instructions]]` and `[[extensions.triggers]]` have the same fields:

| Field | Meaning |
| --- | --- |
| `kind` | 1 to 64 characters `a-z`, `0-9`, `.`, `_`, `-`. Steps and triggers share one set of names. Saved sequences contain it, so never rename it |
| `name` | what the user sees in the sequence editor |
| `description` | one line |
| `settings` | an object [schema](#schemas); left out when there is nothing to set |

## `[extensions.settings]`

One section in the settings of the user, stored in the profile. `title` is optional, `schema` is an
object [schema](#schemas).

Mark passwords and keys as secret. Ferrosky then never shows, exports or logs them:

```toml
[extensions.settings.schema.properties.apiKey]
type = "string"
title = "Key of the weather service"
x-ferrosky-secret = true
```

Secrets are allowed here only, not in steps, because sequences are shared. They cannot have a default or
fixed values.

## `[[extensions.panels]]`

See [panels](panels.md).

## Schemas

Settings and forms are described with a part of [JSON Schema](https://json-schema.org). Ferrosky draws
the fields, checks the values and fills in the defaults, so the program gets complete and valid values.

| Keyword | For |
| --- | --- |
| `type` | `string`, `number`, `integer`, `boolean`, `object`, `array`, `null`, or a list of them |
| `title`, `description` | label and help text |
| `default` | must fit the schema |
| `enum`, `const` | fixed values |
| `minimum`, `maximum`, `exclusiveMinimum`, `exclusiveMaximum` | numbers |
| `minLength`, `maxLength` | strings |
| `items`, `minItems`, `maxItems` | lists |
| `properties`, `required`, `additionalProperties` | objects; `additionalProperties` only as `true` or `false` |
| `x-ferrosky-order` | objects: the names of the fields from top to bottom; without it they are sorted by name |
| `oneOf`, `anyOf` | alternatives |
| `format`, `examples`, `$comment`, `$schema`, `x-...` | notes, without a check |

Every other keyword, also `$ref` and `pattern`, refuses the package, so that no rule is ignored
silently. Schemas may be nested 12 levels deep.

A choice looks like this:

```toml
[extensions.instructions.settings.properties.format]
type = "string"
title = "Format"
enum = ["ser", "avi"]
default = "ser"
```

A number at the top level of a step's settings also takes a formula of the user (`{"expr": "..."}`).
Ferrosky calculates it before the step runs; the program always gets a number.

**Changing a schema later:** saved sequences and profiles hold old values. Give new fields a default, and
do not make limits tighter or rename fields.
