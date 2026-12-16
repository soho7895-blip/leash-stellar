//! # Leash
//!
//! A spending vault for AI agents on Stellar.
//!
//! An owner funds the vault and hands an agent a key that can only spend
//! through it. Every payment the agent makes is checked against rules the
//! owner sets:
//!
//! * a rolling budget per period (for example 50 XLM per day),
//! * an allowlist of merchants, each with an optional cap of its own,
//! * an "instant" ceiling: payments at or under it settle at once,
//!   larger ones become a pending request the owner approves or rejects.
//!
//! Anything that would break a rule is not refused outright. It is turned
//! into a request that waits for the owner, so the agent can keep working
//! and a human stays in the loop for the payments that matter. Requests
//! expire on their own, and the owner can pause the vault or swap the agent
//! key at any time.
#![no_std]

use soroban_sdk::{
    contract, contracterror, contractevent, contractimpl, contracttype, panic_with_error, token,
    Address, Env, String, Vec,
};

#[cfg(test)]
mod test;

// --- Limits and TTLs ---------------------------------------------------------

/// Longest memo an agent may attach to a payment, in bytes.
pub const MAX_MEMO_LEN: u32 = 64;
/// Longest merchant label, in bytes.
pub const MAX_LABEL_LEN: u32 = 32;
/// Most requests that may wait for the owner at once. Keeps the pending list
/// cheap to read and stops an agent from flooding the owner.
pub const MAX_PENDING: u32 = 20;

/// Roughly 30 days of ledgers at 5 seconds each.
const BUMP_AMOUNT: u32 = 518_400;
/// Extend once less than roughly 15 days remain.
const BUMP_THRESHOLD: u32 = BUMP_AMOUNT / 2;

// --- Types -------------------------------------------------------------------

#[contracterror]
#[derive(Copy, Clone, Debug, Eq, PartialEq, PartialOrd, Ord)]
#[repr(u32)]
pub enum Error {
    /// The merchant is not on the allowlist.
    MerchantNotAllowed = 1,
    /// The vault is paused.
    Paused = 2,
    /// Amounts must be greater than zero.
    InvalidAmount = 3,
    /// No request has this id.
    RequestNotFound = 4,
    /// The request was already settled.
    RequestNotPending = 5,
    /// The request expired before the owner acted on it.
    RequestExpired = 6,
    /// The vault does not hold enough of the token.
    InsufficientFunds = 7,
    /// Too many requests are already waiting for the owner.
    TooManyPending = 8,
    /// A policy value is out of range.
    InvalidPolicy = 9,
    /// A memo or label is too long.
    TextTooLong = 10,
    /// The request has not expired yet.
    RequestNotExpired = 11,
}

/// The rules the owner sets for the agent.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Policy {
    /// Length of one budget period, in seconds (86_400 for a daily budget).
    pub period_secs: u64,
    /// Most the agent may spend on its own in one period.
    pub period_limit: i128,
    /// Payments at or under this settle at once, if they also fit the budget.
    pub instant_max: i128,
    /// How long a request waits for the owner before it expires, in seconds.
    pub request_ttl_secs: u64,
}

/// An allowlisted merchant.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Merchant {
    /// Most the agent may pay this merchant on its own in one period.
    /// Zero means only the vault-wide budget applies.
    pub cap: i128,
    /// A short, human-readable name, shown in dashboards.
    pub label: String,
}

/// Spending inside the current period.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Window {
    pub start: u64,
    pub spent: i128,
}

#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestStatus {
    Pending,
    Paid,
    Rejected,
    Cancelled,
    Expired,
}

/// Why a payment was held for the owner instead of paid at once.
#[contracttype]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HoldReason {
    /// Larger than the instant ceiling.
    OverInstantMax,
    /// Would take the agent past its budget for the period.
    OverPeriodLimit,
    /// Would take the agent past this merchant's cap for the period.
    OverMerchantCap,
    /// The vault does not hold enough to pay it now.
    LowBalance,
}

#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentRequest {
    pub id: u32,
    pub merchant: Address,
    pub amount: i128,
    pub memo: String,
    pub reason: HoldReason,
    pub created_at: u64,
    pub expires_at: u64,
    pub status: RequestStatus,
}

/// What happened to a payment the agent asked for.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PayOutcome {
    /// Paid at once. Holds the amount.
    Paid(i128),
    /// Held for the owner. Holds the request id.
    Pending(u32),
}

