// Small client for the Leash vault, shared by the demo, the agent and the MCP server.
import {
  Asset,
  BASE_FEE,
  Keypair,
  Networks,
  Operation,
  TransactionBuilder,
  contract,
  rpc,
  scValToNative,
  xdr,
} from "@stellar/stellar-sdk";

export const TESTNET = {
  rpcUrl: process.env.LEASH_RPC_URL ?? "https://soroban-testnet.stellar.org",
  networkPassphrase: Networks.TESTNET,
  explorer: "https://stellar.expert/explorer/testnet",
};

/** 1 XLM = 10^7 stroops. Amounts in the contract are in stroops. */
export const XLM = 10_000_000n;

export const toStroops = (xlm) => BigInt(Math.round(Number(xlm) * 1e7));
export const fromStroops = (s) => Number(BigInt(s)) / 1e7;

/** Contract address of native XLM on a network. */
export const nativeTokenId = (net = TESTNET) =>
  Asset.native().contractId(net.networkPassphrase);

export const server = (net = TESTNET) => new rpc.Server(net.rpcUrl);

/** Funds a testnet account through Friendbot if it does not exist yet. */
export async function ensureFunded(publicKey, net = TESTNET) {
  const s = server(net);
  try {
    await s.getAccount(publicKey);
    return false;
  } catch {
    await s.requestAirdrop(publicKey);
    return true;
  }
}

/**
 * Opens a typed-on-the-fly client for a deployed vault. The contract's own
 * spec is read from the chain, so no generated bindings are needed.
 * Pass `keypair` to sign as that account; leave it out for read-only use.
 */
export async function vaultClient(contractId, keypair, net = TESTNET) {
  return contract.Client.from({
    contractId,
    rpcUrl: net.rpcUrl,
    networkPassphrase: net.networkPassphrase,
    ...(keypair
      ? {
          publicKey: keypair.publicKey(),
          ...contract.basicNodeSigner(keypair, net.networkPassphrase),
        }
      : {}),
  });
}

/** Signs and sends an assembled call, returning its result and transaction hash. */
export async function send(tx) {
  const sent = await tx.signAndSend();
  const hash =
    sent.sendTransactionResponse?.hash ??
    sent.getTransactionResponse?.txHash ??
    null;
  return { result: sent.result, hash };
}

/** Uploads contract Wasm and returns its hash (hex). */
export async function uploadWasm(wasm, keypair, net = TESTNET) {
  const s = server(net);
  const account = await s.getAccount(keypair.publicKey());
  let tx = new TransactionBuilder(account, {
    fee: BASE_FEE,
    networkPassphrase: net.networkPassphrase,
  })
    .addOperation(Operation.uploadContractWasm({ wasm }))
    .setTimeout(60)
    .build();
  tx = await s.prepareTransaction(tx);
  tx.sign(keypair);
  const res = await s.sendTransaction(tx);
  if (res.status === "ERROR") throw new Error(`upload failed: ${JSON.stringify(res.errorResult)}`);
  const done = await s.pollTransaction(res.hash, { attempts: 30 });
  if (done.status !== "SUCCESS") throw new Error(`upload failed: ${done.status}`);
  const hash = scValToNative(done.returnValue);
  return { wasmHash: Buffer.from(hash).toString("hex"), txHash: res.hash };
}

/** Deploys a new vault from an uploaded Wasm hash. */
export async function deployVault({ wasmHash, owner, agent, token, policy }, net = TESTNET) {
  const tx = await contract.Client.deploy(
    { owner: owner.publicKey(), agent, token, policy },
    {
      wasmHash,
      rpcUrl: net.rpcUrl,
      networkPassphrase: net.networkPassphrase,
      publicKey: owner.publicKey(),
      ...contract.basicNodeSigner(owner, net.networkPassphrase),
    },
  );
  const { result, hash } = await send(tx);
  return { contractId: result.options.contractId, txHash: hash };
}

/** Turns the contract's PayOutcome into a plain object. */
export function outcome(result) {
  const tag = result?.tag;
  const value = result?.values?.[0];
  if (tag === "Paid") return { paid: true, amount: BigInt(value) };
  if (tag === "Pending") return { paid: false, requestId: Number(value) };
  throw new Error(`unexpected outcome ${JSON.stringify(result)}`);
}

/** Leash error codes, matching contracts/leash/src/lib.rs. */
export const ERRORS = {
  1: "MerchantNotAllowed",
  2: "Paused",
  3: "InvalidAmount",
  4: "RequestNotFound",
  5: "RequestNotPending",
  6: "RequestExpired",
  7: "InsufficientFunds",
  8: "TooManyPending",
  9: "InvalidPolicy",
  10: "TextTooLong",
  11: "RequestNotExpired",
};

/** Pulls a Leash error name out of a failed simulation, if there is one. */
export function errorName(err) {
  const m = String(err?.message ?? err).match(/Error\(Contract, #(\d+)\)/);
  return m ? ERRORS[Number(m[1])] ?? `Contract#${m[1]}` : null;
}

export const txLink = (hash, net = TESTNET) => `${net.explorer}/tx/${hash}`;
export const contractLink = (id, net = TESTNET) => `${net.explorer}/contract/${id}`;

export { Keypair, xdr };
