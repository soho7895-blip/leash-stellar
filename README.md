# 🦮 Leash

**A spending vault for AI agents on Stellar.** Give your agent a wallet it can't overspend: a daily budget, a list of merchants it may pay, a cap per merchant, and a queue where anything big or unusual waits for you to approve.

Built for [Stellar Hacks: Full Orbit](https://dorahacks.io/hackathon/stellar-hacks-full-orbit/detail) (December 2026). Runs on **Stellar testnet** with Soroban SDK 30 (Protocol 30).

---

## The problem

Agents can now pay for things on Stellar (x402, MPP, the Stellar CLI's agent commands). But the usual way to let an agent pay is to hand it a funded key. Then one bad prompt, one hallucinated invoice or one leaked key can drain the account.

People who run agents want something closer to a company card:

- *"Spend up to 50 XLM a day on your own."*
- *"Only pay these services."*
- *"Ask me before anything over 10 XLM."*
- *"If I'm not around, don't just fail. Wait."*

## What Leash does

Leash is a Soroban contract that holds the funds. The agent gets its own key, and that key can do one thing: ask the vault to pay. The vault checks every payment against the owner's rules:

| Rule | What happens |
| --- | --- |
| Merchant is not on the allowlist | **Refused.** The agent can't pay strangers. |
| Vault is paused | **Refused.** One switch stops all agent spending. |
| Amount ≤ instant ceiling, inside the daily budget and the merchant's cap, and funds are there | **Paid at once.** No human needed. |
| Over the instant ceiling | **Held** as a request for the owner. |
| Would go past the daily budget | **Held.** |
| Would go past this merchant's cap | **Held.** |
| Vault is short of funds | **Held** until the owner tops up. |

The twist is the last four rows. A rule break doesn't end the agent's task with an error. It becomes a **pending request** with a reason, so the agent can say "I've asked my owner" and move on, and the owner approves or rejects it later. Requests expire on their own, the queue is capped so an agent can't flood it, and approved spending still counts toward the day's budget.

Other things the owner can do at any time: swap the agent's key (for example after a leak), change the rules, remove a merchant, pause, withdraw.

### Who it's for

- **People running personal agents** that buy API calls, data, compute or small purchases.
- **Teams** that give an internal agent a budget the way they'd give a contractor a card.
- **Agent platforms and wallets** that want a ready-made, auditable spending policy instead of building their own.

### Why on Stellar

Payments settle in seconds for a fraction of a cent, so per-call agent payments make sense. The vault works with any SEP-41 token: native XLM (as in the demo), USDC, EURC or USDT0 through their Stellar Asset Contracts. And every payment, request and approval is an on-chain event, so the owner has a complete audit trail.

---

## What's in the repo

```
contracts/leash/      Soroban contract (Rust) + 21 unit tests
js/leash.mjs          Small JS client shared by everything below
scripts/demo.mjs      One-command end-to-end demo on testnet
scripts/owner.mjs     Owner CLI: status, pending, approve, reject, pause, allow, remove
mcp/server.mjs        MCP server so Claude or any MCP agent can pay through the vault
web/index.html        Live dashboard (no build step): budget, waiting payments, activity
deployments/          Contract ID and transaction hashes from our testnet run
```

### Contract interface

Agent (signed with the agent key):

- `pay(merchant, amount, memo) -> PayOutcome` returns `Paid(amount)` or `Pending(request_id)`
- `cancel(id)` withdraws its own pending request

Owner (signed with the owner key):

- `approve(id)`, `reject(id)`
- `allow_merchant(merchant, cap, label)`, `remove_merchant(merchant)`
- `set_policy(policy)`, `set_agent(agent)`, `set_paused(bool)`
- `withdraw(to, amount)`; anyone can `deposit(from, amount)`

Anyone:

- `expire(id)` closes a request after its deadline
- reads: `status()`, `policy()`, `pending()`, `request(id)`, `merchant(addr)`, `remaining_for(merchant)`, `owner()`, `agent()`, `token()`

`Policy` is `{ period_secs, period_limit, instant_max, request_ttl_secs }`. Budget periods are aligned to the vault's creation time, so a daily budget always resets at the same time of day, even after a long idle stretch.

Events (`leash` + kind): `paid`, `requested`, `settled`, `merchant`, `config`, `funds`. The dashboard is built only from these events and contract reads.

---

## How to run

You need **Rust** (with the `wasm32v1-none` target), **Stellar CLI 30.0.1** and **Node.js 22.12+**.

```bash
rustup target add wasm32v1-none
cargo install --locked stellar-cli --version 30.0.1   # if you don't have it

git clone <this repo> && cd leash
npm install
```

**1. Test the contract**

```bash
cargo test
```

**2. Build it**

```bash
stellar contract build
# -> target/wasm32v1-none/release/leash.wasm
```

**3. Run the whole story on testnet (one command)**

```bash
npm run demo
```

This creates and funds fresh test accounts with Friendbot, uploads the contract, deploys a vault holding native XLM (50 XLM/day, 10 XLM instant ceiling), and then:

1. the owner deposits 100 XLM and allows *Weather API* (capped at 5 XLM/day) and *GPU Cloud*;
2. the agent pays Weather API 1 XLM three times, settled at once;
3. the agent tries 3 XLM more to Weather API, held (over the merchant cap);
4. the agent tries 25 XLM to GPU Cloud, held (over the instant ceiling);
5. the agent tries to pay a merchant that isn't allowed, refused;
6. the owner approves the GPU request and rejects the Weather one.

Every step prints a stellar.expert link, and everything is saved to `deployments/testnet.json`. No secrets are needed; test keys are generated into `.leash/keys.json` (git-ignored). Set `LEASH_CONTRACT_ID` to rerun against an existing vault.

**4. Watch it live**

```bash
npm run web     # http://localhost:5173/web/
```

The dashboard loads the vault from `deployments/testnet.json` (or `?id=C...`) and refreshes every 15 seconds.

**5. Act as the owner**

```bash
node scripts/owner.mjs pending
node scripts/owner.mjs approve 3
node scripts/owner.mjs pause
```

**6. Give an AI agent the leash (MCP)**

```json
{
  "mcpServers": {
    "leash": {
      "command": "node",
      "args": ["/path/to/leash/mcp/server.mjs"],
      "env": {
        "LEASH_CONTRACT_ID": "C...",
        "LEASH_AGENT_SECRET": "S...  (the agent key only, never the owner key)",
        "LEASH_MERCHANTS": "{\"weather\":\"G...\",\"gpu\":\"G...\"}"
      }
    }
  }
}
```

Tools: `leash_status`, `leash_pay`, `leash_request`, `leash_cancel`. The model sees "paid", "waiting_for_owner" or "refused", and can't get around the rules because it never holds the owner key.

---

## Testnet deployment

See [`deployments/testnet.json`](deployments/testnet.json) for the vault contract ID, the Wasm hash, the accounts and every transaction hash from our run, each with a stellar.expert link.

### Demo video

A 90-second walkthrough of the rules and the live testnet run: [docs/leash-demo.mp4](docs/leash-demo.mp4).

### Live on testnet (run of 2026-12-18)

- **Vault contract:** [`CA5RANICETW5HUBPU5LA5SZQ7EPD7LCQ7LKQMPAOWJ7YG4V6N7I54CN6`](https://stellar.expert/explorer/testnet/contract/CA5RANICETW5HUBPU5LA5SZQ7EPD7LCQ7LKQMPAOWJ7YG4V6N7I54CN6)
- **Wasm hash:** `4e665365c8f085c137e2eee24109b1b3f4b2cca6a773627c947f0af946a2388e`
- **Token:** native XLM (SAC `CDLZFC3SYJYDZT7K67VZ75HPJVIEUVNIXF47ZG2FB2RMQQVU2HHGCYSC`)

| Step | Transaction |
|---|---|
| Deploy the vault | [`7d8156e693…`](https://stellar.expert/explorer/testnet/tx/7d8156e69346f1809b5e97cfabcec1d1937598d15f5dae83b55d6de7abbeea9e) |
| Owner deposits 100 XLM | [`9e0582eb5d…`](https://stellar.expert/explorer/testnet/tx/9e0582eb5dab7d97039187169bd1638def1c5b7132694069ce90ccee7dd559d7) |
| Agent pays 1 XLM, settles instantly | [`3cb8c1514b…`](https://stellar.expert/explorer/testnet/tx/3cb8c1514b1afeb50a654b9be2a9f47aeb63376ae6387f87950e3499df00a2a8) |
| 3 XLM over the merchant cap, held as request #1 | [`200086d63f…`](https://stellar.expert/explorer/testnet/tx/200086d63f7605974dcec23b6553d549450f34d1762ce4a9f4280235e64caaba) |
| 25 XLM over the instant ceiling, held as request #2 | [`c364a223be…`](https://stellar.expert/explorer/testnet/tx/c364a223be0f6b82dc55c8df38cbec40c52da8415ff0164df961304569a00639) |
| Owner approves request #2 | [`5728cca9bd…`](https://stellar.expert/explorer/testnet/tx/5728cca9bd4633d8df6d59994894abdd45549dc52ee5e9731570982bdf8dffb2) |
| Owner rejects request #1 | [`4e4f71ce69…`](https://stellar.expert/explorer/testnet/tx/4e4f71ce6995e5a372a36e168cdf7b96833da1bae853c5988f7036309af193f9) |

A payment to a merchant that is not on the allowlist fails in simulation with `MerchantNotAllowed`, so it never reaches the ledger. End state: 72 XLM left, 28 XLM spent today, nothing pending.

---

## Honest status

Finished and working:

- The contract and all its rules, with 21 unit tests covering every path (instant pay, each hold reason, approve, reject, cancel, expiry, pause, key rotation, period rollover, bounded queue, auth checks).
- The end-to-end testnet demo, owner CLI, MCP server and read-only dashboard.

Not done yet, or simplified:

- **The dashboard is read-only.** Approving from the browser with a wallet (Varial / Stellar Wallets Kit) is the next step; today the owner approves with the CLI command the dashboard shows.
- **No x402/MPP adapter yet.** The MCP server pays merchants directly through the vault. Wrapping the vault as the payer behind an x402 client is the natural next step.
- **Not audited.** Testnet only. Don't put real money in it.
- One token per vault. Deploy one vault per asset.

## Security notes

- The agent key can only call `pay` and `cancel`. It can't withdraw, change rules, add merchants or approve its own requests; each of those checks the owner's signature.
- Approvals pay the exact merchant, amount and memo the agent asked for, so a request can't be changed after the owner sees it.
- The pending queue holds at most 20 requests, memos are limited to 64 bytes, and requests expire, so an agent can't fill storage or the owner's inbox.
- Storage TTLs are extended on use, so an active vault doesn't get archived.

## License

MIT