/// A one-call summary for dashboards and agents.
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Status {
    pub balance: i128,
    pub spent: i128,
    pub remaining: i128,
    pub period_ends_at: u64,
    pub paused: bool,
    pub pending: u32,
}

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Owner,
    Agent,
    Token,
    Policy,
    Paused,
    Window,
    NextId,
    Pending,
    Merchant(Address),
    MerchantWindow(Address),
    Request(u32),
}

// --- Events ------------------------------------------------------------------

#[contractevent(topics = ["leash", "paid"])]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Paid {
    #[topic]
    pub merchant: Address,
    pub amount: i128,
    /// Set when the payment settled a request the owner approved.
    pub request_id: Option<u32>,
    pub memo: String,
}

#[contractevent(topics = ["leash", "requested"])]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Requested {
    #[topic]
    pub merchant: Address,
    pub id: u32,
    pub amount: i128,
    pub reason: HoldReason,
    pub memo: String,
}

#[contractevent(topics = ["leash", "settled"])]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settled {
    #[topic]
    pub id: u32,
    pub status: RequestStatus,
}

#[contractevent(topics = ["leash", "merchant"])]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MerchantChanged {
    #[topic]
    pub merchant: Address,
    /// `None` when the merchant was removed.
    pub cap: Option<i128>,
}

#[contractevent(topics = ["leash", "config"])]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfigChanged {
    pub policy: Policy,
    pub agent: Address,
    pub paused: bool,
}

#[contractevent(topics = ["leash", "funds"])]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FundsMoved {
    #[topic]
    pub account: Address,
    /// Positive for a deposit, negative for a withdrawal.
    pub amount: i128,
}

// --- Contract ----------------------------------------------------------------

#[contract]
pub struct Leash;

#[contractimpl]
impl Leash {
    /// Creates the vault. `token` is the Stellar Asset Contract (or any
    /// SEP-41 token) the vault holds and pays out.
    pub fn __constructor(env: Env, owner: Address, agent: Address, token: Address, policy: Policy) {
        check_policy(&env, &policy);
        let s = env.storage().instance();
        s.set(&DataKey::Owner, &owner);
        s.set(&DataKey::Agent, &agent);
        s.set(&DataKey::Token, &token);
        s.set(&DataKey::Policy, &policy);
        s.set(&DataKey::Paused, &false);
        s.set(&DataKey::NextId, &1u32);
        s.set(&DataKey::Pending, &Vec::<u32>::new(&env));
        s.set(
            &DataKey::Window,
            &Window {
                start: env.ledger().timestamp(),
                spent: 0,
            },
        );
    }

    // --- Agent ---------------------------------------------------------------

    /// Pays `amount` to `merchant` if every rule allows it. Otherwise holds the
    /// payment as a request for the owner and returns its id.
    ///
    /// Fails only when the payment could never be made: the vault is paused,
    /// the merchant is not allowlisted, the amount or memo is invalid, or too
    /// many requests are already waiting.
    pub fn pay(env: Env, merchant: Address, amount: i128, memo: String) -> PayOutcome {
        bump_instance(&env);
        agent(&env).require_auth();
        if paused(&env) {
            panic_with_error!(&env, Error::Paused);
        }
        if amount <= 0 {
            panic_with_error!(&env, Error::InvalidAmount);
        }
        if memo.len() > MAX_MEMO_LEN {
            panic_with_error!(&env, Error::TextTooLong);
        }
        let m = match load_merchant(&env, &merchant) {
            Some(m) => m,
            None => panic_with_error!(&env, Error::MerchantNotAllowed),
        };

        let policy = policy(&env);
        let now = env.ledger().timestamp();
        let mut window = roll(load_window(&env), now, policy.period_secs);
        let mut mwindow = roll(load_merchant_window(&env, &merchant), now, policy.period_secs);
        let balance = token::Client::new(&env, &token_id(&env)).balance(&env.current_contract_address());

        let hold = if amount > policy.instant_max {
            Some(HoldReason::OverInstantMax)
        } else if window.spent + amount > policy.period_limit {
            Some(HoldReason::OverPeriodLimit)
        } else if m.cap > 0 && mwindow.spent + amount > m.cap {
            Some(HoldReason::OverMerchantCap)
        } else if balance < amount {
            Some(HoldReason::LowBalance)
        } else {
            None
        };

        match hold {
            None => {
                window.spent += amount;
                mwindow.spent += amount;
                save_window(&env, &window);
                save_merchant_window(&env, &merchant, &mwindow);
                transfer_out(&env, &merchant, amount);
                Paid {
                    merchant,
                    amount,
                    request_id: None,
                    memo,
                }
                .publish(&env);
                PayOutcome::Paid(amount)
            }
            Some(reason) => {
                // Keep the rolled windows so reads stay consistent.
                save_window(&env, &window);
                save_merchant_window(&env, &merchant, &mwindow);
                let id = open_request(&env, &merchant, amount, &memo, reason, now, &policy);
                Requested {
                    merchant,
                    id,
                    amount,
                    reason,
                    memo,
                }
                .publish(&env);
                PayOutcome::Pending(id)
            }
        }
    }

