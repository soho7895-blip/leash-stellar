#![cfg(test)]
extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Ledger},
    token::{StellarAssetClient, TokenClient},
    Address, Env, String,
};

const DAY: u64 = 86_400;

struct Setup<'a> {
    env: Env,
    owner: Address,
    agent: Address,
    shop: Address,
    other: Address,
    token: TokenClient<'a>,
    vault: LeashClient<'a>,
}

fn policy() -> Policy {
    Policy {
        period_secs: DAY,
        period_limit: 100,
        instant_max: 30,
        request_ttl_secs: 3_600,
    }
}

fn setup<'a>() -> Setup<'a> {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().with_mut(|l| l.timestamp = 1_000_000);

    let owner = Address::generate(&env);
    let agent = Address::generate(&env);
    let shop = Address::generate(&env);
    let other = Address::generate(&env);

    let issuer = Address::generate(&env);
    let sac = env.register_stellar_asset_contract_v2(issuer);
    let token = TokenClient::new(&env, &sac.address());
    StellarAssetClient::new(&env, &sac.address()).mint(&owner, &1_000);

    let id = env.register(Leash, (&owner, &agent, &sac.address(), policy()));
    let vault = LeashClient::new(&env, &id);
    vault.deposit(&owner, &500);
    vault.allow_merchant(&shop, &0, &String::from_str(&env, "Shop"));

    Setup {
        env,
        owner,
        agent,
        shop,
        other,
        token,
        vault,
    }
}

fn err(e: Error) -> soroban_sdk::Error {
    e.into()
}

fn memo(env: &Env, s: &str) -> String {
    String::from_str(env, s)
}

#[test]
fn small_payment_settles_at_once() {
    let t = setup();
    let out = t.vault.pay(&t.shop, &20, &memo(&t.env, "api call"));
    assert_eq!(out, PayOutcome::Paid(20));
    assert_eq!(t.token.balance(&t.shop), 20);
    assert_eq!(t.token.balance(&t.vault.address), 480);
    let s = t.vault.status();
    assert_eq!(s.spent, 20);
    assert_eq!(s.remaining, 80);
}

#[test]
fn payment_needs_the_agent_signature() {
    let t = setup();
    t.vault.pay(&t.shop, &5, &memo(&t.env, "x"));
    let auths = t.env.auths();
    assert_eq!(auths[0].0, t.agent);
}

#[test]
fn large_payment_is_held_then_approved() {
    let t = setup();
    let out = t.vault.pay(&t.shop, &60, &memo(&t.env, "gpu hour"));
    assert_eq!(out, PayOutcome::Pending(1));
    assert_eq!(t.token.balance(&t.shop), 0);

    let r = t.vault.request(&1).unwrap();
    assert_eq!(r.reason, HoldReason::OverInstantMax);
    assert_eq!(r.status, RequestStatus::Pending);
    assert_eq!(t.vault.pending().len(), 1);

    t.vault.approve(&1);
    assert_eq!(t.token.balance(&t.shop), 60);
    assert_eq!(t.vault.request(&1).unwrap().status, RequestStatus::Paid);
    assert_eq!(t.vault.pending().len(), 0);
    // Approved spending counts toward the period.
    assert_eq!(t.vault.status().spent, 60);
}

#[test]
fn approve_needs_the_owner_signature() {
    let t = setup();
    t.vault.pay(&t.shop, &60, &memo(&t.env, "x"));
    t.vault.approve(&1);
    let auths = t.env.auths();
    assert_eq!(auths[0].0, t.owner);
}

#[test]
fn budget_overflow_is_held() {
    let t = setup();
    for _ in 0..3 {
        assert_eq!(
            t.vault.pay(&t.shop, &30, &memo(&t.env, "x")),
            PayOutcome::Paid(30)
        );
    }
    // 90 spent, limit 100: a 20 payment would go over.
    let out = t.vault.pay(&t.shop, &20, &memo(&t.env, "x"));
    assert_eq!(out, PayOutcome::Pending(1));
    assert_eq!(
        t.vault.request(&1).unwrap().reason,
        HoldReason::OverPeriodLimit
    );
    // 10 still fits.
    assert_eq!(
        t.vault.pay(&t.shop, &10, &memo(&t.env, "x")),
        PayOutcome::Paid(10)
    );
    assert_eq!(t.vault.status().remaining, 0);
}

