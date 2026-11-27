# pi-rs

Early work-in-progress pure-Rust workspace port of [Pi](https://pi.dev) ([`earendil-works/pi`](https://github.com/earendil-works/pi)).

> **Status: Early Preview / WIP**  
> Core foundational crates are implemented and covered by unit tests, while higher-level agent wiring, interactive TUI loop, and live HTTPS/TLS transport are still under active development.

## Upstream Reference

- **Upstream repository:** [`https://github.com/earendil-works/pi`](https://github.com/earendil-works/pi)
- **Upstream version:** `1.4.0`
- **Pinned commit:** [`d5b3de2`](https://github.com/earendil-works/pi/commit/d5b3de22d0e24a3e9c38a9410d3329b099717283) (`d5b3de22d0e24a3e9c38a9410d3329b099717283`, 2026-10-25)

## Workspace Crates

| Crate | Upstream Package (`1.4.0`) | Status | Description |
|---|---|---|---|
| `js-semantics` | *(shared internal)* | Ready | Shared JavaScript/ECMA-262 runtime semantics helpers |
| `pi-telemetry` | `@earendil-works/pi-telemetry` | Ready | Telemetry spans, metrics, and conformance utilities |
| `pi-mcp` | `@earendil-works/pi-mcp` | Ready | Model Context Protocol (MCP) client and configuration |
| `pi-codemode` | `@earendil-works/pi-codemode` | Ready | Code-mode tool declarations and host boundary interfaces |
| `pi-agent-core` | `@earendil-works/pi-agent-core` | Ready | Core agent loop, steering, and proxy stream traits |
| `pi-env` | `@earendil-works/pi-env` | Ready | Execution environment abstractions and daemon framing |
| `pi-chord` | `@earendil-works/chord` | Ready | Replicated state, delta sync, and cluster reload primitives |
| `pi-tui` | `@earendil-works/pi-tui` | Ready | Terminal UI renderer, layout, input, and markdown components |
| `pi-ai` | `@earendil-works/pi-ai` | Partial | Provider wire adapters, model catalog, and streaming utilities (additional providers & OAuth WIP) |
| `pi-durable` | `@earendil-works/pi-durable` | Partial | Durable in-memory/JSONL storage abstractions, task scheduling, and tool runtime |
| `pi-coding-agent` | `@earendil-works/pi-coding-agent` | Partial | Core coding agent, tools, session management, and TUI components (full interactive loop WIP) |
| `pi-cli` | *(binary entry point)* | Early Preview | `pi` CLI binary (`--help`, `--version`, local JSONL storage, offline mock LLM stream, initial UI frame) |

*Note: `@earendil-works/pi-evals` (upstream evaluation harness) is not included in this workspace.*

All crates in the workspace enforce `#![forbid(unsafe_code)]`.

## Building & Testing

Requires Rust `1.85+`.

```bash
# Type-check the full workspace
cargo check --workspace

# Run unit tests across all crates
cargo test --workspace

# Run the CLI preview
cargo run -p pi-cli -- --help
cargo run -p pi-cli -- selftest
```

## Current Limitations (`pi-cli`)

- **Offline / Mock Transport Only:** Live HTTPS/TLS provider calls are not wired yet.
- **Non-Raw Terminal Mode:** Interactive raw-mode terminal input and the full interactive event loop are not implemented yet.
- **Unconnected Subcommands:** Package/auth management subcommands currently report that they are unavailable in this preview build.

## License

MIT — see [LICENSE](./LICENSE). Derived from `@earendil-works/pi`.
