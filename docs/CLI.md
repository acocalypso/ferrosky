# The `ferrosky` command line

`ferrosky` manages an installation and runs every operation of the public API. It talks to the
daemon like any other client, so it works on the same computer, over the network and in scripts.

## First steps

The packages install the command as `ferrosky`. In a source checkout, replace `ferrosky` below with
`cargo run -p ferrosky --`. The commands need a running daemon. For a try without equipment, start
one in a first terminal and run the commands in a second one:

```sh
cargo run -p ferroskyd -- --sim --data-dir target/ferrosky-demo
cargo run -p ferrosky -- api list --url http://127.0.0.1:7420
```

On an installed computer without a screen, start with `sudo ferrosky setup`.

## Language

What people read is English or German, following the computer's language; `FERROSKY_LANG=en` or
`de` forces one. `--help`, JSON, `ferrosky mcp` and the plugin author commands are always English,
so scripts that read messages should set `FERROSKY_LANG=en`.

## Choosing the daemon

| Option | Meaning |
|---|---|
| `--instance NAME` | a local instance (default `default`); its registered port is used |
| `--url URL` | any daemon, for example `http://astropi:7420`; the variable `FERROSKY_URL` sets it for a whole shell |
| `--token TOKEN` | access token, better through the variable `FERROSKY_TOKEN`; not needed on the daemon's own computer unless `trustLoopback` is off |
| `--ca FILE` | extra CA certificates for HTTPS |

## Commands