    /// Lets the agent withdraw a request it no longer needs.
    pub fn cancel(env: Env, id: u32) {
        bump_instance(&env);
        agent(&env).require_auth();
        let mut r = load_pending_request(&env, id);
        r.status = RequestStatus::Cancelled;
        close_request(&env, &r);
    }

    // --- Owner ---------------------------------------------------------------

    /// Approves a held request and pays it now. The amount counts toward the
    /// period's spending, even if that takes it past the limit, so the agent
    /// has less left to spend on its own.
    pub fn approve(env: Env, id: u32) {
        bump_instance(&env);
        owner(&env).require_auth();
        let mut r = load_pending_request(&env, id);
        if env.ledger().timestamp() > r.expires_at {
            panic_with_error!(&env, Error::RequestExpired);
        }
        let policy = policy(&env);
        let now = env.ledger().timestamp();
        let mut window = roll(load_window(&env), now, policy.period_secs);
        let mut mwindow = roll(load_merchant_window(&env, &r.merchant), now, policy.period_secs);
        window.spent += r.amount;
        mwindow.spent += r.amount;
        save_window(&env, &window);
        save_merchant_window(&env, &r.merchant, &mwindow);

        transfer_out(&env, &r.merchant, r.amount);
        r.status = RequestStatus::Paid;
        close_request(&env, &r);
        Paid {
            merchant: r.merchant.clone(),
            amount: r.amount,
            request_id: Some(id),
            memo: r.memo.clone(),
        }
        .publish(&env);
    }

    /// Rejects a held request. Nothing is paid.
    pub fn reject(env: Env, id: u32) {
        bump_instance(&env);
        owner(&env).require_auth();
        let mut r = load_pending_request(&env, id);
        r.status = RequestStatus::Rejected;
        close_request(&env, &r);
    }

    /// Marks a request as expired once its time is up. Anyone may call it, so
    /// a keeper or the dashboard can tidy the pending list.
    pub fn expire(env: Env, id: u32) {
        bump_instance(&env);
        let mut r = load_pending_request(&env, id);
        if env.ledger().timestamp() <= r.expires_at {
            panic_with_error!(&env, Error::RequestNotExpired);
        }
        r.status = RequestStatus::Expired;
        close_request(&env, &r);
    }

    /// Adds a merchant to the allowlist, or changes its cap and label.
    pub fn allow_merchant(env: Env, merchant: Address, cap: i128, label: String) {
        bump_instance(&env);
        owner(&env).require_auth();
        if cap < 0 {
            panic_with_error!(&env, Error::InvalidAmount);
        }
        if label.len() > MAX_LABEL_LEN {
            panic_with_error!(&env, Error::TextTooLong);
        }
        let key = DataKey::Merchant(merchant.clone());
        env.storage().persistent().set(&key, &Merchant { cap, label });
        bump_persistent(&env, &key);
        MerchantChanged {
            merchant,
            cap: Some(cap),
        }
        .publish(&env);
    }

    /// Removes a merchant from the allowlist. Requests already waiting for it
    /// stay, and the owner can still approve or reject them.
    pub fn remove_merchant(env: Env, merchant: Address) {
        bump_instance(&env);
        owner(&env).require_auth();
        env.storage()
            .persistent()
            .remove(&DataKey::Merchant(merchant.clone()));
        MerchantChanged {
            merchant,
            cap: None,
        }
        .publish(&env);
    }

    /// Replaces the spending rules. Spending already done this period still
    /// counts.
    pub fn set_policy(env: Env, policy: Policy) {
        bump_instance(&env);
        owner(&env).require_auth();
        check_policy(&env, &policy);
        env.storage().instance().set(&DataKey::Policy, &policy);
        publish_config(&env);
    }

