# AGENTS.md

How to build, test and run Leash. Judges and coding agents can follow this file top to bottom.

## Requirements
- Rust stable with `rustup target add wasm32v1-none`
- Stellar CLI 30.0.1 (`cargo install --locked stellar-cli --version 30.0.1`)
- Node.js 22.12 or later

## Commands
| Goal | Command |
| --- | --- |
| Install JS deps | `npm install` |
| Unit tests (21) | `cargo test` |
| Build the contract | `stellar contract build` |
| Full demo on testnet | `npm run demo` |
| Dashboard | `npm run web` then open http://localhost:5173/web/ |
| Owner actions | `node scripts/owner.mjs <status|pending|approve N|reject N|pause|resume>` |
| MCP server | `LEASH_CONTRACT_ID=C... LEASH_AGENT_SECRET=S... npm run mcp` |

## Environment variables (none are required for the demo)
- `LEASH_CONTRACT_ID`: reuse an existing vault instead of deploying one.
- `LEASH_RPC_URL`: Soroban RPC, default `https://soroban-testnet.stellar.org`.
- `LEASH_WASM`: path to a built Wasm, default `target/wasm32v1-none/release/leash.wasm`.
- `LEASH_OWNER_SECRET`, `LEASH_AGENT_SECRET`: keys for the owner CLI and the MCP server. The demo writes throwaway testnet keys to `.leash/keys.json` (git-ignored).

## Layout
- `contracts/leash/src/lib.rs`: the contract. `test.rs`: unit tests.
- `js/leash.mjs`: shared client (deploy, call, decode outcomes and errors).
- `scripts/`: demo, owner CLI, static server.
- `mcp/server.mjs`: MCP tools `leash_status`, `leash_pay`, `leash_request`, `leash_cancel`.
- `web/index.html`: read-only dashboard built from contract reads and events.
