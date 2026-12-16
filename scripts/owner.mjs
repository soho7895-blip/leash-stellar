#!/usr/bin/env node
// Owner commands for a Leash vault.
//
//   node scripts/owner.mjs status
//   node scripts/owner.mjs pending
//   node scripts/owner.mjs approve <id>
//   node scripts/owner.mjs reject <id>
//   node scripts/owner.mjs pause | resume
//   node scripts/owner.mjs allow <G...> <capXlm> <label>
//   node scripts/owner.mjs remove <G...>
//
// Reads LEASH_CONTRACT_ID and LEASH_OWNER_SECRET, falling back to the vault and
// keys the demo created (deployments/testnet.json and .leash/keys.json).
import { readFileSync, existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { Keypair, errorName, fromStroops, send, toStroops, txLink, vaultClient } from "../js/leash.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const readJson = (p) => (existsSync(p) ? JSON.parse(readFileSync(p, "utf8")) : {});
const contractId = process.env.LEASH_CONTRACT_ID ?? readJson(join(root, "deployments", "testnet.json")).contractId;
const secret = process.env.LEASH_OWNER_SECRET ?? readJson(join(root, ".leash", "keys.json")).owner;
if (!contractId || !secret) {
  console.error("Run `npm run demo` first, or set LEASH_CONTRACT_ID and LEASH_OWNER_SECRET.");
  process.exit(1);
}

const [cmd, ...args] = process.argv.slice(2);
const vault = await vaultClient(contractId, Keypair.fromSecret(secret));
const done = ({ hash }) => console.log(`done: ${txLink(hash)}`);

try {
  switch (cmd) {
    case "status": {
      const s = (await vault.status()).result;
      console.log({
        balanceXlm: fromStroops(s.balance),
        spentXlm: fromStroops(s.spent),
        leftXlm: fromStroops(s.remaining),
        periodEndsAt: new Date(Number(s.period_ends_at) * 1000).toISOString(),
        paused: s.paused,
        pending: s.pending,
      });
      break;
    }
    case "pending":
      for (const r of (await vault.pending()).result)
        console.log(`#${r.id}  ${fromStroops(r.amount)} XLM  to ${r.merchant}  "${r.memo}"  (${r.reason.tag})`);
      break;
    case "approve":
      done(await send(await vault.approve({ id: Number(args[0]) })));
      break;
    case "reject":
      done(await send(await vault.reject({ id: Number(args[0]) })));
      break;
    case "pause":
    case "resume":
      done(await send(await vault.set_paused({ paused: cmd === "pause" })));
      break;
    case "allow":
      done(
        await send(
          await vault.allow_merchant({
            merchant: args[0],
            cap: toStroops(args[1] ?? 0),
            label: args.slice(2).join(" ") || "merchant",
          }),
        ),
      );
      break;
    case "remove":
      done(await send(await vault.remove_merchant({ merchant: args[0] })));
      break;
    default:
      console.log(readFileSync(fileURLToPath(import.meta.url), "utf8").split("\n").slice(1, 13).join("\n"));
  }
} catch (e) {
  console.error(`failed: ${errorName(e) ?? e.message}`);
  process.exit(1);
}
