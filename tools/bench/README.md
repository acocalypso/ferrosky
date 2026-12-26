# Benchmarks

- Run a Criterion group with `cargo bench -p ferrosky-image --bench image`,
  `cargo bench -p ferrosky-imageio --bench fits` or `cargo bench -p ferrosky-api --bench api`.
  Append `-- --quick` for a short run.
- `cargo xtask bench-record [--quick]` runs all three, appends the medians to `target/bench-history.jsonl`
  and fails if any bench is more than 10 % slower than the previous record from the same machine.
- The API benchmarks use real loopback connections. The HTTP case reads a connected simulator
  camera. The WebSocket case measures one event from publication until all 100 subscribed clients
  have received it.
- Set `FERROSKY_BENCH_DIR` to a RAM disk to keep FITS IO off the physical drive.