    /// Swaps the agent's key, for example after a leak. The old key stops
    /// working at once.
    pub fn set_agent(env: Env, agent: Address) {
        bump_instance(&env);
        owner(&env).require_auth();
        env.storage().instance().set(&DataKey::Agent, &agent);
        publish_config(&env);
    }

    /// Stops or restarts all agent spending. Owner actions still work.
    pub fn set_paused(env: Env, paused: bool) {
        bump_instance(&env);
        owner(&env).require_auth();
        env.storage().instance().set(&DataKey::Paused, &paused);
        publish_config(&env);
    }

    /// Sends tokens from the vault back to `to`.
    pub fn withdraw(env: Env, to: Address, amount: i128) {
        bump_instance(&env);
        owner(&env).require_auth();
        if amount <= 0 {
            panic_with_error!(&env, Error::InvalidAmount);
        }
        transfer_out(&env, &to, amount);
        FundsMoved {
            account: to,
            amount: -amount,
        }
        .publish(&env);
    }

    /// Moves tokens from `from` into the vault. Anyone may top it up.
    pub fn deposit(env: Env, from: Address, amount: i128) {
        bump_instance(&env);
        from.require_auth();
        if amount <= 0 {
            panic_with_error!(&env, Error::InvalidAmount);
        }
        token::Client::new(&env, &token_id(&env)).transfer(
            &from,
            env.current_contract_address(),
            &amount,
        );
        FundsMoved {
            account: from,
            amount,
        }
        .publish(&env);
    }

    // --- Reads ---------------------------------------------------------------

    pub fn owner(env: Env) -> Address {
        owner(&env)
    }

    pub fn agent(env: Env) -> Address {
        agent(&env)
    }

    pub fn token(env: Env) -> Address {
        token_id(&env)
    }

    pub fn policy(env: Env) -> Policy {
        policy(&env)
    }

    pub fn merchant(env: Env, merchant: Address) -> Option<Merchant> {
        load_merchant(&env, &merchant)
    }

    pub fn request(env: Env, id: u32) -> Option<PaymentRequest> {
        env.storage().persistent().get(&DataKey::Request(id))
    }

    /// Every request still waiting for the owner, oldest first.
    pub fn pending(env: Env) -> Vec<PaymentRequest> {
        let mut out = Vec::new(&env);
        for id in pending_ids(&env).iter() {
            if let Some(r) = env.storage().persistent().get(&DataKey::Request(id)) {
                out.push_back(r);
            }
        }
        out
    }

    /// How much the agent could still pay this merchant on its own right now,
    /// ignoring the instant ceiling.
    pub fn remaining_for(env: Env, merchant: Address) -> i128 {
        let m = match load_merchant(&env, &merchant) {
            Some(m) => m,
            None => return 0,
        };
        let policy = policy(&env);
        let now = env.ledger().timestamp();
        let window = roll(load_window(&env), now, policy.period_secs);
        let mut left = (policy.period_limit - window.spent).max(0);
        if m.cap > 0 {
            let mwindow = roll(load_merchant_window(&env, &merchant), now, policy.period_secs);
            left = left.min((m.cap - mwindow.spent).max(0));
        }
        left
    }

    pub fn status(env: Env) -> Status {
        let policy = policy(&env);
        let now = env.ledger().timestamp();
        let window = roll(load_window(&env), now, policy.period_secs);
        Status {
            balance: token::Client::new(&env, &token_id(&env))
                .balance(&env.current_contract_address()),
            spent: window.spent,
            remaining: (policy.period_limit - window.spent).max(0),
            period_ends_at: window.start + policy.period_secs,
            paused: paused(&env),
            pending: pending_ids(&env).len(),
        }
    }
}

// --- Helpers -----------------------------------------------------------------

fn check_policy(env: &Env, p: &Policy) {
    if p.period_secs == 0
        || p.request_ttl_secs == 0
        || p.period_limit < 0
        || p.instant_max < 0
    {
        panic_with_error!(env, Error::InvalidPolicy);
    }
}

/// Moves a window forward to the period that contains `now`, starting the
/// count again when a new period has begun. Periods stay aligned to the first
/// one, so a daily budget always resets at the same time of day.
fn roll(w: Window, now: u64, period: u64) -> Window {
    if now < w.start.saturating_add(period) {
        return w;
    }
    let periods = (now - w.start) / period;
    Window {
        start: w.start + periods * period,
        spent: 0,
    }
}

fn bump_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(BUMP_THRESHOLD, BUMP_AMOUNT);
}

