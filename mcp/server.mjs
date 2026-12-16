#!/usr/bin/env node
// Leash MCP server: gives any MCP-capable AI agent (Claude, Cursor, your own)
// a wallet it cannot overspend.
//
// The agent only ever holds the *agent* key. Every payment goes through the
// Leash vault, so the owner's budget, merchant list and approval queue apply
// no matter what the model decides to do.
//
//   LEASH_CONTRACT_ID=C...  LEASH_AGENT_SECRET=S...  node mcp/server.mjs
//
// Optional: LEASH_MERCHANTS='{"weather":"G...","gpu":"G..."}' lets the agent
// refer to merchants by name.
import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import { z } from "zod";
import {
  Keypair,
  errorName,
  fromStroops,
  outcome,
  send,
  toStroops,
  txLink,
  vaultClient,
} from "../js/leash.mjs";

const contractId = process.env.LEASH_CONTRACT_ID;
const secret = process.env.LEASH_AGENT_SECRET;
if (!contractId || !secret) {
  console.error("Set LEASH_CONTRACT_ID and LEASH_AGENT_SECRET.");
  process.exit(1);
}
const merchants = JSON.parse(process.env.LEASH_MERCHANTS ?? "{}");
const resolve = (m) => merchants[m] ?? m;

const agentKey = Keypair.fromSecret(secret);
const vault = await vaultClient(contractId, agentKey);

const text = (obj) => ({
  content: [{ type: "text", text: JSON.stringify(obj, null, 2) }],
  structuredContent: obj,
});
const fail = (msg) => ({ content: [{ type: "text", text: msg }], isError: true });

const server = new McpServer({ name: "leash", version: "0.1.0" });

server.registerTool(
  "leash_status",
  {
    title: "Wallet status",
    description:
      "Shows the vault balance, how much you have spent this period, how much is left, and how many payments are waiting for the owner. Call this before planning purchases.",
    inputSchema: {},
    annotations: { readOnlyHint: true },
  },
  async () => {
    const s = (await vault.status()).result;
    return text({
      balanceXlm: fromStroops(s.balance),
      spentThisPeriodXlm: fromStroops(s.spent),
      leftThisPeriodXlm: fromStroops(s.remaining),
      periodEndsAt: new Date(Number(s.period_ends_at) * 1000).toISOString(),
      paused: s.paused,
      waitingForOwner: s.pending,
      merchantsByName: merchants,
    });
  },
);

server.registerTool(
  "leash_pay",
  {
    title: "Pay a merchant",
    description:
      "Pays an approved merchant from the vault. Small payments inside your budget settle at once. Anything bigger is held as a request for the human owner; you get a request id and should not retry the payment. Merchants that are not approved are refused.",
    inputSchema: {
      merchant: z.string().describe("Merchant name from leash_status, or a Stellar address (G... or C...)"),
      amountXlm: z.number().positive().describe("Amount in XLM"),
      memo: z.string().max(64).describe("What the payment is for, shown to the owner"),
    },
    annotations: { destructiveHint: false, openWorldHint: true },
  },
  async ({ merchant, amountXlm, memo }) => {
    try {
      const tx = await vault.pay({ merchant: resolve(merchant), amount: toStroops(amountXlm), memo });
      const { result, hash } = await send(tx);
      const o = outcome(result);
      return text(
        o.paid
          ? { status: "paid", amountXlm, tx: txLink(hash) }
          : {
              status: "waiting_for_owner",
              requestId: o.requestId,
              note: "The owner must approve this payment. Check back with leash_request.",
              tx: txLink(hash),
            },
      );
    } catch (e) {
      const name = errorName(e);
      return fail(name ? `Refused by the vault: ${name}` : `Payment failed: ${e.message}`);
    }
  },
);

server.registerTool(
  "leash_request",
  {
    title: "Check a held payment",
    description: "Shows whether a payment held for the owner was paid, rejected, cancelled or expired.",
    inputSchema: { requestId: z.number().int().positive() },
    annotations: { readOnlyHint: true },
  },
  async ({ requestId }) => {
    const r = (await vault.request({ id: requestId })).result;
    if (!r) return fail(`No request ${requestId}`);
    return text({
      id: r.id,
      status: r.status.tag,
      reason: r.reason.tag,
      amountXlm: fromStroops(r.amount),
      merchant: r.merchant,
      memo: r.memo,
      expiresAt: new Date(Number(r.expires_at) * 1000).toISOString(),
    });
  },
);

server.registerTool(
  "leash_cancel",
  {
    title: "Withdraw a held payment",
    description: "Withdraws a payment you asked for that is still waiting for the owner, if you no longer need it.",
    inputSchema: { requestId: z.number().int().positive() },
  },
  async ({ requestId }) => {
    try {
      const { hash } = await send(await vault.cancel({ id: requestId }));
      return text({ status: "cancelled", requestId, tx: txLink(hash) });
    } catch (e) {
      return fail(errorName(e) ?? e.message);
    }
  },
);

await server.connect(new StdioServerTransport());
