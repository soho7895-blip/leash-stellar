#!/usr/bin/env node
// End-to-end Leash demo on Stellar testnet.
//
//   npm run demo
//
// 1. Creates and funds test accounts (owner, agent, three merchants).
// 2. Uploads the contract and deploys a vault holding native XLM.
// 3. Plays out a day in the life of an AI agent on a leash:
//    small payments settle at once, large or over-budget ones wait for the
//    owner, a merchant that is not on the list is refused.
// 4. Writes every contract ID and transaction hash to deployments/testnet.json.
//
// Set LEASH_CONTRACT_ID to reuse a vault instead of deploying a new one.
import { readFileSync, writeFileSync, mkdirSync, existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  Keypair,
  TESTNET,
  contractLink,
  deployVault,
  ensureFunded,
  errorName,
  fromStroops,
  nativeTokenId,
  outcome,
  send,
  toStroops,
  txLink,
  uploadWasm,
  vaultClient,
} from "../js/leash.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const keyFile = join(root, ".leash", "keys.json");
const outFile = join(root, "deployments", "testnet.json");
const wasmFile =
  process.env.LEASH_WASM ?? join(root, "target", "wasm32v1-none", "release", "leash.wasm");

const log = (...a) => console.log(...a);
const step = (n, s) => log(`\n\x1b[1m${n}. ${s}\x1b[0m`);
const record = { network: "testnet", createdAt: new Date().toISOString(), txs: [] };
const note = (label, hash) => {
  record.txs.push({ label, hash, link: txLink(hash) });
  log(`   ${label}\n   ${txLink(hash)}`);
};

function loadKeys() {
  if (existsSync(keyFile)) {
    const k = JSON.parse(readFileSync(keyFile, "utf8"));
    return Object.fromEntries(Object.entries(k).map(([n, s]) => [n, Keypair.fromSecret(s)]));
  }
  const names = ["owner", "agent", "weatherApi", "gpuCloud", "randomShop"];
  const keys = Object.fromEntries(names.map((n) => [n, Keypair.random()]));
  mkdirSync(dirname(keyFile), { recursive: true });
  writeFileSync(
    keyFile,
    JSON.stringify(Object.fromEntries(Object.entries(keys).map(([n, k]) => [n, k.secret()])), null, 2),
  );
  return keys;
}

async function main() {
  const k = loadKeys();
  const token = nativeTokenId();

  step(1, "Fund test accounts with Friendbot");
  for (const [name, kp] of Object.entries(k)) {
    const funded = await ensureFunded(kp.publicKey());
    log(`   ${name.padEnd(11)} ${kp.publicKey()} ${funded ? "(funded)" : "(exists)"}`);
  }
  record.accounts = Object.fromEntries(Object.entries(k).map(([n, kp]) => [n, kp.publicKey()]));
  record.token = token;

  let contractId = process.env.LEASH_CONTRACT_ID;
  const policy = {
    period_secs: 86_400n, // daily budget
    period_limit: toStroops(50), // 50 XLM a day on its own
    instant_max: toStroops(10), // anything above 10 XLM waits for the owner
    request_ttl_secs: 86_400n, // requests expire after a day
  };

  if (!contractId) {
    step(2, "Upload the Leash contract and deploy a vault");
    const wasm = readFileSync(wasmFile);
    const up = await uploadWasm(wasm, k.owner);
    note("upload contract Wasm", up.txHash);
    const dep = await deployVault({
      wasmHash: up.wasmHash,
      owner: k.owner,
      agent: k.agent.publicKey(),
      token,
      policy,
    });
    contractId = dep.contractId;
    record.wasmHash = up.wasmHash;
    note("deploy vault", dep.txHash);
  } else {
    step(2, `Reuse vault ${contractId}`);
  }
  record.contractId = contractId;
  log(`   vault: ${contractId}\n   ${contractLink(contractId)}`);

  const owner = await vaultClient(contractId, k.owner);
  const agent = await vaultClient(contractId, k.agent);

  step(3, "Owner funds the vault and approves two merchants");
  note(
    "deposit 100 XLM",
    (await send(await owner.deposit({ from: k.owner.publicKey(), amount: toStroops(100) }))).hash,
  );
  note(
    "allow Weather API, capped at 5 XLM a day",
    (
      await send(
        await owner.allow_merchant({
          merchant: k.weatherApi.publicKey(),
          cap: toStroops(5),
          label: "Weather API",
        }),
      )
    ).hash,
  );
  note(
    "allow GPU Cloud, no merchant cap",
    (
      await send(
        await owner.allow_merchant({ merchant: k.gpuCloud.publicKey(), cap: 0n, label: "GPU Cloud" }),
      )
    ).hash,
  );

  step(4, "The agent works: small payments settle at once");
  for (let i = 1; i <= 3; i++) {
    const { result, hash } = await send(
      await agent.pay({ merchant: k.weatherApi.publicKey(), amount: toStroops(1), memo: `forecast #${i}` }),
    );
    const o = outcome(result);
    note(`agent pays Weather API 1 XLM -> ${o.paid ? "paid" : `held #${o.requestId}`}`, hash);
  }

  step(5, "Payments that break a rule are held for the owner, not refused");
  const held = [];
  for (const [merchant, xlm, memo, why] of [
    [k.weatherApi, 3, "bulk history", "over the 5 XLM Weather API cap"],
    [k.gpuCloud, 25, "fine-tune run", "over the 10 XLM instant ceiling"],
  ]) {
    const { result, hash } = await send(
      await agent.pay({ merchant: merchant.publicKey(), amount: toStroops(xlm), memo }),
    );
    const o = outcome(result);
    held.push(o.requestId);
    note(`agent pays ${xlm} XLM (${why}) -> ${o.paid ? "paid" : `held as request #${o.requestId}`}`, hash);
  }

  step(6, "A merchant that is not on the list is refused outright");
  try {
    // The SDK only simulates here; reading .result surfaces a failed simulation.
    const tx = await agent.pay({ merchant: k.randomShop.publicKey(), amount: toStroops(1), memo: "???" });
    if (tx.simulation && "error" in tx.simulation) throw new Error(tx.simulation.error);
    void tx.result;
    log("   unexpected: payment was accepted");
  } catch (e) {
    log(`   refused in simulation: ${errorName(e) ?? e.message}`);
    record.refused = errorName(e);
  }

  step(7, "The owner reviews the queue");
  const pending = (await owner.pending()).result;
  for (const r of pending) {
    log(`   #${r.id} ${fromStroops(r.amount)} XLM to ${r.merchant.slice(0, 6)}… "${r.memo}" (${r.reason.tag})`);
  }
  note(`owner approves request #${held[1]} (GPU Cloud)`, (await send(await owner.approve({ id: held[1] }))).hash);
  note(`owner rejects request #${held[0]} (Weather API)`, (await send(await owner.reject({ id: held[0] }))).hash);

  step(8, "Where things stand");
  const st = (await owner.status()).result;
  const summary = {
    balance: fromStroops(st.balance),
    spentToday: fromStroops(st.spent),
    leftToday: fromStroops(st.remaining),
    pending: st.pending,
    periodEndsAt: new Date(Number(st.period_ends_at) * 1000).toISOString(),
  };
  log(`   ${JSON.stringify(summary)}`);
  record.summary = summary;

  mkdirSync(dirname(outFile), { recursive: true });
  writeFileSync(outFile, JSON.stringify(record, null, 2) + "\n");
  log(`\nSaved contract ID and ${record.txs.length} transaction hashes to deployments/testnet.json`);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