fn bump_persistent(env: &Env, key: &DataKey) {
    env.storage()
        .persistent()
        .extend_ttl(key, BUMP_THRESHOLD, BUMP_AMOUNT);
}

fn owner(env: &Env) -> Address {
    env.storage().instance().get(&DataKey::Owner).unwrap()
}

fn agent(env: &Env) -> Address {
    env.storage().instance().get(&DataKey::Agent).unwrap()
}

fn token_id(env: &Env) -> Address {
    env.storage().instance().get(&DataKey::Token).unwrap()
}

fn policy(env: &Env) -> Policy {
    env.storage().instance().get(&DataKey::Policy).unwrap()
}

fn paused(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::Paused)
        .unwrap_or(false)
}

fn pending_ids(env: &Env) -> Vec<u32> {
    env.storage()
        .instance()
        .get(&DataKey::Pending)
        .unwrap_or_else(|| Vec::new(env))
}

fn load_window(env: &Env) -> Window {
    env.storage().instance().get(&DataKey::Window).unwrap()
}

fn save_window(env: &Env, w: &Window) {
    env.storage().instance().set(&DataKey::Window, w);
}

fn load_merchant(env: &Env, merchant: &Address) -> Option<Merchant> {
    let key = DataKey::Merchant(merchant.clone());
    let m: Option<Merchant> = env.storage().persistent().get(&key);
    if m.is_some() {
        bump_persistent(env, &key);
    }
    m
}

fn load_merchant_window(env: &Env, merchant: &Address) -> Window {
    match env
        .storage()
        .persistent()
        .get(&DataKey::MerchantWindow(merchant.clone()))
    {
        Some(w) => w,
        // A merchant's first window lines up with the vault's, and starts empty.
        None => Window {
            start: load_window(env).start,
            spent: 0,
        },
    }
}

fn save_merchant_window(env: &Env, merchant: &Address, w: &Window) {
    let key = DataKey::MerchantWindow(merchant.clone());
    env.storage().persistent().set(&key, w);
    bump_persistent(env, &key);
}

fn transfer_out(env: &Env, to: &Address, amount: i128) {
    let client = token::Client::new(env, &token_id(env));
    let here = env.current_contract_address();
    if client.balance(&here) < amount {
        panic_with_error!(env, Error::InsufficientFunds);
    }
    client.transfer(&here, to, &amount);
}

fn open_request(
    env: &Env,
    merchant: &Address,
    amount: i128,
    memo: &String,
    reason: HoldReason,
    now: u64,
    policy: &Policy,
) -> u32 {
    let mut ids = pending_ids(env);
    if ids.len() >= MAX_PENDING {
        panic_with_error!(env, Error::TooManyPending);
    }
    let s = env.storage().instance();
    let id: u32 = s.get(&DataKey::NextId).unwrap_or(1);
    s.set(&DataKey::NextId, &(id + 1));
    let r = PaymentRequest {
        id,
        merchant: merchant.clone(),
        amount,
        memo: memo.clone(),
        reason,
        created_at: now,
        expires_at: now + policy.request_ttl_secs,
        status: RequestStatus::Pending,
    };
    let key = DataKey::Request(id);
    env.storage().persistent().set(&key, &r);
    bump_persistent(env, &key);
    ids.push_back(id);
    s.set(&DataKey::Pending, &ids);
    id
}

fn load_pending_request(env: &Env, id: u32) -> PaymentRequest {
    let r: PaymentRequest = match env.storage().persistent().get(&DataKey::Request(id)) {
        Some(r) => r,
        None => panic_with_error!(env, Error::RequestNotFound),
    };
    if r.status != RequestStatus::Pending {
        panic_with_error!(env, Error::RequestNotPending);
    }
    r
}

fn close_request(env: &Env, r: &PaymentRequest) {
    let key = DataKey::Request(r.id);
    env.storage().persistent().set(&key, r);
    bump_persistent(env, &key);
    let ids = pending_ids(env);
    let mut kept = Vec::new(env);
    for id in ids.iter() {
        if id != r.id {
            kept.push_back(id);
        }
    }
    env.storage().instance().set(&DataKey::Pending, &kept);
    if r.status != RequestStatus::Paid {
        Settled {
            id: r.id,
            status: r.status,
        }
        .publish(env);
    }
}

fn publish_config(env: &Env) {
    ConfigChanged {
        policy: policy(env),
        agent: agent(env),
        paused: paused(env),
    }
    .publish(env);
}
