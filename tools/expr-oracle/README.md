# NINA expression reference

The checked-in [expression corpus](../../crates/expr/tests/fixtures/ncalc-v7.json) records 372 cases against NCalc 7.0.0 and the N.I.N.A. expression adapter. It covers the 54 built-in sequencer functions, operand types, qualified names, lazy evaluation, calendar calculations, and syntax and evaluation errors. The Rust test checks result types and values or the stage at which an error occurs.

Run the parity suite with no .NET or reference checkout installed.

```sh
cargo test --offline -p ferrosky-expr
```

## Re-record the reference

Use the local MPL-2.0 N.I.N.A. checkout at commit `2c3624aad9d5dc55b95f347b63eb38b009d4e2f5` under `reference/nina`, the .NET 8 targeting pack and runtime, Python 3.10 or later, and the assemblies from the local NuGet cache listed in [the project file](ExprOracle.csproj). The checkout can be set with `-p:NinaCheckout=...` and the cache with `-p:OracleCache=...`.

```sh
dotnet build tools/expr-oracle/ExprOracle.csproj --artifacts-path target/agents/expr-oracle
python tools/expr-oracle/record.py target/agents/expr-oracle/bin/ExprOracle/debug/ExprOracle.dll
```

The recorder reuses expressions and inputs from the committed fixture. Pass a second file containing a JSON array with `id`, `expression` and optional `symbols` to replace the input corpus. Record in the time zone shown in the fixture, which is Central European Time with Berlin's daylight-saving rules. The recorded values use invariant culture.

The harness links the original N.I.N.A. adapter and five function providers from the reference checkout. It supplies symbol lookup, localization and the specific utility methods those providers call. It runs the cached .NET 8 NCalc assemblies with System.Collections.Immutable 10.0.1. MSBuild may warn about the cached logging package's DiagnosticSource assembly reference. The recorded metadata identifies the NCalc, Immutable and time zone used by the process.

The corpus establishes parity for its recorded expressions. The Rust evaluator bounds input length, evaluation depth and intermediate output. String ordering implements canonical equivalence and invariant casing for common text. Specialized .NET collation weights, all culture-sensitive calendar formats and behavior from third-party N.I.N.A. function providers fall outside this corpus.