#[test]
fn budget_resets_next_period() {
    let t = setup();
    for _ in 0..3 {
        t.vault.pay(&t.shop, &30, &memo(&t.env, "x"));
    }
    let ends = t.vault.status().period_ends_at;
    t.env.ledger().with_mut(|l| l.timestamp = ends);
    let s = t.vault.status();
    assert_eq!(s.spent, 0);
    assert_eq!(s.period_ends_at, ends + DAY);
    assert_eq!(
        t.vault.pay(&t.shop, &30, &memo(&t.env, "x")),
        PayOutcome::Paid(30)
    );
}

#[test]
fn periods_stay_aligned_after_a_long_gap() {
    let t = setup();
    let first_end = t.vault.status().period_ends_at;
    // Jump 3.5 days ahead.
    t.env
        .ledger()
        .with_mut(|l| l.timestamp = first_end + 2 * DAY + DAY / 2);
    assert_eq!(t.vault.status().period_ends_at, first_end + 3 * DAY);
}

#[test]
fn merchant_cap_is_enforced() {
    let t = setup();
    let capped = Address::generate(&t.env);
    t.vault
        .allow_merchant(&capped, &25, &memo(&t.env, "Capped"));
    assert_eq!(
        t.vault.pay(&capped, &20, &memo(&t.env, "x")),
        PayOutcome::Paid(20)
    );
    assert_eq!(t.vault.remaining_for(&capped), 5);
    let out = t.vault.pay(&capped, &10, &memo(&t.env, "x"));
    assert_eq!(out, PayOutcome::Pending(1));
    assert_eq!(
        t.vault.request(&1).unwrap().reason,
        HoldReason::OverMerchantCap
    );
    // The cap is per merchant; another merchant still has budget.
    assert_eq!(
        t.vault.pay(&t.shop, &10, &memo(&t.env, "x")),
        PayOutcome::Paid(10)
    );
}

#[test]
fn low_balance_is_held_not_failed() {
    let t = setup();
    t.vault.withdraw(&t.owner, &490);
    let out = t.vault.pay(&t.shop, &20, &memo(&t.env, "x"));
    assert_eq!(out, PayOutcome::Pending(1));
    assert_eq!(t.vault.request(&1).unwrap().reason, HoldReason::LowBalance);
    // Owner tops up, then approves.
    t.vault.deposit(&t.owner, &50);
    t.vault.approve(&1);
    assert_eq!(t.token.balance(&t.shop), 20);
}

#[test]
fn unknown_merchant_is_refused() {
    let t = setup();
    let res = t.vault.try_pay(&t.other, &5, &memo(&t.env, "x"));
    assert_eq!(res, Err(Ok(err(Error::MerchantNotAllowed))));
}

#[test]
fn removed_merchant_is_refused() {
    let t = setup();
    t.vault.remove_merchant(&t.shop);
    let res = t.vault.try_pay(&t.shop, &5, &memo(&t.env, "x"));
    assert_eq!(res, Err(Ok(err(Error::MerchantNotAllowed))));
}

#[test]
fn paused_vault_refuses_the_agent() {
    let t = setup();
    t.vault.set_paused(&true);
    let res = t.vault.try_pay(&t.shop, &5, &memo(&t.env, "x"));
    assert_eq!(res, Err(Ok(err(Error::Paused))));
    t.vault.set_paused(&false);
    assert_eq!(
        t.vault.pay(&t.shop, &5, &memo(&t.env, "x")),
        PayOutcome::Paid(5)
    );
}

