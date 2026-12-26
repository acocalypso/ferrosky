# API examples

Each example connects the simulated camera and mount, takes a picture and saves its preview and
its FITS file. Start the daemon from the root of the repository:

```sh
cargo run -p ferroskyd -- --sim --data-dir target/ferrosky-demo
```

Run the examples one at a time against the daemon. The default URL is
`http://127.0.0.1:7420`. Set `FERROSKY_URL` to override it and
`FERROSKY_TOKEN` to supply a control or admin token when required.

```sh
bash examples/curl/m1-walkthrough.sh target/m1-curl
cargo run -p ferrosky-rust-example -- target/m1-rust
cd examples/ts-client
npm ci
npm run generate -- http://127.0.0.1:7420/api/v1/openapi.json
npm run typecheck
npm start -- ../../target/m1-ts
```

The shell example uses `curl`, `jq` and `websocat`. TypeScript uses Node.js 22 or
newer. Each example prints device state events and saves a JPEG preview and a FITS file.
Open `http://127.0.0.1:7420/api/v1/docs` for the interactive reference.
`cargo xtask docs` writes the HTML, OpenAPI and AsyncAPI files to `target/api-docs/`.

[plugin-hello](plugin-hello/) is an example of a plugin, see [Writing plugins](../docs/PLUGINS.md).