| Command | Purpose |
|---|---|
| `ferrosky setup` | first steps on a computer without a screen: start the daemon, answer who may connect, set the access password, open the firewall, install the INDI server and drivers, set up a hotspot, attach USB drives for pictures, link the pictures in the home directory, sign in a phone. `--status` shows the state; `--web on\|off`, `--mcp on\|off`, `--password-stdin`, `--indi PACKAGES`, `--hotspot auto\|always\|off`, `--usb on\|off`, `--start` and `--firewall` answer without questions |
| `ferrosky api list [TEXT]` | operations of the running daemon, with the scope each one needs |
| `ferrosky api show OPERATION` | parameters and body fields; `*` marks required ones |
| `ferrosky api call OPERATION [NAME=VALUE]...` | run an operation |
| `ferrosky events [TOPIC]...` | live events, one JSON object per line |
| `ferrosky token create NAME --scope read\|control\|admin`, `list`, `revoke NAME` | access tokens of apps, scripts and signed-in devices |
| `ferrosky password` | set or replace the access password that phones and other computers sign in with. It is asked for twice and not shown; `--stdin` reads one line for scripts. Signed-in devices stay signed in |
| `ferrosky diagnostics` | download a diagnostics bundle |
| `ferrosky solvers status\|install\|remove` | plate solvers and their data |
| `ferrosky plugin ...` | installed plugins and the catalogue, see [Plugins](#plugins) |
| `ferrosky service install\|uninstall --instance NAME` | start the daemon with the computer; `--user` for the login session, see [services](SERVICES.md) |
| `ferrosky completions bash\|zsh\|fish\|powershell\|elvish` | completions for a shell; the Linux packages install them |
| `ferrosky sdk fetch` | download a verified vendor SDK |
| `ferrosky mcp [--toolsets LIST]` | serve MCP on standard input and output for a client that starts a command |
| `ferrosky mcp config --client generic\|claude\|claude-code\|vscode [--new-token SCOPE]` | print the configuration for an MCP client, and say where it belongs |

The operations come from the daemon's own API description, so the list always matches the daemon
it talks to. Names can be written as `start-capture` or `startCapture`.

## Calling operations

```sh
ferrosky api call connect-device kind=camera
ferrosky api call start-capture exposureS=5 filter=Ha targetName="M 31"
ferrosky api call get-image-preview id=IMAGE_ID width=1200 --out preview.jpg
ferrosky api call upload-file root=images path=flat.fits --data @flat.fits
ferrosky api call patch-settings id=PROFILE_ID --data '{"telescope":{"focalLengthMm":530}}'
```

- `NAME=VALUE` fills path, query and header parameters by name. Every other name is a field of the
  JSON body; `settle.pixels=1.5` sets a nested field.
- `--data` gives the whole body: JSON text, `@file`, or `-` for standard input. Fields given as
  `NAME=VALUE` replace those of a JSON body.
- Operations that start a job follow it to its end and show its progress. Ctrl+C cancels the job.
  `--no-wait` returns at once, `--timeout SECONDS` stops following but leaves the job running.
- Images and archives go to the file given with `--out`, or to a pipe.
- An answer with an `ETag` prints it on the error stream; pass it back as `If-Match='"..."'` to
  replace only the version you have read.

Answers go to standard output as JSON, messages and progress to the error stream. The exit code is
0 only when the operation, including its job, succeeded.

## Plugins

```sh
ferrosky plugin list
ferrosky plugin info lucky-capture
ferrosky plugin catalog
ferrosky plugin install --id lucky-capture --version 1.0.0
ferrosky plugin install --archive my-plugin-1.0.0.tar.gz --public-key RWQ... --accept-permissions
ferrosky plugin update lucky-capture
ferrosky plugin logs lucky-capture --tail 50
```

`rollback`, `remove`, `enable`, `disable`, `start` and `stop` take the plugin id.

- Without `--accept-permissions`, the daemon asks for the plugin's permissions with a prompt that
  another client must answer. The command waits for that answer; Ctrl+C cancels the job.
- `--archive` uploads a signed package. Its signature is read from `<archive>.minisig` unless
  `--signature FILE` names another file. `--public-key` is needed when the plugin is not in the
  catalogue. It takes the line itself or the file from `ferrosky plugin keygen`.
- `install` enables and starts the plugin unless you pass `--no-enable`.
- `new`, `pack`, `keygen`, `sign`, `verify` and `catalog-entry` are for authors and need no daemon.
  See [Writing plugins](PLUGINS.md).
- Install, update, rollback, remove, enable and disable need an admin token; start and stop need
  control.

## Updates

```sh
ferrosky update --check      # is there a new version, and what is new
sudo ferrosky update         # show the changes, ask, install (Linux)
sudo ferrosky update --yes   # without the question
```

The command looks after the Ferrosky on the computer it runs on and needs no daemon. On Windows and macOS
it starts the installer. See [Updates](UPDATES.md).

## MCP over standard input and output

`ferrosky mcp` is the same MCP server as the daemon's `/mcp` endpoint, for clients that start a
command (Claude Desktop, VS Code, Claude Code with `claude mcp add`). It connects to a running
daemon like any other client (`--instance`, `--url`, `--token`, `--ca`) and forwards every tool,
resource, notification and progress message. Standard output carries only the protocol; one
line on standard error names the daemon and the scope.

```sh
ferrosky mcp --url http://astropi:7420                 # the client starts this
ferrosky mcp --toolsets core,sequencer                 # also one tool per sequencer item type
ferrosky mcp config --client claude                    # JSON to paste into Claude Desktop
ferrosky mcp config --client claude-code --url http://astropi:7420 --new-token control
                                                       # finished command, with a new token
```

- `--toolsets` takes `core` (always on), `operations` and `sequencer`. Without it the setting of the
  daemon counts.
- The settings under **AI access (MCP)** count here too. While the access is switched off the command
  refuses to start, and a connected program gets a refusal within a few seconds.
- The token is read from `FERROSKY_TOKEN`. `mcp config` never prints a token it was given. With
  `--new-token read|control|admin` it creates one for the client and puts it in (needs an admin). For a
  daemon on this computer it leaves the token out; for another one it prints a placeholder.
- Without a token the scope is capped to what the settings allow programs on this computer (default
  `read`); `stop_all` needs a token.
- A client that cannot ask its user is told to repeat a confirmed call with `confirm: true`
  (see API section 20.4).