#[test]
fn bad_amounts_and_memos_are_refused() {
    let t = setup();
    assert_eq!(
        t.vault.try_pay(&t.shop, &0, &memo(&t.env, "x")),
        Err(Ok(err(Error::InvalidAmount)))
    );
    assert_eq!(
        t.vault.try_pay(&t.shop, &-5, &memo(&t.env, "x")),
        Err(Ok(err(Error::InvalidAmount)))
    );
    let long = "a".repeat(65);
    assert_eq!(
        t.vault.try_pay(&t.shop, &5, &memo(&t.env, &long)),
        Err(Ok(err(Error::TextTooLong)))
    );
}

#[test]
fn rejected_request_pays_nothing() {
    let t = setup();
    t.vault.pay(&t.shop, &60, &memo(&t.env, "x"));
    t.vault.reject(&1);
    assert_eq!(t.vault.request(&1).unwrap().status, RequestStatus::Rejected);
    assert_eq!(t.token.balance(&t.shop), 0);
    assert_eq!(
        t.vault.try_approve(&1),
        Err(Ok(err(Error::RequestNotPending)))
    );
}

#[test]
fn agent_can_cancel_its_request() {
    let t = setup();
    t.vault.pay(&t.shop, &60, &memo(&t.env, "x"));
    t.vault.cancel(&1);
    assert_eq!(
        t.vault.request(&1).unwrap().status,
        RequestStatus::Cancelled
    );
    assert_eq!(t.vault.pending().len(), 0);
}

#[test]
fn expired_request_cannot_be_approved() {
    let t = setup();
    t.vault.pay(&t.shop, &60, &memo(&t.env, "x"));
    assert_eq!(t.vault.try_expire(&1), Err(Ok(err(Error::RequestNotExpired))));
    t.env.ledger().with_mut(|l| l.timestamp += 3_601);
    assert_eq!(t.vault.try_approve(&1), Err(Ok(err(Error::RequestExpired))));
    t.vault.expire(&1);
    assert_eq!(t.vault.request(&1).unwrap().status, RequestStatus::Expired);
    assert_eq!(t.vault.pending().len(), 0);
}

#[test]
fn pending_list_is_bounded() {
    let t = setup();
    for _ in 0..MAX_PENDING {
        t.vault.pay(&t.shop, &60, &memo(&t.env, "x"));
    }
    assert_eq!(
        t.vault.try_pay(&t.shop, &60, &memo(&t.env, "x")),
        Err(Ok(err(Error::TooManyPending)))
    );
    // Settling one makes room again.
    t.vault.reject(&1);
    assert_eq!(
        t.vault.pay(&t.shop, &60, &memo(&t.env, "x")),
        PayOutcome::Pending(MAX_PENDING + 1)
    );
}

#[test]
fn rotated_agent_key_takes_over() {
    let t = setup();
    let new_agent = Address::generate(&t.env);
    t.vault.set_agent(&new_agent);
    assert_eq!(t.vault.agent(), new_agent);
    t.vault.pay(&t.shop, &5, &memo(&t.env, "x"));
    assert_eq!(t.env.auths()[0].0, new_agent);
}

#[test]
fn invalid_policy_is_refused() {
    let t = setup();
    let mut p = policy();
    p.period_secs = 0;
    assert_eq!(t.vault.try_set_policy(&p), Err(Ok(err(Error::InvalidPolicy))));
    let mut p = policy();
    p.period_limit = -1;
    assert_eq!(t.vault.try_set_policy(&p), Err(Ok(err(Error::InvalidPolicy))));
}

#[test]
fn withdraw_more_than_balance_fails() {
    let t = setup();
    assert_eq!(
        t.vault.try_withdraw(&t.owner, &501),
        Err(Ok(err(Error::InsufficientFunds)))
    );
}

#[test]
fn approving_past_the_limit_leaves_no_room() {
    let t = setup();
    t.vault.pay(&t.shop, &120, &memo(&t.env, "big"));
    t.vault.approve(&1);
    let s = t.vault.status();
    assert_eq!(s.spent, 120);
    assert_eq!(s.remaining, 0);
    let out = t.vault.pay(&t.shop, &1, &memo(&t.env, "x"));
    assert_eq!(out, PayOutcome::Pending(2));
}
